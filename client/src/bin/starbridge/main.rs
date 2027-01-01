//! Standalone, outbound-only CLI. Uses the same data directory and tools as MCP.
mod service;
mod setup;

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use starbridge_client::{activity, data_directory, mcp, sshd, tailscale};
use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "starbridge",
    version,
    about = "StarBridge on-demand networking and remote operations"
)]
struct Cli {
    /// Trusted, private StarBridge state directory (defaults to the desktop profile).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    /// Emit a single JSON result, including on operational errors.
    #[arg(long, global = true)]
    json: bool,
    /// Idle seconds for a newly started service. Existing owners retain their policy.
    #[arg(long, global = true, default_value_t = 300, value_parser = clap::value_parser!(u64).range(1..=86400))]
    idle_secs: u64,
    /// Maximum seconds to wait for networking.
    #[arg(long, global = true, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=300))]
    timeout: u64,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Configure API address, account and password locally.
    #[command(visible_alias = "login")]
    Setup(setup::Options),
    /// Accept authorized inbound SSH/SFTP in the foreground until Ctrl+C.
    Host,
    /// Inspect the active client without starting or extending its lifetime.
    Status,
    /// Inspect runtime and OpenSSH availability without starting networking.
    Doctor,
    /// Reuse an existing client or start outbound networking and wait for readiness.
    #[command(visible_alias = "up")]
    Ensure,
    /// Gracefully stop an idle CLI-owned worker. Never closes a desktop instance.
    Down,
    /// List peers, online state, connection modes and default shells.
    Devices,
    /// Probe a mesh peer.
    Ping { device: String },
    /// Open an interactive terminal using system OpenSSH.
    Ssh { device: String },
    /// Run one remote shell command. Pass it as a single quoted argument.
    Exec {
        device: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=300))]
        timeout_secs: u64,
        command: String,
    },
    /// Upload a file or directory via SFTP.
    Push {
        local: String,
        remote: String,
        #[command(flatten)]
        options: Transfer,
    },
    /// Download a file or directory via SFTP.
    Pull {
        remote: String,
        local: String,
        #[command(flatten)]
        options: Transfer,
    },
    #[command(hide = true)]
    Worker,
}

#[derive(Args)]
struct Transfer {
    #[arg(short = 'r', long)]
    recursive: bool,
    #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..=600))]
    timeout_secs: u64,
}

fn split_remote(spec: &str) -> Result<(&str, &str)> {
    let (device, path) = spec.split_once(':').context("请使用 DEVICE:PATH 格式")?;
    ensure!(
        !device.trim().is_empty() && !path.trim().is_empty(),
        "设备与远程路径不能为空"
    );
    Ok((device, path))
}

fn exit_code(code: Option<i32>, timed_out: bool) -> u8 {
    if timed_out {
        124
    } else {
        code.and_then(|c| u8::try_from(c).ok()).unwrap_or(1)
    }
}

