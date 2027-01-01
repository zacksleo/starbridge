# StarBridge · HarmonyOS PC

适用于 ARM64 的 HarmonyOS PC（`2in1`，HAP 从 API 24 起）。早期版本在 HUAWEI MateBook 14（API 26）上验证了基础组网和远程访问。独立终端窗口、开机启动和休眠恢复还需要真机复测。

| 组件 | 功能 | 生命周期 |
| --- | --- | --- |
| 窗口应用（HAP） | 登录、设备管理、交互式 SSH、单条命令、SFTP、系统状态栏图标 | 点关闭按钮最小化，点状态栏图标恢复 |
| 终端服务（StarBridge Agent） | 作为被控节点接受 SSH、PTY 和 SFTP，给本机 MCP 客户端提供网络 | 独立于 HAP 和启动它的 SSH 会话 |

两者使用各自的设备名、密钥和登录状态。在其他电脑上远程访问 MateBook 时，请选择**终端服务节点**。窗口应用退出登录或被系统关闭后，服务仍可运行。若要停止接受新连接，应在终端执行 `stop`。如需随终端启动服务，请按下文单独启用。

## 窗口应用

1. 打开 StarBridge，填写 **StarBridge 服务器地址**、用户名和密码。客户端自动获取 Headscale 地址。
2. 点击在线设备的「终端」创建独立的非模态子窗口。每个窗口有自己的 PTY，可分别切换目录和运行交互命令。调整大小会同步远端行列数。关闭窗口只断开对应会话，退出登录会断开全部终端。客户端最多同时管理 16 个终端，实际数量还受系统窗口限制。
3. 「命令」适合一次执行一条命令，例如 `echo STARBRIDGE_OHOS_OK`。每条命令使用独立会话，最多等待 60 秒和接收 1 MiB 输出。关闭对话框不会主动终止远端命令。
4. 「SFTP」右侧是远端目录，左侧是当前账号的应用私有传输区。选「选择文件」从本机导入，再选「上传」。远端文件先「下载」到传输区，再点「另存为」导出到系统目录。上传和下载不会覆盖同名文件。传输区的 × 需再次确认，只会移除本地副本。
5. 状态栏图标可恢复主窗口，右键菜单提供打开窗口和退出窗口应用。若系统未允许图标注册，关闭窗口仍按系统默认行为处理。

首次连接按服务器、账号和设备记录 SSH 主机公钥，后续密钥变化会阻止连接。身份、传输区和组网状态位于应用私有 `filesDir/StarBridge`。

## 被控端与 MCP

在 MateBook 的 HarmonyOS 终端安装 Python 3、OpenSSH 客户端（含 scp）和 Bash，确保这些命令在 PATH 内。首次安装时将服务包解压到主目录。已有服务先执行下方的停止命令，保留数据目录。

```bash
tar -xzf StarBridge-agent-ohos-arm64.tar.gz -C "$HOME"
python3 ~/StarBridge/ohos_agent.py login
```

按提示输入同一 StarBridge 服务器地址、用户名和密码。首次登录默认生成独立设备名，也可以在首次登录前设置 `STARBRIDGE_HOSTNAME`。只在自己信任的账号和设备上启用服务。同一账号中获授权的设备能以当前终端用户的权限执行命令、读写文件。服务端仅监听本机回环地址，组网经用户态 tailscaled，SSH 认证沿用 StarBridge 同步的设备公钥。

```bash
python3 ~/StarBridge/ohos_agent.py status
python3 ~/StarBridge/ohos_agent.py mcp
python3 ~/StarBridge/ohos_agent.py stop
python3 ~/StarBridge/ohos_agent.py start
```

`mcp` 输出适用于当前安装位置的 JSON，将其中的 `mcpServers.starbridge` 配置合并到同一终端环境的 MCP 客户端。它通过 stdio 提供 `list_remote_devices`、`remote_ssh_exec`、`remote_upload_file` 与 `remote_download_file`。无需在网络上开放 MCP HTTP 端口。在另一个沙箱内运行的 AI 客户端可能看不到同一终端的可执行文件或私有数据。

