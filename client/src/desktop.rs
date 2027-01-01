use crate::{
    ClientApp, ClientSnapshot, McpConfigPayload,
    account::{DeleteDeviceForm, LoginForm, OpenSshForm, ProbeForm, RegisterForm, UpdateProfileForm},
};
use starbridge_protocol::HealthResponse;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use tauri::{
    LogicalSize, Manager, RunEvent, Size, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_autostart::ManagerExt as AutostartExt;

pub const DEFAULT_LOGICAL_WIDTH: f64 = 480.0;
pub const DEFAULT_LOGICAL_HEIGHT: f64 = 600.0;
pub const MIN_LOGICAL_WIDTH: f64 = 400.0;
pub const MIN_LOGICAL_HEIGHT: f64 = 480.0;
const MAX_REASONABLE_WIDTH: f64 = 1600.0;
const MAX_REASONABLE_HEIGHT: f64 = 1400.0;
/// 主界面隐藏或最小化超过该秒数后销毁 WebView 窗口以释放渲染进程内存（默认 3 分钟）。
pub const IDLE_WEBVIEW_RELEASE_SECS: u64 = 180;

struct DesktopLifecycle {
    root: PathBuf,
    tray_available: AtomicBool,
    exit_pending: AtomicBool,
    shutdown_complete: AtomicBool,
    english: AtomicBool,
    idle_release_gen: AtomicU64,
}

impl DesktopLifecycle {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            tray_available: AtomicBool::new(false),
            exit_pending: AtomicBool::new(false),
            shutdown_complete: AtomicBool::new(false),
            english: AtomicBool::new(false),
            idle_release_gen: AtomicU64::new(0),
        }
    }

    fn next_idle_release_gen(&self) -> u64 {
        self.idle_release_gen
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    fn current_idle_release_gen(&self) -> u64 {
        self.idle_release_gen.load(Ordering::Acquire)
    }

    fn cancel_idle_release(&self) {
        self.idle_release_gen.fetch_add(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Eq, PartialEq)]
enum ExitRequestedDecision {
    /// 已完成优雅关闭，允许进程退出。
    AllowExit,
    /// 销毁最后一个 WebView 窗口以释放内存，仅阻止自动退出、保持托盘常驻。
    KeepAliveInTray,
    /// 用户或系统发起真实退出，阻止立即退出并触发异步优雅关闭。
    TriggerShutdown,
}

fn decide_exit_requested(
    shutdown_complete: bool,
    exit_pending: bool,
    tray_alive: bool,
    has_exit_code: bool,
) -> ExitRequestedDecision {
    if shutdown_complete {
        return ExitRequestedDecision::AllowExit;
    }
    if !exit_pending && tray_alive && !has_exit_code {
        return ExitRequestedDecision::KeepAliveInTray;
    }
    ExitRequestedDecision::TriggerShutdown
}

fn idle_webview_release_duration() -> Duration {
    let secs = std::env::var("STARBRIDGE_UI_RELEASE_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(IDLE_WEBVIEW_RELEASE_SECS);
    Duration::from_secs(secs)
}

struct TrayMenuItems {
    open: MenuItem<tauri::Wry>,
    exit: MenuItem<tauri::Wry>,
}

struct DesktopText {
    open: &'static str,
    exit: &'static str,
    exiting: &'static str,
    tooltip: &'static str,
}

fn desktop_text(english: bool) -> DesktopText {
    if english {
        DesktopText {
            open: "Open StarBridge",
            exit: "Exit",
            exiting: "Exiting…",
            tooltip: "StarBridge · Running in background",
        }
    } else {
        DesktopText {
            open: "打开主界面",
            exit: "退出",
            exiting: "正在退出…",
            tooltip: "StarBridge · 后台运行",
        }
    }
}

fn current_text(handle: &tauri::AppHandle) -> DesktopText {
    desktop_text(handle.state::<DesktopLifecycle>().english.load(Ordering::Acquire))
}

/// Validate logical window bounds across multi-monitor DPI transitions.
/// Returns `Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))` when size is corrupted or out of bounds.
pub fn corrected_logical_size(width: f64, height: f64) -> Option<(f64, f64)> {
    if !width.is_finite()
        || !height.is_finite()
        || width < MIN_LOGICAL_WIDTH - 1.0
        || height < MIN_LOGICAL_HEIGHT - 1.0
        || width > MAX_REASONABLE_WIDTH
        || height > MAX_REASONABLE_HEIGHT
    {
        Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))
    } else {
        None
    }
}