async fn run(cli: Cli) -> Result<(Value, u8)> {
    let explicit = cli.data_dir.as_ref().map(std::path::absolute).transpose()?;
    let root = data_directory::resolve_root(explicit.clone())?;
    let action = match cli.action {
        Some(action) => action,
        None if !cli.json && std::io::stdin().is_terminal() && setup::required(&root).await => {
            Action::Setup(setup::Options::default())
        }
        None => Action::Status,
    };
    let dir = explicit.as_deref();
    let ok = |value| Ok((value, 0));
    match action {
        Action::Worker => {
            // Internal child only. Never look for runtimes in a task's working directory.
            ensure!(
                root.join("session.enc").is_file(),
                "请先运行 starbridge login"
            );
            setup::check_directory(&root)?;
            service::runtime_dir()?;
            service::worker(&root, cli.idle_secs).await?;
            return ok(Value::Null);
        }
        Action::Setup(options) => {
            setup::configure(&root, options).await?;
            return ok(json!({"logged_in":true,"setup_required":false}));
        }
        Action::Status => return ok(service::status(&root).await?),
        Action::Doctor => {
            return ok(json!({
                "service":service::status(&root).await?,
                "runtime": service::runtime_dir().is_ok(),
                "mcp":mcp::locate_mcp_binary().is_ok(),
                "ssh":starbridge_client::account::ensure_system_ssh_available(&mcp::locate_system_ssh()).is_ok(),
                "scp":starbridge_client::account::ensure_system_ssh_available(&mcp::locate_system_scp()).is_ok()
            }));
        }
        Action::Down => return ok(service::down(&root).await?),
        Action::Ssh { .. } => ensure!(!cli.json, "交互式 SSH 不支持 --json，请使用 exec"),
        Action::Push { ref remote, .. } | Action::Pull { ref remote, .. } => {
            split_remote(remote)?;
        }
        _ => {}
    }

    if activity::locked(&root, setup::SETUP_LOCK)? {
        return Ok((
            json!({"code":"setup_pending","error":"请先完成已打开的本机配置"}),
            1,
        ));
    }
    if setup::required(&root).await {
        if activity::locked(&root, "instance.lock")? {
            return Ok((
                json!({"code":"client_login_required","error":"当前数据目录正在使用，请先在原客户端登录或退出该客户端"}),
                1,
            ));
        }
        if cli.json || !std::io::stdin().is_terminal() {
            return Ok((
                json!({"code":"setup_required","setup_required":true,
                "error":"请通过 starbridge setup --browser 配置接口地址、账号和密码，或在本机终端运行 starbridge login"}),
                1,
            ));
        }
        setup::configure(&root, setup::Options::default()).await?;
    }
    if matches!(action, Action::Host) {
        service::host(&root).await?;
        return ok(json!({"stopped":true}));
    }

    let (_lease, (rt, state)) = service::ensure_network(&root, cli.idle_secs, cli.timeout).await?;
    let upload = matches!(action, Action::Push { .. });
    match action {
        Action::Ensure => ok(
            json!({"ready":true, "managed_by_cli":starbridge_client::activity::locked(&root,starbridge_client::activity::OWNER)?}),
        ),
        Action::Devices => {
            let profiles = tailscale::read_cached_profiles(&root).await?;
            let probes = tailscale::read_ping_probes(&root).await;
            ok(serde_json::to_value(mcp::build_device_list_with_probes(
                &rt, &profiles, &state, &probes,
            ))?)
        }
        Action::Ping { device } => {
            let profiles = tailscale::read_cached_profiles(&root).await?;
            let peer = mcp::resolve_peer(&device, &profiles, &state.peers).context("未找到设备")?;
            ensure!(peer.online, "目标设备离线");
            let probe = tailscale::run_tailscale_ping(
                Path::new(&rt.tailscale_bin),
                &rt.socket_path,
                peer.ipv4.context("尚未分配组网地址")?,
            )
            .await
            .context("探测未收到响应")?;
            ok(json!({"peer_id":peer.peer_name,"mode":probe.mode,"latency_ms":probe.latency_ms}))
        }
        Action::Ssh { device } => {
            let profiles = tailscale::read_cached_profiles(&root).await?;
            let peer = mcp::resolve_ssh_target(&device, &profiles, &state)?;
            let user = starbridge_client::account::validate_ssh_user_token(&peer.ssh_user)?;
            let proxy = mcp::build_proxy_command_option(&mcp::locate_mcp_binary()?, dir);
            let mut cmd = tokio::process::Command::new(mcp::locate_system_ssh());
            tailscale::clear_proxy_env(&mut cmd);
            let status = cmd
                .arg("-t")
                .arg("-i")
                .arg(sshd::client_private_key_path(&root))
                .args([
                    "-o",
                    "IdentitiesOnly=yes",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    "-o",
                ])
                .arg(proxy)
                .arg("-p")
                .arg(starbridge_protocol::EMBEDDED_SSH_PORT.to_string())
                .arg("--")
                .arg(format!("{}@{}", user, peer.peer_id))
                .status()
                .await?;
            Ok((Value::Null, exit_code(status.code(), false)))
        }
        Action::Exec {
            device,
            command,
            cwd,
            timeout_secs,
        } => {
            let res = mcp::execute_ssh_command(
                &root,
                dir,
                mcp::SshExecArgs {
                    device,
                    command,
                    cwd,
                    ssh_user: None,
                    port: None,
                    timeout_secs: Some(timeout_secs),
                },
            )
            .await?;
            let code = exit_code(res.exit_code, res.timed_out);
            if !cli.json {
                print!("{}", res.stdout);
                eprint!("{}", res.stderr);
                if let Some(hint) = res.hint {
                    eprintln!("{hint}");
                }
                return Ok((Value::Null, code));
            }
            Ok((serde_json::to_value(res)?, code))
        }
        Action::Push {
            local,
            remote,
            options,
        }
        | Action::Pull {
            local,
            remote,
            options,
        } => {
            let (device, path) = split_remote(&remote)?;
            let res = mcp::execute_file_transfer(
                &root,
                dir,
                device,
                &local,
                path,
                options.recursive,
                None,
                Some(options.timeout_secs),
                upload,
            )
            .await?;
            let code = if res.ok {
                0
            } else {
                exit_code(res.exit_code, res.timed_out).max(1)
            };
            Ok((serde_json::to_value(res)?, code))
        }
        _ => unreachable!(),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli).await {
        Ok((value, code)) => {
            if !value.is_null() {
                if json {
                    println!("{value}");
                } else {
                    println!("{value:#}");
                }
            }
            ExitCode::from(code)
        }
        Err(e) => {
            if json {
                println!("{}", json!({"error":format!("{e:#}")}));
            } else {
                eprintln!("starbridge: {e:#}");
            }
            ExitCode::FAILURE
        }
    }
}