终端服务的数据位于 `/data/storage/el2/base/files/StarBridgeAgent`。其中 `identity.json` 记录设备名，`agent.log` 和 `logs/` 可用于诊断。密码经匿名管道传入，登录后保存加密会话。停止后再次执行 `start` 复用有效会话，若已过期则用 `login`。

## 开机启动和唤醒

**窗口应用**在设置菜单显示系统返回的自启状态。按[华为应用启动管理说明](https://developer.huawei.com/consumer/cn/doc/harmonyos-faqs/mdm-faq-0002)，在系统「设置 → 应用和元服务 → 应用启动管理」检查可用的开机启动开关。系统以自启方式启动 StarBridge 后，窗口会在成功注册托盘图标后最小化。

**被控服务**依赖系统终端（HiShell）。首次登录成功后，在终端执行以下命令。

```bash
python3 ~/StarBridge/ohos_agent.py enable
python3 ~/StarBridge/ohos_agent.py status
```

- `enable` 在 [HiShell 的 ~/.zshrc](https://consumer.huawei.com/cn/support/content/zh-cn16089085/) 和已有的 `~/.bash_profile` 末尾加入可撤销的启动段。仅本地交互式 shell 会触发，登录状态有效时复用已有身份。启动锁避免多个终端同时启动服务。
- `stop` 会抑制本次开机内的自动启动，`start` 可立即恢复。执行 `disable` 删除启动段并保留正在运行的服务。卸载或移动目录前先执行 `disable`，需要停止连接时再执行 `stop`。
- 请单独检查系统是否支持「终端」开机自启动。只有系统启动终端并创建交互式 shell 后，启动段才会运行。仅允许 StarBridge 窗口自启不会启动被控服务。系统未提供终端自启、首次解锁前无法读取用户数据或终端被强制结束时，无法保证无人值守访问。
- 进程恢复调度后，超过 20 秒的轮询间隔会触发组网复查。先等待网络恢复并刷新直连路径。如果 12 秒后仍离线、控制面可达且没有活跃连接，客户端会尝试重启本地组网服务并复用节点状态。休眠期间网络可能完全断开，此机制无法唤醒设备，也无法恢复已断开的 PTY。

### 真机回归步骤

1. 用另一台已授权设备执行远程命令，记录 `uptime` 和 `python3 ~/StarBridge/ohos_agent.py status`。同时打开两个终端，分别输入命令，缩放其中一个并用 `stty size` 核对，关闭后确认另一个仍可操作。
2. 在可现场恢复访问时重启。保持本机无人操作，先从另一台设备通过 StarBridge 发起 SSH，确认启动时间变化、`Launch: autostart` 及相应 PID，并验证 SFTP。分别记录首次解锁前后结果。如果必须先打开终端，记为无人值守验证失败。
3. 深度休眠后由系统或现场人员唤醒。不要手动打开应用，先通过 StarBridge 执行远程命令，再检查服务日志和恢复耗时。仅设备列表上线不足以证明 SSH 可用。

## 在 MateBook 构建

准备 Harmonybrew 的 Rust（主机目标 `aarch64-unknown-linux-ohos`）、Go 引导编译器、Git、Node.js、npm、C/C++ 构建工具，以及 HarmonyOS Command Line Tools。确认 `ohpm`、`devecocli`、`hdc` 可用，已配置 SDK 和调试签名账号。构建脚本默认从 `~/command-line-tools/sdk/default/openharmony/native` 读取 NDK，可用 `OHOS_NDK_HOME` 覆盖。

### 终端服务包

在仓库根目录使用 Harmonybrew 提供的 Go 和 Rust 运行 `bash tools/package_ohos_agent.sh`。脚本通过 `vendor/manifest.ohos-arm64.toml` 校验源码、编译独立的 tailscale 和 tailscaled，再与 Rust 客户端和 MCP 可执行文件一起打包到 `dist/ohos/StarBridge-agent-ohos-arm64.tar.gz`。无需 HAP 的调试签名。不要对已生成的鸿蒙可执行文件再执行 strip，可能导致系统拒绝运行。

### 首次准备 OpenHarmony Go

HAP 通过 cgo 在应用内运行 tsnet。这里使用带鸿蒙运行时适配的 Go 1.26.7。请在终端应用私有目录构建工具链，共享目录可能不允许构建过程所需的内存映射。以下命令从仓库根目录执行。

```bash
export GOTMPDIR=/data/storage/el2/base/cache/sbtool
export OHOS_GO_ROOT="$GOTMPDIR/go"
export GOCACHE="$GOTMPDIR/gocache"
export PATH="${OHOS_NDK_HOME:-$HOME/command-line-tools/sdk/default/openharmony/native}/../toolchains/lib:$PATH"
mkdir -p "$GOTMPDIR"
git clone -b release-branch.go1.26 https://gitcode.com/openharmony-sig/ohos_golang_go.git "$OHOS_GO_ROOT"
git -C "$OHOS_GO_ROOT" checkout d7907da022af654c5ddc24b49ecf639ed79b44a1
(
  cd "$OHOS_GO_ROOT/src" || exit 1
  GOROOT_BOOTSTRAP="$(go env GOROOT)" GOMAXPROCS=8 CGO_ENABLED=0 bash make.bash
)
```

已有工具链时只需要恢复上述环境变量。如果终端应用清理了缓存，请重新生成工具链。

### 签名、安装与验证

```bash
# 首次为调试设备生成签名配置。已有配置时省略 --sign。
bash tools/build_ohos.sh --sign
hdc list targets
hdc install -r ohos/hap/entry/build/default/outputs/default/entry-default-signed.hap
hdc shell aa start -b net.zackxjxc.starbridge -a EntryAbility
```

确认安装输出包含 `install bundle successfully`。覆盖安装需沿用同一签名，调试 profile 需覆盖目标设备。签名路径和凭据只写入 Git 忽略的 `ohos/hap/build-profile.json5`。不要将签名配置写回模板。

用上面的示例验证 SSH。随后关闭并重新启动应用，确认无需重新登录即可恢复组网。运行自动化检查时将临时目录指向应用私有路径，以便正确检查文件权限。

```bash
TMPDIR=/data/storage/el2/base/cache cargo test --locked -p starbridge-client \
  --lib --no-default-features --features ohos -- --test-threads=1
node --test tools/test_client_i18n.cjs
TMPDIR=/data/storage/el2/base/cache python3 -m unittest discover -s tools -p 'test_*.py'
# 已安装 Playwright 和 Chromium 并执行过 node ohos/frontend/prepare.cjs 时
node tools/test_ohos_terminal.cjs
```

## 实现说明

- `ohos/` 独立锁定鸿蒙版 Tauri、wry 和 tao。ArkTS 的 NativeAbility 加载 `libstarbridge_ohos.so`，ArkWeb 显示共享的 `client-ui`，通过 Tauri IPC 调用 Rust 客户端。窗口关闭了 Web 调试。交互终端依赖 xterm.js 和 FitAddon，构建时由 npm 锁文件安装，运行时不访问 CDN。
- 普通调试证书在真机安装含独立可执行文件的 HAP 时报告 `9568393`（缺少二进制证书扩展）。因此 HAP 将 tsnet v1.102.2 编译为 `libsbnet.so`，无需派生 tailscaled 子进程或申请 TUN 权限。沙箱限制路由套接字，网络探测通过 UDP 套接字获取系统选定的本地地址。
- Rust 使用 russh 执行命令，共用现有设备解析与「仅限直连」检查。tsnet 的回环代理地址和认证令牌只经内存传递。
- HAP 无法直接访问系统 PTY。独立服务用 `--agent` 启动客户端，不启动本地管理 HTTP 接口，也不运行桌面更新器。服务与 HAP 的 Go 依赖和状态相互独立。
