use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use hlc_scanner_core::pdf::build_pdf_from_scanned_pages;
use hlc_scanner_core::queue::{OfflineQueue, OfflineQueueItem};
use hlc_scanner_core::{wia, ScanOptions, ScannedPage, ScannerInfo};
use serde::{Deserialize, Serialize};
use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as AutostartExt};
use tauri_plugin_notification::NotificationExt;

const OFFLINE_URL: &str = if cfg!(windows) {
    "http://tauri.localhost/index.html"
} else {
    "tauri://localhost/index.html"
};
const DEV_URL: &str = "https://dev-archive-hlc.mohandl3g.ly/";
const PROD_URL: &str = "https://archive-hlc.mohandl3g.ly/";

/// Bridge injected only on official HLC origins so the web page can talk directly to the built-in
/// Rust scanner, offline queue, and native desktop notifications without localhost ports or scripts.
const BRIDGE_INIT_SCRIPT: &str = r#"
(function () {
  var allowed = {
    "https://dev-archive-hlc.mohandl3g.ly": true,
    "https://archive-hlc.mohandl3g.ly": true
  };
  if (!allowed[window.location.origin]) return;
  function inv(cmd, args) {
    if (!window.__TAURI_INTERNALS__ || typeof window.__TAURI_INTERNALS__.invoke !== "function") {
      return Promise.reject(new Error("Desktop IPC unavailable"));
    }
    return window.__TAURI_INTERNALS__.invoke(cmd, args || {});
  }
  window.HLCDesktop = {
    isDesktop: true,
    version: "0.1.0",
    listScanners: function () { return inv("list_scanners"); },
    scanPages: function (options) { return inv("scan_pages", { options: options || {} }); },
    buildPdf: function (pages) { return inv("build_pdf_from_pages", { pages: pages || [] }); },
    enqueueOfflineScan: function (title, pageCount, pdfBase64) {
      return inv("enqueue_offline_scan", { title: title || "", pageCount: pageCount || 0, pdfBase64: pdfBase64 || "" });
    },
    listOfflineScans: function () { return inv("list_offline_scans"); },
    readOfflineScan: function (id) { return inv("read_offline_scan", { id: id }); },
    deleteOfflineScan: function (id) { return inv("delete_offline_scan", { id: id }); },
    notify: function (title, body) { return inv("show_notification", { title: title || "Archive-HLC", body: body || "" }); },
    getEnvironment: function () { return inv("get_environment"); },
    switchEnvironment: function (env) { return inv("switch_environment", { env: env }); }
  };
})();
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DesktopSettings {
    environment: String,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            // Default to Dev for initial pilot testing; switchable to Prod from the tray menu.
            environment: "dev".to_string(),
        }
    }
}

struct AppState {
    settings_path: PathBuf,
    settings: Mutex<DesktopSettings>,
    queue: OfflineQueue,
}

impl AppState {
    fn load(data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
        let settings_path = data_dir.join("settings.json");
        let settings = if settings_path.exists() {
            fs::read_to_string(&settings_path)
                .ok()
                .and_then(|s| serde_json::from_str::<DesktopSettings>(&s).ok())
                .unwrap_or_default()
        } else {
            DesktopSettings::default()
        };
        let queue = OfflineQueue::new(data_dir.join("offline-queue")).map_err(|e| e.to_string())?;
        Ok(Self {
            settings_path,
            settings: Mutex::new(settings),
            queue,
        })
    }

