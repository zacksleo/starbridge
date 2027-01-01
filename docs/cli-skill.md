# StarBridge CLI 与 AI Skill

**两端都可以直接使用构建好的 Skill 包，无需安装 StarBridge 桌面应用。** 主控端按需联网，被控端可以运行包内的 `host` 命令。已有桌面客户端的用户可以继续使用原有登录身份和网络。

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

Skill 自带 CLI、本机配置页、MCP、组网运行时和内置 SSH/SFTP 服务。主控端执行命令和传输文件会调用系统 OpenSSH 的 `ssh` 和支持 SFTP 的 `scp`。运行已构建的包无需 Rust、Go、Python 或 Node.js。AI 使用包内程序的绝对路径，无需修改 PATH。下文用 `starbridge` 简写该路径。

## 首次使用

直接对 AI 说「用 StarBridge 列出我的在线设备」。首次使用或会话失效时，Skill 会引导你在本机浏览器填写以下信息，登录成功后继续原任务。

1. **接口地址**填写 StarBridge 服务端的完整 URL，建议使用 HTTPS。Headscale 地址由服务端自动返回。
2. **账号**填写已有的 StarBridge 用户名。
3. **密码**只在本机配置页或自己的终端输入，无需发到聊天里。

![StarBridge 本机首次配置页](skill-setup.png)

配置页由包内 CLI 提供，只监听本机回环地址，登录成功、取消或等待 5 分钟后关闭。登录凭证加密保存到用户私有目录。Skill 不保存明文密码。会话有效时直接复用。

没有图形界面时，在解压后的 `starbridge` 目录执行以下命令。Windows 使用 `bin\starbridge.exe`。

```sh
./bin/starbridge setup
./bin/starbridge devices --json
```

直接运行 `./bin/starbridge` 或在交互终端首次执行需要组网的命令，也会依次询问三项信息。密码输入不回显。自动化调用可以使用 `login --server URL --username USER --password-stdin` 从安全管道读取一行密码。

`status --json` 中的 `setup_required` 表示需要配置，`setup_pending` 表示已有配置正在进行。非交互任务缺少会话时返回 `code=setup_required`。AI 执行 `setup --browser --json` 后等待用户完成配置。登录需要独占数据目录。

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

## 让另一台电脑接受连接

在被控电脑上解压相应平台的包，打开终端，进入 `starbridge` 目录后执行 `./bin/starbridge host`。首次使用同样会提示配置。使用同一账号登录两端。保持该终端和电脑在线，主控端即可按设备名发起 SSH 和 SFTP。

仅在确实需要作为被控端时使用 `host`。授权的设备可用当前用户权限执行命令和读写文件。此模式在前台运行，按 Ctrl+C 停止。它不受空闲退出计时器控制。若同一目录已有按需进程，请先等待空闲退出或运行 `down`。已有桌面客户端提供入站服务时，无需再运行 `host`。

## 进程与 MCP

按需启动的 CLI 进程仅负责出站组网，不启用被控 SSH、管理 HTTP 或自动更新。默认空闲 300 秒后退出，保留登录和组网状态。`--idle-secs` 范围为 1 至 86400，首次启动时生效。并发请求复用一个实例，任务、代理连接和本包的 MCP 调用期间暂缓退出。进程崩溃会释放文件锁。已建立的连接还受原有活跃会话检测保护。

`down` 只能停止当前目录中空闲的 CLI 组网进程。它不会注销账号、终止其他用户的进程或关闭桌面窗口。切换回同一目录的桌面客户端前，等待 CLI 空闲退出或手动运行 `down`。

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
# 安装 Playwright 和 Chromium 后，验证浏览器首次配置流程
cargo test --locked -p starbridge-client --no-default-features --bin starbridge -- --ignored
```

Unix 进程测试使用本地模拟控制面和组网运行时。额外的 OpenSSH 往返测试需要隔离的 known_hosts 环境，在临时系统账号或容器内运行 `cargo test --locked -p starbridge-client --no-default-features --test cli -- --ignored`。测试仅将回环流量接入临时的内置 SSH 服务器。
