//! The application installs its tsnet bridge before starting the watchdog.
//! Command-line builds keep using the managed daemon, even on a HarmonyOS host.
use crate::tailscale::{PeerPingProbe, TailscaleRuntimeInfo, classify_cur_addr};
use anyhow::Result;
use serde_json::{Value, json};
use starbridge_protocol::now_unix;
use std::{net::Ipv4Addr, path::Path, sync::OnceLock};

type Bridge = fn(String) -> Result<Vec<u8>>;
static BRIDGE: OnceLock<Bridge> = OnceLock::new();

pub fn install(bridge: Bridge) {
    BRIDGE.set(bridge).expect("tsnet already initialized");
}

pub(crate) fn enabled() -> bool {
    BRIDGE.get().is_some()
}

pub(crate) async fn call(request: Value) -> Result<Value> {
    let bridge = BRIDGE
        .get()
        .copied()
        .ok_or_else(|| anyhow::anyhow!("Missing tsnet bridge"))?;
    let response = tokio::task::spawn_blocking(move || bridge(request.to_string())).await??;
    let result: Value = serde_json::from_slice(&response)?;
    if let Some(error) = result["error"].as_str() {
        anyhow::bail!("tsnet: {error}");
    }
    Ok(result)
}

pub(crate) async fn initialize(dir: &Path, name: &str) -> Result<TailscaleRuntimeInfo> {
    crate::secure_store::ensure_dir_private(dir).await?;
    call(json!({"op":"init","dir":dir,"name":name})).await?;
    Ok(TailscaleRuntimeInfo {
        // The authenticated loopback address and password are fetched in memory on demand.
        socks5_addr: String::new(),
        socket_path: String::new(),
        tailscale_bin: String::new(),
        self_peer_name: name.into(),
        pid: std::process::id(),
        updated_at: now_unix(),
    })
}

pub(crate) async fn connect(ip: Ipv4Addr, port: u16) -> Result<tokio::net::TcpStream> {
    let [address, password]: [String; 2] =
        serde_json::from_value(call(json!({"op":"proxy"})).await?)?;
    let stream = tokio_socks::tcp::Socks5Stream::connect_with_password(
        address.as_str(),
        (ip, port),
        "tsnet",
        &password,
    )
    .await?;
    Ok(stream.into_inner())
}

pub(crate) async fn ping(ip: Ipv4Addr) -> Option<PeerPingProbe> {
    let response = call(json!({"op":"ping","ip":ip})).await.ok()?;
    let mode = if response["DERPRegionID"].as_u64().unwrap_or_default() != 0 {
        "relay"
    } else {
        classify_cur_addr(response["Endpoint"].as_str()?)?
    };
    Some(PeerPingProbe {
        mode: mode.into(),
        latency_ms: response["LatencySeconds"]
            .as_f64()
            .map(|s| (1000.0 * s).round() as u32),
        probed_at: now_unix(),
    })
}
