// Both Tauri shells compile this module against their own runtime.
use super::client_core::{
    ClientApp, ClientSnapshot,
    account::{DeleteDeviceForm, LoginForm, ProbeForm, RegisterForm, UpdateProfileForm},
};
use starbridge_protocol::HealthResponse;

#[tauri::command]
pub(crate) async fn client_version() -> HealthResponse {
    HealthResponse::ok(env!("CARGO_PKG_VERSION"), false)
}

#[tauri::command]
pub(crate) async fn client_state(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    Ok(app.snapshot().await)
}

#[tauri::command]
pub(crate) async fn client_probe_server(
    app: tauri::State<'_, ClientApp>,
    form: ProbeForm,
) -> Result<HealthResponse, String> {
    app.probe_server(form).await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_login(
    app: tauri::State<'_, ClientApp>,
    form: LoginForm,
) -> Result<ClientSnapshot, String> {
    app.login(form).await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_register(
    app: tauri::State<'_, ClientApp>,
    form: RegisterForm,
) -> Result<ClientSnapshot, String> {
    app.register(form).await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_logout(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    #[cfg(target_env = "ohos")]
    super::TERMINALS.close_all().await;
    app.logout().await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_update_profile(
    app: tauri::State<'_, ClientApp>,
    form: UpdateProfileForm,
) -> Result<ClientSnapshot, String> {
    app.update_profile(form).await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_delete_device(
    app: tauri::State<'_, ClientApp>,
    form: DeleteDeviceForm,
) -> Result<ClientSnapshot, String> {
    app.delete_offline_device(form).await.map_err(|e| e.message)
}

#[tauri::command]
pub(crate) async fn client_ping_peers(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    Ok(app.probe_online_peers().await)
}