fn ensure_valid_window_size(window: &tauri::WebviewWindow, scale_override: Option<f64>) {
    let scale = scale_override
        .or_else(|| window.scale_factor().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    if let Ok(physical) = window.inner_size() {
        let logical_w = (physical.width as f64) / scale;
        let logical_h = (physical.height as f64) / scale;
        if let Some((w, h)) = corrected_logical_size(logical_w, logical_h) {
            let _ = window.set_size(Size::Logical(LogicalSize::new(w, h)));
        }
    }
}

fn create_main_window(
    handle: &tauri::AppHandle,
    root: &Path,
    tray_available: bool,
    visible: bool,
) -> tauri::Result<tauri::WebviewWindow> {
    let window = WebviewWindowBuilder::new(handle, "main", WebviewUrl::App("index.html".into()))
        .title("StarBridge")
        .inner_size(DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT)
        .min_inner_size(MIN_LOGICAL_WIDTH, MIN_LOGICAL_HEIGHT)
        .resizable(false)
        .visible(visible)
        .initialization_script(format!(
            "Object.defineProperty(window, '__STARBRIDGE_TRAY__', {{ value: {tray_available} }});"
        ))
        .data_directory(root.join("webview"))
        .on_navigation(|url| {
            (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
                || (matches!(url.scheme(), "http" | "https")
                    && url.host_str() == Some("tauri.localhost"))
        });

    #[cfg(windows)]
    let window = window
        .decorations(false)
        .shadow(true)
        .initialization_script(
            "Object.defineProperty(window, '__STARBRIDGE_FRAMELESS__', { value: true });",
        );

    #[cfg(target_os = "macos")]
    let window = window
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(12.0, 20.0))
        .initialization_script(
            "Object.defineProperty(window, '__STARBRIDGE_MACOS_OVERLAY__', { value: true });",
        );

    window.build()
}

fn schedule_idle_webview_release(handle: &tauri::AppHandle) {
    let lifecycle = handle.state::<DesktopLifecycle>();
    if !lifecycle.tray_available.load(Ordering::Acquire)
        || lifecycle.exit_pending.load(Ordering::Acquire)
    {
        return;
    }
    let release_gen = lifecycle.next_idle_release_gen();
    let delay = idle_webview_release_duration();
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let lifecycle = handle.state::<DesktopLifecycle>();
        if lifecycle.current_idle_release_gen() != release_gen
            || lifecycle.exit_pending.load(Ordering::Acquire)
            || !lifecycle.tray_available.load(Ordering::Acquire)
            || handle.tray_by_id("main").is_none()
        {
            return;
        }
        let Some(window) = handle.get_webview_window("main") else {
            return;
        };
        let is_hidden = !window.is_visible().unwrap_or(true);
        let is_minimized = window.is_minimized().unwrap_or(false);
        if !is_hidden && !is_minimized {
            return;
        }
        tracing::info!(
            idle_secs = delay.as_secs(),
            "主界面隐藏/最小化超时，销毁 WebView 窗口以释放渲染内存（后台服务与托盘持续运行）"
        );
        if let Err(error) = window.destroy() {
            tracing::warn!(%error, "销毁空闲 WebView 窗口失败");
        }
        #[cfg(target_os = "macos")]
        {
            let _ = handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
        }
    });
}

fn hide_main_to_tray(handle: &tauri::AppHandle) -> tauri::Result<()> {
    if let Some(window) = handle.get_webview_window("main") {
        window.hide()?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    schedule_idle_webview_release(handle);
    Ok(())
}

fn trigger_on_demand_ping(handle: &tauri::AppHandle) {
    let app = handle.state::<ClientApp>().inner().clone();
    tauri::async_runtime::spawn(async move {
        let _ = app.probe_online_peers().await;
    });
}

fn restore_main(handle: &tauri::AppHandle) -> tauri::Result<()> {
    let lifecycle = handle.state::<DesktopLifecycle>();
    lifecycle.cancel_idle_release();
    #[cfg(target_os = "macos")]
    {
        let _ = handle.set_activation_policy(tauri::ActivationPolicy::Regular);
    }
    if let Some(window) = handle.get_webview_window("main") {
        ensure_valid_window_size(&window, None);
        window.show()?;
        window.unminimize()?;
        window.set_focus()?;
    } else {
        let tray_available = lifecycle.tray_available.load(Ordering::Acquire);
        let window = create_main_window(handle, &lifecycle.root, tray_available, true)?;
        ensure_valid_window_size(&window, None);
        let _ = window.set_focus();
    }
    trigger_on_demand_ping(handle);
    Ok(())
}

fn request_exit(handle: &tauri::AppHandle) {
    if handle
        .state::<DesktopLifecycle>()
        .exit_pending
        .swap(true, Ordering::AcqRel)
    {
        return;
    }
    if let Some(items) = handle.try_state::<TrayMenuItems>() {
        let _ = items.exit.set_enabled(false);
        let _ = items.exit.set_text(current_text(handle).exiting);
    }
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(app) = handle.try_state::<ClientApp>() {
            app.shutdown().await;
        }
        handle
            .state::<DesktopLifecycle>()
            .shutdown_complete
            .store(true, Ordering::Release);
        handle.exit(0);
    });
}

