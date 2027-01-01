use starbridge_client as client_core;
use starbridge_client::{data_directory, ClientApp};
use std::path::PathBuf;

#[path = "../../client/src/commands.rs"]
mod commands;

use std::ffi::{c_char, CStr, CString};

#[link(name = "sbnet")]
extern "C" {
    fn SBNetwork(input: *const c_char) -> *mut c_char;
    fn SBFree(ptr: *mut c_char);
}

fn network(input: String) -> anyhow::Result<Vec<u8>> {
    let request = CString::new(input)?;
    // SBNetwork copies the request before returning a C-allocated JSON string.
    let response = unsafe { SBNetwork(request.as_ptr()) };
    anyhow::ensure!(!response.is_null(), "Empty tsnet response");
    let bytes = unsafe { CStr::from_ptr(response) }.to_bytes().to_vec();
    unsafe { SBFree(response) };
    Ok(bytes)
}

#[tauri::command]
async fn client_execute_ssh(
    app: tauri::State<'_, ClientApp>,
    peer: String,
    command: String,
) -> Result<String, String> {
    app.execute_ohos_ssh(&peer, &command)
        .await
        .map_err(|error| error.to_string())
}

use client_core::ohos_ssh::Terminals;
use serde_json::Value;

static TERMINALS: std::sync::LazyLock<Terminals> = std::sync::LazyLock::new(Terminals::default);

#[tauri::command]
async fn terminal_open(app: tauri::State<'_, ClientApp>, peer: String) -> Result<(), String> {
    TERMINALS
        .open(app.inner().clone(), peer)
        .await
        .map_err(|e| e.to_string())
}

// Only ArkTS passes the unguessable session ID. The child WebView gets no Tauri API.
#[napi_derive_ohos::napi]
pub async fn terminal_io(
    id: String,
    op: String,
    data: String,
    cols: u32,
    rows: u32,
) -> napi_ohos::Result<String> {
    TERMINALS
        .event(&id, &op, data, cols, rows)
        .await
        .map(|value| value.to_string())
        .map_err(|e| napi_ohos::Error::from_reason(e.to_string()))
}

#[tauri::command]
fn client_get_autostart(app: tauri::State<'_, ClientApp>) -> Option<bool> {
    let value = std::fs::read_to_string(app.root.parent()?.join("startup-state")).ok()?;
    match value.as_str() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

#[tauri::command]
async fn sftp(
    app: tauri::State<'_, ClientApp>,
    peer: String,
    op: String,
    path: String,
    name: String,
) -> Result<Value, String> {
    app.ohos_files(&peer, &op, &path, &name)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::mobile_entry_point]
pub fn run() {
    starbridge_client::tsnet::install(network);
    let base = tauri::ohos::APP
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|app| app.base_path())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .expect("Missing Ability filesDir");
    let directory = data_directory::prepare(Some(base.join("StarBridge")))
        .expect("Cannot lock StarBridge data directory");
    starbridge_client::logging::init_client_logging(&directory.root);
    let app = tauri::async_runtime::block_on(async {
        let app = ClientApp::load(directory.root.clone())
            .await
            .expect("Cannot load StarBridge");
        app.start_background_tasks();
        app
    });
    tauri::Builder::default()
        .append_invoke_initialization_script(";window.__STARBRIDGE_OHOS__ = true;")
        .manage(directory)
        .manage(app.clone())
        .invoke_handler(tauri::generate_handler![
            terminal_open,
            sftp,
            client_execute_ssh,
            commands::client_version,
            commands::client_state,
            commands::client_probe_server,
            commands::client_login,
            commands::client_register,
            commands::client_logout,
            client_get_autostart,
            commands::client_update_profile,
            commands::client_delete_device,
            commands::client_ping_peers,
        ])
        .build(tauri::generate_context!())
        .expect("Cannot build StarBridge")
        .run(move |_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                tauri::async_runtime::block_on(async {
                    TERMINALS.close_all().await;
                    app.shutdown().await;
                });
            }
        });
}
