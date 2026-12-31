# `agent-share` 调研对照与 StarBridge 优化建议清单

> **状态**：待评审（暂未实施）  
> **调研日期**：2026-12-31  
> **对照基准**：StarBridge `v0.3.9`（`501c226`） vs. `https://github.com/AkaraChen/agent-share`  
> **重要说明**：本文档仅作为架构调研与备选改进提案归档。清单中的所有条目在后续实际开工前，均需结合届时代码现状重新分析必要性、边界条件与改造成本，经人工评审确认后再逐项实施。

---

## 一、定位边界（避免盲目照搬）

| 维度 | `agent-share` | `StarBridge` | 评估结论 |
|---|---|---|---|
| 核心定位 | 跨用户/跨信任域的 Agent 算力共享平台 | 同用户多设备安全组网 + 远程执行与文件传输 | **不照搬**多租户 DB、OAR/ACP 运行时外壳与复杂沙箱代理 |
| 传输底座 | 直连 TCP SSH + WS-SSH 降级 + 第三方 P2P PluginStream | Tailscale userspace-networking（WireGuard + DERP 443 兜底） | **不照搬** `ws-bridge.ts`（DERP 已覆盖弱网/443 穿透） |
| 反向隧道 | 远端 Agent 需回调本地工作区工具（`forwardIn`/`forwardOut`） | 本机 AI 正向调用远端 SSH/SFTP | 短期**不需要**纯内存虚拟端口反向隧道（归入 P2 预留） |
| 回环鉴权 | 第三方桥接注入共享回环端口，需 64 字节自定义能力头防本机蹭连 | `127.0.0.1:2222` 已由 `russh` 强制校验同账号 Ed25519 公钥白名单 | **不引入**破坏标准 `ssh`/`scp` 兼容性的自定义帧头，改为补齐连接上限与认证超时 |

---

## 二、P0：高收益、低成本（优先评审项）

### P0-1. MCP `stdio` 并发调度 + 全链路取消信号（`notifications/cancelled`）

- **`agent-share` 做法**：
  - `agent-remote/src/acp/gateway.ts` 与 `agent-remote/src/tools/index.ts` 全链路透传 `AbortSignal`（`activeTurnAbort`），收到 `session/cancel` 或连接断开时立即终止任务并调用 `killProcessTree`。
- **StarBridge 现状痛点**：
  - `client/src/mcp.rs` 中的 `run_mcp_stdio` 主循环为单请求顺序 `await handle_jsonrpc_message(...)`。当一条 `remote_ssh_exec` 执行较久（例如 60~300s）时，宿主发来的 `notifications/cancelled` 无法被及时读取，且 `ping`、`list_remote_devices` 或针对另一台设备的并行命令调用都会被阻塞。
  - `execute_ssh_command` 超时仅 `kill` 本地 `ssh` 进程，未建立请求级取消令牌（虽然远端 `client/src/sshd.rs` 已具备断连后强杀进程树 `kill_exec_process_tree` 能力）。
- **建议落地方式**：
  - 将 `run_mcp_stdio` 改造为并发分发模型：主循环仅读取 stdin、维护 `HashMap<RequestId, CancellationToken>` 并 `tokio::spawn` 执行各 `tools/call`，响应经由 `mpsc` 通道串行写回 stdout。
  - 支持 MCP 标准 `notifications/cancelled`：触发对应请求的 `CancellationToken`，立即终止本地 `ssh`/`scp` 子进程，促使远端 `sshd.rs` 立即强杀整棵子进程树。
- **收益 / 成本 / 风险**：
  - 收益：高（解除多机并发阻塞，支持中途及时取消远端长命令）。
  - 成本：低（集中在 `client/src/mcp.rs`，约 120 行）。
  - 风险：低（需确保 stdout 写锁/串行化及请求完成后的 `CancellationToken` 清理）。

---

### P0-2. 内置 SSHD 连接加固：认证超时、并发上限与 `active_sessions` 计数修正

- **`agent-share` 做法**：
  - `agent-remote/src/ssh/server.ts` 为 SSH 网关配置 `maxConnections = 128`、`authTimeoutMs = 20_000`、按 `${ip}:${username}` 与 `${ip}` 的失败限流，并通过 `activeDisposers` 在连接关闭/出错时统一清理资源。