    fn save_env(&self, env: &str) -> Result<(), String> {
        let mut guard = self.settings.lock().map_err(|_| "State lock poisoned".to_string())?;
        guard.environment = env.to_string();
        let json = serde_json::to_string_pretty(&*guard).map_err(|e| e.to_string())?;
        fs::write(&self.settings_path, json).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn current_env(&self) -> String {
        self.settings
            .lock()
            .map(|g| g.environment.clone())
            .unwrap_or_else(|_| "dev".to_string())
    }
}

fn env_url(env: &str) -> &'static str {
    if env == "prod" {
        PROD_URL
    } else {
        DEV_URL
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScannersResponse {
    ok: bool,
    scanners: Vec<ScannerInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanResponse {
    ok: bool,
    pages: Vec<ScannedPage>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PdfResponse {
    ok: bool,
    base64: String,
    size_bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadOfflineResponse {
    ok: bool,
    item: OfflineQueueItem,
    base64: String,
}

#[tauri::command]
async fn list_scanners() -> Result<ScannersResponse, String> {
    let scanners = tauri::async_runtime::spawn_blocking(wia::list_scanners)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(ScannersResponse { ok: true, scanners })
}

#[tauri::command]
async fn scan_pages(options: Option<ScanOptions>) -> Result<ScanResponse, String> {
    let opts = options.unwrap_or_default();
    let pages = tauri::async_runtime::spawn_blocking(move || wia::scan_pages(&opts))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(ScanResponse { ok: true, pages })
}

#[tauri::command]
async fn build_pdf_from_pages(pages: Vec<ScannedPage>) -> Result<PdfResponse, String> {
    let pdf = tauri::async_runtime::spawn_blocking(move || build_pdf_from_scanned_pages(&pages))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let size_bytes = pdf.len();
    Ok(PdfResponse {
        ok: true,
        base64: BASE64.encode(pdf),
        size_bytes,
    })
}

#[tauri::command]
fn enqueue_offline_scan(
    state: State<'_, AppState>,
    title: String,
    page_count: u32,
    pdf_base64: String,
) -> Result<OfflineQueueItem, String> {
    let bytes = BASE64
        .decode(pdf_base64.trim())
        .map_err(|e| format!("Invalid PDF base64: {e}"))?;
    state
        .queue
        .enqueue_pdf(&title, page_count, &bytes)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_offline_scans(state: State<'_, AppState>) -> Result<Vec<OfflineQueueItem>, String> {
    state.queue.list().map_err(|e| e.to_string())
}

#[tauri::command]
fn read_offline_scan(
    state: State<'_, AppState>,
    id: String,
) -> Result<ReadOfflineResponse, String> {
    let (item, base64) = state
        .queue
        .read_pdf_base64(&id)
        .map_err(|e| e.to_string())?;
    Ok(ReadOfflineResponse {
        ok: true,
        item,
        base64,
    })
}

#[tauri::command]
fn delete_offline_scan(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state.queue.remove(&id).map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
fn show_notification(app: AppHandle, title: String, body: String) -> Result<(), String> {
    app.notification()
        .builder()
        .title(&title)
        .body(&body)
        .show()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_environment(state: State<'_, AppState>) -> String {
    state.current_env()
}

#[tauri::command]
fn switch_environment(app: AppHandle, state: State<'_, AppState>, env: String) -> Result<(), String> {
    let normalized = if env == "prod" { "prod" } else { "dev" };
    state.save_env(normalized)?;
    if let Some(window) = app.get_webview_window("main") {
        let parsed = tauri::Url::parse(env_url(normalized)).map_err(|e| e.to_string())?;
        window.navigate(parsed).map_err(|e| e.to_string())?;
        let _ = window.show();
        let _ = window.set_focus();
    }
    Ok(())
}

fn reveal_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            reveal_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let app_state = AppState::load(data_dir).map_err(std::io::Error::other)?;
            let initial_env = app_state.current_env();
            let pending_count = app_state.queue.list().map(|v| v.len()).unwrap_or(0);
            app.manage(app_state);

            let start_url: tauri::Url = env_url(&initial_env).parse()?;
            let start_minimized = std::env::args().any(|a| a == "--minimized");

            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(start_url))
                .title("Archive-HLC")
                .inner_size(1280.0, 840.0)
                .min_inner_size(960.0, 640.0)
                .visible(!start_minimized)
                .initialization_script(BRIDGE_INIT_SCRIPT)
                .build()?;

            // Hide to tray on close so scanner & notifications remain ready.
            let win_handle = window.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = win_handle.hide();
                }
            });

            // Build system tray menu
            let autostart_enabled = app.autolaunch().is_enabled().unwrap_or(false);
            let open_item = MenuItemBuilder::with_id("open", "Open Archive-HLC").build(app)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let env_dev_item = CheckMenuItemBuilder::with_id("env_dev", "Environment: Dev (Test)")
                .checked(initial_env != "prod")
                .build(app)?;
            let env_prod_item = CheckMenuItemBuilder::with_id("env_prod", "Environment: Production")
                .checked(initial_env == "prod")
                .build(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let offline_item =
                MenuItemBuilder::with_id("offline_queue", "Offline Scan Queue").build(app)?;
            let autostart_item = CheckMenuItemBuilder::with_id("autostart", "Start with Windows")
                .checked(autostart_enabled)
                .build(app)?;
            let sep3 = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

            let menu = MenuBuilder::new(app)
                .items(&[
                    &open_item,
                    &sep1,
                    &env_dev_item,
                    &env_prod_item,
                    &sep2,
                    &offline_item,
                    &autostart_item,
                    &sep3,
                    &quit_item,
                ])
                .build()?;

            let dev_chk = env_dev_item.clone();
            let prod_chk = env_prod_item.clone();
            let auto_chk = autostart_item.clone();

            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("Archive-HLC")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "open" => reveal_main_window(app),
                    "env_dev" => {
                        let st = app.state::<AppState>();
                        let _ = st.save_env("dev");
                        let _ = dev_chk.set_checked(true);
                        let _ = prod_chk.set_checked(false);
                        if let Some(w) = app.get_webview_window("main") {
                            if let Ok(u) = DEV_URL.parse() {
                                let _ = w.navigate(u);
                            }
                            reveal_main_window(app);
                        }
                    }
                    "env_prod" => {
                        let st = app.state::<AppState>();
                        let _ = st.save_env("prod");
                        let _ = dev_chk.set_checked(false);
                        let _ = prod_chk.set_checked(true);
                        if let Some(w) = app.get_webview_window("main") {
                            if let Ok(u) = PROD_URL.parse() {
                                let _ = w.navigate(u);
                            }
                            reveal_main_window(app);
                        }
                    }
                    "offline_queue" => {
                        if let Some(w) = app.get_webview_window("main") {
                            if let Ok(u) = tauri::Url::parse(OFFLINE_URL) {
                                let _ = w.navigate(u);
                            }
                            reveal_main_window(app);
                        }
                    }
                    "autostart" => {
                        let launcher = app.autolaunch();
                        let currently = launcher.is_enabled().unwrap_or(false);
                        let res = if currently {
                            launcher.disable()
                        } else {
                            launcher.enable()
                        };
                        if res.is_ok() {
                            let _ = auto_chk.set_checked(!currently);
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        reveal_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;

            if pending_count > 0 {
                let _ = app
                    .notification()
                    .builder()
                    .title("Archive-HLC")
                    .body(format!("You have {pending_count} queued scan(s) waiting to upload."))
                    .show();
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_scanners,
            scan_pages,
            build_pdf_from_pages,
            enqueue_offline_scan,
            list_offline_scans,
            read_offline_scan,
            delete_offline_scan,
            show_notification,
            get_environment,
            switch_environment,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Archive-HLC desktop application");
}
