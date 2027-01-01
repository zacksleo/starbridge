下载与你的系统和 CPU 匹配的 **starbridge-skill** 压缩包。下方的 Source code 不含编译好的程序。

| 系统 | Intel / AMD 64 位 | ARM 64 位 |
| --- | --- | --- |
| Windows | `windows-x86_64.zip` | `windows-arm64.zip` |
| Linux | `linux-x86_64.tar.gz` | `linux-arm64.tar.gz` |
| macOS | `darwin-x86_64.tar.gz` | `darwin-arm64.tar.gz` |
| HarmonyOS PC 终端（实验性） | `ohos-x86_64.tar.gz` | `ohos-arm64.tar.gz` |

1. 用 SHA256SUMS 核对下载，解压后将整个 `starbridge/` 放到 AI 客户端的技能目录，例如 `~/.codex/skills/`。无需安装 StarBridge 桌面应用。
2. 重新加载技能后，说「用 StarBridge 列出我的在线设备」。在本机配置页填写 StarBridge 接口地址、账号和密码，勿在聊天中发送密码。无浏览器时在解压目录运行 `./bin/starbridge setup`，Windows 使用 `.\bin\starbridge.exe setup`。
3. 主控端使用系统 OpenSSH（ssh 和支持 SFTP 的 scp）。要允许远程连接，在被控端显式运行 `./bin/starbridge host`，按 Ctrl+C 停止。仅在信任的账号和设备上启用。

鸿蒙包用于可执行本地程序的终端环境，采用 OpenHarmony NDK 交叉编译，未作真机验证。它是命令行工具，不能作为 HAP 安装。macOS 包未经 Apple 公证。