fn create_tray(handle: &tauri::AppHandle) -> anyhow::Result<()> {
    let text = current_text(handle);
    let open = MenuItem::with_id(handle, "open", text.open, true, None::<&str>)?;
    let exit = MenuItem::with_id(handle, "exit", text.exit, true, None::<&str>)?;
    let menu = Menu::with_items(handle, &[&open, &exit])?;
    #[cfg(target_os = "macos")]
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-mac-template.png"))?;
    #[cfg(not(target_os = "macos"))]
    let icon = handle
        .default_window_icon()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("缺少应用图标"))?;
    let tray = TrayIconBuilder::with_id("main")
        .icon(icon)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip(text.tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|handle, event| match event.id.as_ref() {
            "open" => {
                let _ = restore_main(handle);
            }
            "exit" => request_exit(handle),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                if let Err(error) = restore_main(tray.app_handle()) {
                    tracing::warn!(%error, "无法从托盘恢复窗口");
                }
            }
        })
        .build(handle)?;
    #[cfg(windows)]
    if tray.rect()?.is_none() {
        handle.remove_tray_by_id("main");
        anyhow::bail!("系统托盘区域不可用");
    }
    #[cfg(not(windows))]
    let _ = tray;
    handle.manage(TrayMenuItems { open, exit });
    Ok(())
}

#[tauri::command]
async fn client_version() -> HealthResponse {
    HealthResponse::ok(env!("CARGO_PKG_VERSION"), false)
}