- **StarBridge 现状痛点**：
  - `client/src/sshd.rs` 中的 `EmbeddedSshd` 当前缺少并发连接数上限与未认证超时保护（`inactivity_timeout = 3600s`，挂起的未认证 TCP 连接可占坑 1 小时）。
  - `active_sessions` 计数器在 `new_client()`（TCP 刚建立、尚未通过公钥认证）即 `+1`。本机端口扫描器或异常探测连上 `127.0.0.1:2222` 会误判为“存在活跃入站连接”，进而干扰“连接停止后自动重启升级”与“控制面失联自愈”逻辑。
  - 未显式拒绝并记录 `tcpip-forward` / `direct-tcpip`（虽 `russh` 默认拒绝，显式处理更利于审计）。
- **建议落地方式**：
  - 在 `SshSessionHandler` 中增加 `authenticated: bool`，仅在 `auth_publickey` 验证通过后递增 `active_sessions`，在 `Drop` 时按标记递减。
  - 为未认证会话增加约 `20s` 的认证超时强制断连，并增加最大并发连接数上限（如 `64`）与基础认证失败退避。
- **收益 / 成本 / 风险**：
  - 收益：高（消除端口扫描误阻断自动重启/自愈，收紧本地攻击面）。
  - 成本：极低（集中在 `client/src/sshd.rs`，约 60 行）。
  - 风险：极低。

---

### P0-3. 为 MCP 工具补充标准风险注解（`annotations`）

- **`agent-share` 做法**：
  - `agent-remote/src/tools/index.ts` 为每个工具显式声明 `annotations: { readOnlyHint: true }` 或 `{ destructiveHint: true }`，便于客户端按风险分级处理。
- **StarBridge 现状痛点**：
  - `client/src/mcp.rs` 的 `tools_list_result()` 中 4 个工具均未声明 MCP 标准的 `annotations`，导致支持自动分级审批的 MCP 宿主无法区分只读查询与远端写入/执行操作。
- **建议落地方式**：
  - `list_remote_devices`：`readOnlyHint: true, destructiveHint: false, idempotentHint: true`
  - `remote_download_file`：`readOnlyHint: false, destructiveHint: false`
  - `remote_upload_file`：`readOnlyHint: false, destructiveHint: true`
  - `remote_ssh_exec`：`readOnlyHint: false, destructiveHint: true, openWorldHint: true`
- **收益 / 成本 / 风险**：
  - 收益：高（直接对接 MCP 宿主自身的分级放行与二次确认机制，避免双层弹窗）。
  - 成本：极低（约 20 行）。
  - 风险：无（纯元数据增强，完全向后兼容）。

---

### P0-4. 测速与设备探测：`inFlight` 并发去重 + 失败不缓存

- **`agent-share` 做法**：
  - `agent-remote/src/acp/model-catalog.ts` 使用 `memoryCache`（TTL）+ `inFlightCache`（合并并发重复探测）+ 失败结果永不缓存 + 启动后台非阻塞预热（`warmModelCatalogsInBackground`）。
- **StarBridge 现状痛点**：
  - `client/src/lib.rs` 的 `probe_targets()` 会将失败的 `tailscale ping` 结果写成 `mode: "unreachable"` 并持久化到 `ping-probes.json`（2 分钟有效），网络恢复后 UI 和 `list_remote_devices` 仍可能持续展示旧的“暂不可达”。
  - 连续点击“测速刷新”或并发触发探测时，未对已在探测中的节点做 `inFlight` 合并，会重复拉起多组 `tailscale ping` 子进程。
- **建议落地方式**：
  - `probe_targets()` 中跳过已在 `probing_peers` 集合内的节点（或共享正在进行的探测任务）。
  - 失败探测（`unreachable`）不写入长期缓存（或仅设 5~10s 极短冷却），防止恢复后长期粘滞。
  - 可选：组网成功后做一次轻量非阻塞后台预热探测，降低首次查看延迟。
- **收益 / 成本 / 风险**：
  - 收益：中高（消除“假不可达”粘滞与重复子进程抖动）。
  - 成本：低（集中在 `client/src/lib.rs`，约 50 行）。
  - 风险：极低。

---

## 三、P1：中期演进（视实际痛点评估后实施）

### P1-1. 长耗时命令异步化 + 增量日志拉取（轻量版事件落盘）

- **`agent-share` 做法**：
  - `agent-remote/src/acp/store.ts` 将会话与递增 `seq` 事件流落盘，支持断线重连后按序号增量重放。
- **StarBridge 现状痛点**：
  - `remote_ssh_exec` 最大超时 300s 且同步无状态；面对大项目编译、依赖安装或长耗时测试脚本时，一旦超时或网络波动，进程被中断且已产生日志丢失。
