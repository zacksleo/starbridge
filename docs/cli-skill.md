# StarBridge CLI 与 AI Skill

CLI 能按需建立本机的出站连接。使用已有桌面客户端时，它复用当前登录身份和网络。没有客户端运行时，它可以单独启动用户态组网进程，无需打开窗口。对端需要已有在线、允许远程访问的 StarBridge 客户端。

## 安装

选择可信来源、匹配本机系统和架构的 Skill 包。解压后保留完整的 `starbridge/` 目录，放入 AI 客户端的技能目录，例如 `~/.codex/skills/starbridge/`。Windows 使用包内的 `.exe`。已有同名 Skill 时，请先核对安装位置和版本。仓库中的 `skills/starbridge` 仅含说明与界面元数据，二进制由下面的打包流程生成。

```text
starbridge/
├── SKILL.md
├── agents/openai.yaml
└── bin/
    ├── starbridge
    ├── starbridge-mcp
    └── runtime/
        ├── tailscale
        ├── tailscaled
        ├── LICENSE
        └── runtime-manifest.json
```

本机还需系统 OpenSSH 的 `ssh` 和支持 SFTP 的 `scp`。下文假定已将 Skill 的 `bin` 加入当前终端的 PATH，也可以使用完整路径。桌面应用与 CLI 的可执行文件可能同名。

## 首次使用

```sh
starbridge doctor --json
starbridge status --json
# 仅首次使用或登录过期时，由用户在本机交互输入密码
starbridge login --server https://your-server.example.com --username USER
starbridge devices --json
```

登录使用现有的加密会话存储。不要把口令写入 Skill 或命令行。自动化环境可以通过安全的管道向 `login --password-stdin` 传一行口令。登录需要独占数据目录。已登录的桌面客户端可直接执行 `devices`。

默认使用当前用户的 StarBridge 数据目录。用 `--data-dir` 可选择独立、可信的私有目录，首次登录时选空目录。此后每条命令和相应的 MCP 配置都应指向同一目录。不要使用从远端获取的项目目录或复制其他机器的登录数据。

## 常用操作

```sh
starbridge ensure --timeout 30 --idle-secs 300 --json
starbridge devices --json
starbridge ping office-pc --json
starbridge exec office-pc --cwd /work/project --timeout-secs 90 --json -- 'git status --short'
starbridge push ./input.zip office-pc:/work/input.zip --json
starbridge pull -r office-pc:/work/results ./results --json
starbridge ssh office-pc
starbridge down
```

- `status` 和 `doctor` 只检查状态，不启动服务，也不会延长空闲时间。`session_saved` 表示存在会话文件，实际可用性以登录和联网检查为准。
- `ensure`（别名 `up`）等待本机网络处于 Running、本节点在线且已分配组网 IPv4。`--timeout` 是组网等待秒数，默认 30。设备列表、探测、命令、终端和文件传输都会自动执行这一步。
- `exec` 每次运行一条独立命令，按远端 shell 选择语法，推荐用 `peer_id` 定位设备。默认打印命令输出并透传远端退出码。使用 `--json` 查看 `stdout`、`stderr`、`truncated`、`timed_out` 和 `exit_code`。命令超时默认 30 秒，上限 300 秒。超时返回 124，需要核对远端实际执行结果。
- `push` 与 `pull` 使用与 MCP 相同的 SFTP 通道。目录加 `-r`。远端路径格式为 `设备:路径`，路径含空格时整体加引号。传输超时默认 120 秒，上限 600 秒。检查 `ok` 和退出码。同名文件可能被覆盖，先确认目标路径。
- `ssh` 连接交互式终端，仅用于人工会话。AI 应使用 `exec`。保留双向直连限制、主机密钥校验和设备身份验证。

## 进程与 MCP

新启动的 CLI 进程仅负责出站组网，不启用被控 SSH、管理 HTTP 或自动更新。默认空闲 300 秒后退出，保留登录和组网状态。`--idle-secs` 范围为 1 至 86400，首次启动时生效。并发请求复用一个实例，任务、代理连接和本包的 MCP 调用期间暂缓退出。进程崩溃会释放文件锁。已建立的连接还受原有活跃会话检测保护。

`down` 只能停止当前目录中空闲的 CLI 组网进程。它不会注销账号、终止其他用户的进程或关闭桌面窗口。切换回同一目录的桌面客户端前，等待 CLI 空闲退出或手动运行 `down`。作为被控端的电脑应继续运行原有客户端。

原有 `starbridge-mcp` 的 stdio 协议、四个工具名称与参数保持兼容。单独启动 MCP 不会拉起组网。只用 MCP 的宿主可继续搭配桌面客户端。需要 AI 按需启动时，可先让 Skill 调用 `ensure`，再使用配置了相同数据目录的 MCP。

## 从源码构建

在仓库根目录使用 Rust 1.90+ 和 Python 3.10+。获取源码运行时时还需要 Go。以下以 Apple Silicon 为例。

```sh
cargo build --locked --release -p starbridge-client --no-default-features --bin starbridge --bin starbridge-mcp
python3 tools/fetch_runtime.py --manifest vendor/manifest.darwin-arm64.toml --output state/runtime
python3 tools/package_skill.py
```

根据主机选择运行时清单。可用的后缀是 `darwin-arm64`、`darwin-x86_64`、`linux-arm64` 和 `linux-x86_64`。Windows x64 使用 `vendor/manifest.toml`。打包脚本在当前平台运行，校验版本、平台、运行时文件和许可证摘要，将白名单文件打入 `dist/`。使用自定义构建目录时传 `--bin-dir` 和 `--runtime`。开发时可将 `STARBRIDGE_TAILSCALE_DIR` 指向可信运行时绝对路径。

```sh
cargo test --locked -p starbridge-client --no-default-features -- --test-threads=1
python3 -m unittest discover -s tools -p 'test_*.py'
```

Unix 进程测试使用本地模拟控制面和组网运行时。额外的 OpenSSH 往返测试需要隔离的 known_hosts 环境，在临时系统账号或容器内运行 `cargo test --locked -p starbridge-client --no-default-features --test cli -- --ignored`。测试仅将回环流量接入临时的内置 SSH 服务器。