#[tauri::command]
fn client_set_desktop_locale(
    handle: tauri::AppHandle,
    window: tauri::WebviewWindow,
    locale: String,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window can update the desktop language".into());
    }
    let english = match locale.as_str() {
        "en" => true,
        "zh-CN" => false,
        _ => return Err("Unsupported desktop language".into()),
    };
    handle
        .state::<DesktopLifecycle>()
        .english
        .store(english, Ordering::Release);
    let text = desktop_text(english);
    if let Some(items) = handle.try_state::<TrayMenuItems>() {
        items.open.set_text(text.open).map_err(|e| e.to_string())?;
        let exiting = !items.exit.is_enabled().map_err(|e| e.to_string())?;
        items
            .exit
            .set_text(if exiting { text.exiting } else { text.exit })
            .map_err(|e| e.to_string())?;
    }
    if let Some(tray) = handle.tray_by_id("main") {
        tray.set_tooltip(Some(text.tooltip)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn client_window_action(
    handle: tauri::AppHandle,
    window: tauri::WebviewWindow,
    action: String,
) -> Result<(), String> {
    match action.as_str() {
        "drag" => window.start_dragging(),
        "minimize" => window.minimize().inspect(|_| {
            schedule_idle_webview_release(&handle);
        }),
        "close" => window.close(),
        _ => return Err("不支持的窗口操作".into()),
    }
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn client_get_autostart(handle: tauri::AppHandle) -> Result<bool, String> {
    handle.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
fn client_set_autostart(handle: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    let manager = handle.autolaunch();
    if enabled {
        manager.enable().map_err(|e| e.to_string())?;
    } else {
        manager.disable().map_err(|e| e.to_string())?;
    }
    manager.is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
async fn client_state(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    Ok(app.snapshot().await)
}

#[tauri::command]
async fn client_probe_server(
    app: tauri::State<'_, ClientApp>,
    form: ProbeForm,
) -> Result<HealthResponse, String> {
    app.probe_server(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_login(
    app: tauri::State<'_, ClientApp>,
    form: LoginForm,
) -> Result<ClientSnapshot, String> {
    app.login(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_register(
    app: tauri::State<'_, ClientApp>,
    form: RegisterForm,
) -> Result<ClientSnapshot, String> {
    app.register(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_logout(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    app.logout().await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_update_profile(
    app: tauri::State<'_, ClientApp>,
    form: UpdateProfileForm,
) -> Result<ClientSnapshot, String> {
    app.update_profile(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_delete_device(
    app: tauri::State<'_, ClientApp>,
    form: DeleteDeviceForm,
) -> Result<ClientSnapshot, String> {
    app.delete_offline_device(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_ping_peers(app: tauri::State<'_, ClientApp>) -> Result<ClientSnapshot, String> {
    Ok(app.probe_online_peers().await)
}

#[tauri::command]
async fn client_open_ssh(
    app: tauri::State<'_, ClientApp>,
    form: OpenSshForm,
) -> Result<(), String> {
    app.open_ssh(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_ssh_command(
    app: tauri::State<'_, ClientApp>,
    form: OpenSshForm,
) -> Result<String, String> {
    app.ssh_command(form).await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_mcp_config(app: tauri::State<'_, ClientApp>) -> Result<McpConfigPayload, String> {
    app.mcp_config().map_err(|e| e.message)
}

#[tauri::command]
fn client_open_logs_dir(app: tauri::State<'_, ClientApp>) -> Result<(), String> {
    app.open_logs_dir().map_err(|e| e.message)
}

#[tauri::command]
async fn client_apply_update(
    handle: tauri::AppHandle,
    app: tauri::State<'_, ClientApp>,
) -> Result<(), String> {
    app.apply_prepared_update().await.map_err(|e| e.message)?;
    request_exit(&handle);
    Ok(())
}

#[tauri::command]
async fn client_schedule_update_on_idle(
    app: tauri::State<'_, ClientApp>,
) -> Result<ClientSnapshot, String> {
    app.schedule_update_on_idle().await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_cancel_scheduled_update(
    app: tauri::State<'_, ClientApp>,
) -> Result<ClientSnapshot, String> {
    app.cancel_scheduled_update().await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_setup_macos_local_sign(
    app: tauri::State<'_, ClientApp>,
) -> Result<ClientSnapshot, String> {
    app.setup_macos_local_sign().await.map_err(|e| e.message)
}

#[tauri::command]
async fn client_dismiss_macos_local_sign_prompt(
    app: tauri::State<'_, ClientApp>,
) -> Result<ClientSnapshot, String> {
    app.dismiss_macos_local_sign_prompt()
        .await
        .map_err(|e| e.message)
}

pub fn run(app: ClientApp, root: PathBuf, minimized: bool) -> anyhow::Result<()> {
    let app_for_exit_hook = app.clone();
    let desktop = tauri::Builder::default()
        .manage(app)
        .manage(DesktopLifecycle::new(root.clone()))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![
            client_version,
            client_set_desktop_locale,
            client_window_action,
            client_get_autostart,
            client_set_autostart,
            client_state,
            client_probe_server,
            client_login,
            client_register,
            client_logout,
            client_update_profile,
            client_delete_device,
            client_ping_peers,
            client_open_ssh,
            client_ssh_command,
            client_mcp_config,
            client_open_logs_dir,
            client_apply_update,
            client_schedule_update_on_idle,
            client_cancel_scheduled_update,
            client_setup_macos_local_sign,
            client_dismiss_macos_local_sign_prompt,
        ])
        .build(tauri::generate_context!())?;

    let exit_handle = desktop.handle().clone();
    app_for_exit_hook.set_exit_hook(std::sync::Arc::new(move || {
        request_exit(&exit_handle);
    }));

    let tray_available = if cfg!(target_os = "linux") {
        false
    } else {
        match create_tray(desktop.handle()) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "托盘创建失败，关闭窗口将直接退出客户端");
                false
            }
        }
    };
    desktop
        .state::<DesktopLifecycle>()
        .tray_available
        .store(tray_available, Ordering::Release);

    let start_hidden = minimized && tray_available;
    #[cfg(target_os = "macos")]
    if start_hidden {
        let _ = desktop
            .handle()
            .set_activation_policy(tauri::ActivationPolicy::Accessory);
    }

    // 开机静默启动且托盘可用时延迟创建 WebView 窗口，保持零 UI 渲染内存常驻，点击托盘后再按需拉起。
    if !start_hidden {
        create_main_window(desktop.handle(), &root, tray_available, true)?;
        trigger_on_demand_ping(desktop.handle());
    }

    desktop.run(move |handle, event| match event {
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if label == "main" => {
            api.prevent_close();
            if handle
                .state::<DesktopLifecycle>()
                .exit_pending
                .load(Ordering::Acquire)
            {
                return;
            }
            if tray_available && handle.tray_by_id("main").is_some() {
                if let Err(error) = hide_main_to_tray(handle) {
                    tracing::warn!(%error, "隐藏窗口进托盘失败，转为正常退出");
                    request_exit(handle);
                }
            } else {
                request_exit(handle);
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Focused(true),
            ..
        } if label == "main" => {
            handle.state::<DesktopLifecycle>().cancel_idle_release();
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Resized(_),
            ..
        } if label == "main" => {
            if let Some(window) = handle.get_webview_window("main") {
                if window.is_minimized().unwrap_or(false) {
                    schedule_idle_webview_release(handle);
                }
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::ScaleFactorChanged { scale_factor, .. },
            ..
        } if label == "main" => {
            if let Some(window) = handle.get_webview_window("main") {
                ensure_valid_window_size(&window, Some(scale_factor));
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            let _ = restore_main(handle);
        }
        RunEvent::ExitRequested { api, code, .. } => {
            let lifecycle = handle.state::<DesktopLifecycle>();
            let decision = decide_exit_requested(
                lifecycle.shutdown_complete.load(Ordering::Acquire),
                lifecycle.exit_pending.load(Ordering::Acquire),
                tray_available && handle.tray_by_id("main").is_some(),
                code.is_some(),
            );
            match decision {
                ExitRequestedDecision::AllowExit => {}
                ExitRequestedDecision::KeepAliveInTray => {
                    api.prevent_exit();
                }
                ExitRequestedDecision::TriggerShutdown => {
                    api.prevent_exit();
                    request_exit(handle);
                }
            }
        }
        _ => {}
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_copy_covers_both_languages_without_cjk_in_english() {
        let en = desktop_text(true);
        let zh = desktop_text(false);
        assert_eq!(en.open, "Open StarBridge");
        assert_eq!(zh.open, "打开主界面");
        assert_eq!(en.exit, "Exit");
        assert_eq!(zh.exit, "退出");
        for s in [en.open, en.exit, en.exiting, en.tooltip] {
            assert!(!s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)));
        }
    }

    #[test]
    fn dpi_logical_size_guard_resets_corrupted_bounds_and_preserves_valid_resize() {
        assert_eq!(corrected_logical_size(480.0, 600.0), None);
        assert_eq!(corrected_logical_size(560.0, 720.0), None);
        assert_eq!(
            corrected_logical_size(240.0, 600.0),
            Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))
        );
        assert_eq!(
            corrected_logical_size(480.0, 300.0),
            Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))
        );
        assert_eq!(
            corrected_logical_size(2400.0, 2000.0),
            Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))
        );
        assert_eq!(
            corrected_logical_size(f64::NAN, 600.0),
            Some((DEFAULT_LOGICAL_WIDTH, DEFAULT_LOGICAL_HEIGHT))
        );
    }

    #[test]
    fn exit_requested_keeps_app_alive_when_destroying_idle_webview_in_tray() {
        // 托盘存活且销毁最后一个空闲 WebView（code=None）时，只阻止退出、不触发 shutdown
        assert_eq!(
            decide_exit_requested(false, false, true, false),
            ExitRequestedDecision::KeepAliveInTray
        );
        // 显式退出（带 exit code 或 exit_pending=true 或无托盘）必须走优雅关闭
        assert_eq!(
            decide_exit_requested(false, false, true, true),
            ExitRequestedDecision::TriggerShutdown
        );
        assert_eq!(
            decide_exit_requested(false, true, true, false),
            ExitRequestedDecision::TriggerShutdown
        );
        assert_eq!(
            decide_exit_requested(false, false, false, false),
            ExitRequestedDecision::TriggerShutdown
        );
        // shutdown 完成后放行真正退出
        assert_eq!(
            decide_exit_requested(true, true, true, true),
            ExitRequestedDecision::AllowExit
        );
    }

    #[test]
    fn idle_release_generation_cancels_stale_timers_on_restore() {
        let lifecycle = DesktopLifecycle::new(PathBuf::from("test-root"));
        let g1 = lifecycle.next_idle_release_gen();
        assert_eq!(lifecycle.current_idle_release_gen(), g1);

        // 恢复窗口后取消旧倒计时，g1 失效
        lifecycle.cancel_idle_release();
        assert_ne!(lifecycle.current_idle_release_gen(), g1);

        // 再次隐藏生成新代际 g2
        let g2 = lifecycle.next_idle_release_gen();
        assert!(g2 > g1);
        assert_eq!(lifecycle.current_idle_release_gen(), g2);
        assert_eq!(IDLE_WEBVIEW_RELEASE_SECS, 180);
    }
}
