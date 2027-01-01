use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use starbridge_client::{
    ClientApp,
    activity::{self, Lease, OWNER, STOP, locked},
    data_directory, logging, mcp, secure_store,
    tailscale::{self, ParsedTailscaleStatus, TailscaleRuntimeInfo},
};
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

const INSTANCE: &str = "instance.lock";
const POLL: Duration = Duration::from_millis(200);

pub type Network = (TailscaleRuntimeInfo, ParsedTailscaleStatus);

async fn network(root: &Path) -> Result<Network> {
    let rt = tailscale::read_runtime_info(root).await?;
    let state =
        tailscale::query_tailscale_status(Path::new(&rt.tailscale_bin), &rt.socket_path).await?;
    Ok((rt, state))
}

fn ready(state: &ParsedTailscaleStatus) -> bool {
    state.backend_state == "Running"
        && state
            .self_node
            .as_ref()
            .is_some_and(|node| node.online && node.ipv4.is_some())
}

pub async fn status(root: &Path) -> Result<Value> {
    let pending = locked(root, super::setup::SETUP_LOCK)?;
    let running = !pending && locked(root, INSTANCE)?;
    let managed = locked(root, OWNER)?;
    let state = if running {
        network(root).await.ok()
    } else {
        None
    };
    Ok(json!({
        "running":running, "managed_by_cli":managed,
        "ready":state.as_ref().is_some_and(|(_,s)| ready(s)),
        "backend":state.map(|(_,s)|s.backend_state),
        "session_saved":root.join("session.enc").is_file(),
        "setup_required":super::setup::required(root).await,
        "setup_pending":pending,
        "hosting":locked(root,"cli-host.lock")?
    }))
}

// Do not search the project being operated on for executables.
pub fn runtime_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("STARBRIDGE_TAILSCALE_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?
            .parent()
            .context("CLI directory")?
            .join("runtime"),
    };
    for name in ["tailscale", "tailscaled"] {
        ensure!(
            dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
                .is_file(),
            "缺少 {name}，请安装完整 Skill 包或设置 STARBRIDGE_TAILSCALE_DIR"
        );
    }
    Ok(std::path::absolute(dir)?)
}

async fn launch(root: &Path, idle: u64) -> Result<()> {
    let start = activity::open_lock(root, "cli-start.lock")?;
    loop {
        match start.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => sleep(POLL).await,
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    // A tray/headless instance owns its own lifetime. Wait for it instead.
    if locked(root, INSTANCE)? {
        return Ok(());
    }
    ensure!(
        secure_store::load_session(root).await?.is_some(),
        "请先运行 starbridge login"
    );
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--data-dir")
        .arg(root)
        .arg("--idle-secs")
        .arg(idle.to_string())
        .arg("worker")
        .current_dir(root)
        .env("STARBRIDGE_TAILSCALE_DIR", runtime_dir()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x00000008 | 0x00000200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    let mut child = cmd.spawn().context("无法启动 StarBridge 后台进程")?;
    // The child owns its lifetime after taking the instance lock.
    loop {
        sleep(POLL).await;
        if locked(root, OWNER)? {
            return Ok(());
        }
        if let Some(code) = child.try_wait()? {
            if locked(root, INSTANCE)? {
                return Ok(());
            }
            bail!("后台进程启动失败 ({code})，请检查 logs/starbridge.log");
        }
    }
}

pub async fn ensure_network(root: &Path, idle: u64, wait: u64) -> Result<(Lease, Network)> {
    if !root.join(INSTANCE).exists() && !root.join("session.enc").exists() {
        bail!("请先运行 starbridge login");
    }
    let lease = Lease::acquire(root)?;
    let network = timeout(Duration::from_secs(wait), async {
        launch(root, idle).await?;
        loop {
            ensure!(
                locked(root, INSTANCE)?,
                "客户端已经退出，请检查登录状态和日志"
            );
            if let Ok(net) = network(root).await
                && ready(&net.1)
            {
                return Ok::<_, anyhow::Error>(net);
            }
            sleep(POLL).await;
        }
    })
    .await
    .context("等待组网就绪超时，请检查登录状态、网络和 starbridge doctor")??;
    Ok((lease, network))
}

pub async fn down(root: &Path) -> Result<Value> {
    if !locked(root, INSTANCE)? {
        return Ok(json!({"stopped":false}));
    }
    ensure!(
        locked(root, OWNER)?,
        "当前客户端由桌面或其他进程管理，拒绝停止"
    );
    {
        let _gate = Lease::exclusive(root)?.context("有正在执行的任务，拒绝停止")?;
        ensure!(
            mcp::list_active_session_peers(root).is_empty(),
            "有活跃 SSH 会话，拒绝停止"
        );
        fs::write(root.join(STOP), b"stop")?;
    }
    timeout(Duration::from_secs(15), async {
        while locked(root, OWNER)? {
            sleep(POLL).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("等待后台进程退出超时")??;
    Ok(json!({"stopped":true}))
}

// An active lease excludes shutdown. Timestamp changes catch short operations
// entirely between ticks. Use monotonic elapsed time for the idle countdown.
async fn wait_for_idle(root: &Path, idle: Duration) -> Result<File> {
    let mut since = Instant::now();
    let mut last_use = None;
    loop {
        sleep(POLL).await;
        let Some(gate) = Lease::exclusive(root)? else {
            since = Instant::now();
            continue;
        };
        let stamp = gate.metadata()?.modified()?;
        if last_use.replace(stamp) != Some(stamp) {
            since = Instant::now();
        }
        if root.join(STOP).exists()
            || !root.join("session.enc").is_file()
            || since.elapsed() >= idle
        {
            if mcp::list_active_session_peers(root).is_empty() {
                return Ok(gate);
            }
            since = Instant::now();
        }
    }
}

pub async fn worker(root: &Path, idle: u64) -> Result<()> {
    let owner = activity::open_lock(root, OWNER)?;
    let directory = data_directory::prepare(Some(root.to_owned()))?;
    logging::init_client_logging(root);
    if root.join(STOP).exists() {
        fs::remove_file(root.join(STOP))?;
    }
    // A crash may leave metadata pointing to a dead daemon. The supervisor
    // publishes a fresh record only after its own IPC endpoint is responding.
    let runtime = root.join(tailscale::RUNTIME_JSON_FILE);
    if runtime.exists() {
        fs::remove_file(runtime)?;
    }
    owner.lock()?;
    let app = ClientApp::load(root.to_owned()).await?;
    ensure!(app.snapshot().await.logged_in, "请先登录");
    app.start_outbound_only();
    let gate = wait_for_idle(root, Duration::from_secs(idle)).await;
    app.shutdown().await;
    drop(directory);
    drop(owner);
    drop(gate?);
    Ok(())
}

/// Only an explicit foreground host can accept inbound connections.
pub async fn host(root: &Path) -> Result<()> {
    runtime_dir()?;
    super::setup::check_directory(root)?;
    let _directory = data_directory::prepare(Some(root.to_owned()))?;
    let host_lock = activity::open_lock(root, "cli-host.lock")?;
    let app = ClientApp::load(root.to_owned()).await?;
    ensure!(app.snapshot().await.logged_in, "请先运行 starbridge setup");
    app.start_cli_host().await?;
    host_lock.try_lock()?;
    eprintln!("已启用被控 SSH/SFTP，正在组网。按 Ctrl+C 停止。");
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            _=tokio::signal::ctrl_c()=>{},
            _=term.recv()=>{},
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    app.shutdown().await;
    Ok(())
}