- **建议落地方式**：
  - 保持现有 `remote_ssh_exec` 同步语义不变，新增可选异步工具：`remote_task_start`（返回 `task_id`）、`remote_task_status`（支持按 `offset` 字节游标增量读取 stdout/stderr）、`remote_task_cancel`（终止整棵进程树）。
  - 远端无需引入 SQLite，直接在 `<DataDir>/tasks/<task_id>/` 下以追加日志文件 + 元数据 JSON 持久化，并设置容量上限与 TTL 自动清理。
- **收益 / 成本 / 风险**：
  - 收益：高（补齐长耗时远程编译/自动化测试短板）。
  - 成本：中等（涉及 `client/src/sshd.rs` / 远端辅助命令与 `client/src/mcp.rs`）。
  - 风险：中低（需重点关注孤儿进程清理、日志大小边界与跨平台路径兼容）。

---

### P1-2. 减少 SSH/SCP 重复握手开销（上传预建目录优化 & 连接复用）

- **`agent-share` 做法**：
  - `agent-remote/src/client/ssh-client.ts` 在进程内复用同一条 SSH 连接承载多次 `exec` 与通道转发，避免重复进程拉起和握手。
- **StarBridge 现状痛点**：
  - `client/src/mcp.rs` 中 `remote_upload_file` 每次上传前都会无条件多起一次 `ssh` 进程执行 `ensure_remote_directory`，即使目标父目录已存在，导致单次上传产生两次完整 `starbridge-mcp proxy` + `tailscale status` + SSH 握手。
  - 每次 `remote_ssh_exec` 也均需重新拉起 `ssh` -> `starbridge-mcp proxy`。
- **建议落地方式**：
  - **短期轻量方案**：上传时直接执行 `scp`，仅在报错 `No such file or directory` 时才触发 `ensure_remote_directory` 并自动重试一次（常态直接省去一次 SSH 握手）。
  - **中期进阶方案**：在 `starbridge-mcp` 中复用已有 `russh` 依赖实现内置 SSH/SFTP 客户端连接池（经 SOCKS5 直连远端 2222，带空闲保活与 `direct_only` 合规熔断），减少对外部 `ssh.exe`/`scp.exe` 的反复拉起。
- **收益 / 成本 / 风险**：
  - 短期方案成本极低、收益直接；中期连接池方案性能提升显著，但改动面较大，需充分回归 Windows/macOS 路径与编码边界。

---

### P1-3. 被控端“受限/只读保护模式”开关

- **`agent-share` 做法**：
  - `agent-remote/src/engine/mcp-bridge.ts` 在协议边界按操作风险拦截破坏性调用，并配合 `agent-remote/src/tools/workspace-path.ts` 做符号链接逃逸校验（含悬空 symlink 递归解析）。
- **StarBridge 现状痛点**：
  - 被控端当前对同账号所有设备的入站命令与文件读写完全放行；对于敏感工作机（如仅希望允许拉取日志/只读排查、禁止远端修改文件或执行任意命令），缺少设备级保护开关。
- **建议落地方式**：
  - 在客户端设置中增加本机入站策略选项（默认保持“完整控制”，可选“仅允许文件下载 / 禁用远端写入与命令执行”），并在 `client/src/sshd.rs` 的 `exec_request` 与 `LocalSftpHandler` 写操作入口处硬拦截。
- **收益 / 成本 / 风险**：
  - 收益：中高（提升个人设备与办公设备混用场景的安全性）。
  - 成本：中等（需少量 UI 配置项 + `sshd.rs` 拦截）。
  - 风险：低（默认不影响现有行为）。

---

## 四、P2：可选扩展（按未来演进方向再决定）

### P2-1. 流式进度输出（MCP `notifications/progress`）

- **参考**：`agent-share` 的 ACP `terminal/*`（`agent-remote/src/acp/gateway.ts`）。
- **评估**：StarBridge 面向 MCP 协议而非 ACP；在完成 P0-1 后，可在宿主传入 `_meta.progressToken` 时周期性推送 `notifications/progress`（命令最新输出摘要或文件传输进度），无需引入 ACP。

### P2-2. 跨机 Agent 协作与纯内存虚拟端口反向隧道

- **参考**：`agent-share` 的 `acp-agents` 探测与 `tcpip-forward` 虚拟端口分配（`agent-remote/src/ssh/server.ts`）。
- **评估**：仅当未来需要将 StarBridge 扩展为“跨机调度远端本地 AI Agent 并反向访问本机工作区”或“免端口冲突的远端服务本地预览隧道”时再立项评估；当前阶段不建议提前引入复杂度。
