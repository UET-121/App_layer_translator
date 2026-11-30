#[cfg(windows)]
mod win_app {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::{Arc, Mutex};

    use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
    use tracing::{info, warn};
    use windows::core::w;
    use windows::Win32::Foundation::{
        GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::System::WinRT::{
        RoInitialize, RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED,
    };
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW,
        TranslateMessage, GWLP_USERDATA, HWND_MESSAGE, MSG, WM_COMMAND, WM_HOTKEY, WM_LBUTTONUP,
        WM_RBUTTONUP, WNDCLASSEXW,
    };

    use app_layer_translator::capture::bitblt::{
        get_window_title, list_app_windows, own_process_id,
    };
    use app_layer_translator::capture::ScreenRect;
    use app_layer_translator::config::AppConfig;
    use app_layer_translator::hotkeys::{HotkeyAction, HotkeyManager};
    use app_layer_translator::overlay::inplace_overlay::InPlaceOverlayWindow;
    use app_layer_translator::overlay::region_hud::RegionHudWindow;
    use app_layer_translator::overlay::region_selector::pick_screen_region;
    use app_layer_translator::overlay::renderer::LayeredD2DRenderer;
    use app_layer_translator::ui::settings_dialog::SettingsDialog;
    use app_layer_translator::ui::toolbar::ToolbarWindow;
    use app_layer_translator::ui::tray::TrayIcon;
    use app_layer_translator::ui::{
        AppCommand, UiEvent, CMD_CLEAR_CACHE, CMD_EXIT, CMD_OPEN_SETTINGS, CMD_PICK_APP,
        CMD_SCAN_WINDOW, CMD_SELECT_APP_AUTO, CMD_SELECT_APP_FIRST, CMD_SELECT_APP_LAST,
        CMD_SELECT_REGION, CMD_TOGGLE_LOCK, CMD_TOGGLE_REALTIME, CMD_TOGGLE_REGION_STYLE,
        CMD_TOGGLE_SNAPSHOT_BACKDROP, CMD_TOGGLE_TOOLBAR, CMD_TOGGLE_VISIBILITY,
        WM_APP_CLEAR_CACHE, WM_APP_DOWNLOAD_MODELS, WM_APP_SETTINGS_SAVED, WM_APP_TRAY_CALLBACK,
        WM_APP_UI_EVENT,
    };
    use app_layer_translator::worker::{run_worker, UiWakeup};

    struct WinWakeup {
        hwnd_raw: isize,
    }

    impl UiWakeup for WinWakeup {
        fn wake(&self) {
            unsafe {
                let hwnd = HWND(self.hwnd_raw as *mut c_void);
                let _ = PostMessageW(hwnd, WM_APP_UI_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }

    struct ControllerState {
        shared_config: Arc<Mutex<AppConfig>>,
        cmd_tx: UnboundedSender<AppCommand>,
        ui_rx: UnboundedReceiver<UiEvent>,
        renderer: LayeredD2DRenderer,
        hud: RegionHudWindow,
        inplace: InPlaceOverlayWindow,
        toolbar: ToolbarWindow,
        tray: TrayIcon,
        hotkeys: HotkeyManager,
        settings: Option<SettingsDialog>,
        locked_target_hwnd: Option<isize>,
        app_picker_list: Vec<(isize, String)>,
        realtime_running: bool,
        locked: bool,
        overlay_visible: bool,
        region_inplace: bool,
        inplace_is_full_window: bool,
        status_text: String,
    }

    impl ControllerState {
        fn app_button_label(&self) -> String {
            match self.locked_target_hwnd {
                None => "App: Auto ▾".to_string(),
                Some(raw) => {
                    let title = get_window_title(HWND(raw as *mut c_void));
                    if title.trim().is_empty() {
                        "App: Locked ▾".to_string()
                    } else {
                        let short: String = title.chars().take(10).collect();
                        format!("App: {short} ▾")
                    }
                }
            }
        }

        fn sync_toolbar(&self) {
            let label = self.app_button_label();
            self.toolbar.update_states(
                self.realtime_running,
                self.locked,
                self.inplace.is_snapshot_backdrop(),
                &label,
                &self.status_text,
            );
        }
    }

    pub fn run() {
        std::panic::set_hook(Box::new(|info| {
            let log_path = AppConfig::app_data_dir().join("crash.log");
            if let Some(parent) = log_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Unknown panic payload".to_string()
            };
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            let entry = format!("PANIC at {loc}: {payload}\n");
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
            {
                use std::io::Write;
                let _ = file.write_all(entry.as_bytes());
            }
            tracing::error!("PANIC at {loc}: {payload}");
        }));

        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = RoInitialize(RO_INIT_SINGLETHREADED);

            let _mutex = CreateMutexW(None, false, w!("Local\\AppLayerTranslatorSingleInstance"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return;
            }
        }

        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::from_default_env()
                    .add_directive("app_layer_translator=info".parse().unwrap()),
            )
            .try_init();

        let cfg_path = AppConfig::default_config_path();
        let cfg = AppConfig::load_or_default(&cfg_path).unwrap_or_default();
        let shared_config = Arc::new(Mutex::new(cfg.clone()));

        let controller_hwnd = unsafe {
            let hinstance = GetModuleHandleW(None).expect("GetModuleHandleW");
            let class_name = w!("AppLayerTranslatorController");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(controller_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            CreateWindowExW(
                Default::default(),
                class_name,
                w!("Controller"),
                Default::default(),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinstance,
                None,
            )
            .expect("Create controller HWND")
        };

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<AppCommand>();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();

        let wakeup: Arc<dyn UiWakeup> = Arc::new(WinWakeup {
            hwnd_raw: controller_hwnd.0 as isize,
        });

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .on_thread_start(|| unsafe {
                let _ = RoInitialize(RO_INIT_MULTITHREADED);
            })
            .build()
            .expect("Tokio runtime");

        let worker_cfg = cfg.clone();
        let renderer = LayeredD2DRenderer::new().expect("Direct2D/DirectWrite init");
        let hud_rect = cfg.overlay.hud_rect.unwrap_or(ScreenRect {
            x: 60,
            y: 80,
            width: 480,
            height: 120,
        });
        let hud = RegionHudWindow::create(
            hud_rect,
            cfg.overlay.font_family.clone(),
            cfg.overlay.font_size,
            cfg.overlay.bg_opacity,
            cfg.overlay.click_through_locked,
        )
        .expect("Create HUD");

        let inplace = InPlaceOverlayWindow::create(
            cfg.overlay.font_family.clone(),
            cfg.overlay.bg_opacity,
        )
        .expect("Create InPlace Overlay");

        let toolbar = ToolbarWindow::create(controller_hwnd).expect("Create Toolbar");
        let tray = TrayIcon::create(controller_hwnd).expect("Create TrayIcon");

        let mut hotkeys = HotkeyManager::new(controller_hwnd);
        let hk_warnings = hotkeys.register_all(&cfg.hotkeys);
        for w in hk_warnings {
            info!("Hotkey warning: {w}");
        }

        let state = Box::new(RefCell::new(ControllerState {
            shared_config,
            cmd_tx: cmd_tx.clone(),
            ui_rx,
            renderer,
            hud,
            inplace,
            toolbar,
            tray,
            hotkeys,
            settings: None,
            locked_target_hwnd: None,
            app_picker_list: Vec::new(),
            realtime_running: false,
            locked: cfg.overlay.click_through_locked,
            overlay_visible: true,
            region_inplace: true,
            inplace_is_full_window: false,
            status_text: "Idle".to_string(),
        }));
        state.borrow().sync_toolbar();

        unsafe {
            SetWindowLongPtrW(
                controller_hwnd,
                GWLP_USERDATA,
                Box::into_raw(state) as isize,
            );

            // Spawn the worker only after GWLP_USERDATA is initialized so WM_APP_UI_EVENT
            // can never race ahead of controller state setup.
            runtime.spawn(async move {
                run_worker(worker_cfg, cmd_rx, ui_tx, wakeup).await;
            });

            let mut msg = MSG::default();
            loop {
                let gm = GetMessageW(&mut msg, None, 0, 0).0;
                if gm <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let ptr = GetWindowLongPtrW(controller_hwnd, GWLP_USERDATA)
                as *mut RefCell<ControllerState>;
            SetWindowLongPtrW(controller_hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                let cell = Box::from_raw(ptr);
                let _ = cell.borrow().cmd_tx.send(AppCommand::Shutdown);
                drop(cell);
            }
            let _ = DestroyWindow(controller_hwnd);
        }
    }

    fn handle_command(controller_hwnd: HWND, cell: &RefCell<ControllerState>, cmd_id: u16) {
        let Ok(mut state_guard) = cell.try_borrow_mut() else {
            return;
        };
        let state = &mut *state_guard;

        if cmd_id == CMD_SELECT_APP_AUTO {
            state.locked_target_hwnd = None;
            let _ = state.cmd_tx.send(AppCommand::SetTargetWindow(None));
            state.status_text = "Auto App".to_string();
            state.sync_toolbar();
            return;
        }
        if (CMD_SELECT_APP_FIRST..=CMD_SELECT_APP_LAST).contains(&cmd_id) {
            let idx = (cmd_id - CMD_SELECT_APP_FIRST) as usize;
            if let Some((raw_hwnd, _title)) = state.app_picker_list.get(idx).cloned() {
                state.locked_target_hwnd = Some(raw_hwnd);
                let _ = state.cmd_tx.send(AppCommand::SetTargetWindow(Some(raw_hwnd)));
                state.status_text = "Locked App".to_string();
                state.sync_toolbar();
            }
            return;
        }

        match cmd_id {
            CMD_PICK_APP => {
                let list = list_app_windows(own_process_id());
                state.app_picker_list = list.clone();
                let locked_target = state.locked_target_hwnd;
                let btn_app = state.toolbar.app_button_hwnd();
                drop(state_guard);
                ToolbarWindow::show_app_picker_menu_at(btn_app, controller_hwnd, &list, locked_target);
            }
            CMD_TOGGLE_SNAPSHOT_BACKDROP => {
                let next = !state.inplace.is_snapshot_backdrop();
                state.inplace.set_snapshot_backdrop(&state.renderer, next);
                state.sync_toolbar();
            }
            CMD_TOGGLE_REGION_STYLE => {
                state.region_inplace = !state.region_inplace;
                if state.region_inplace {
                    state.hud.set_visible(&state.renderer, false);
                } else {
                    state.inplace.hide();
                    state.hud.set_visible(&state.renderer, state.overlay_visible);
                }
            }
            CMD_SELECT_REGION => {
                drop(state_guard);
                if let Some(region) = pick_screen_region() {
                    let Ok(mut state_guard) = cell.try_borrow_mut() else {
                        return;
                    };
                    let state = &mut *state_guard;
                    if let Ok(mut cfg) = state.shared_config.lock() {
                        cfg.overlay.region = Some(region);
                        let _ = cfg.save_to(&AppConfig::default_config_path());
                    }
                    if !state.region_inplace {
                        state.hud.move_near_region(&state.renderer, region);
                    } else {
                        state.hud.set_visible(&state.renderer, false);
                    }
                    state.overlay_visible = true;
                    state.realtime_running = true;
                    let _ = state.cmd_tx.send(AppCommand::SetRegion(region));
                    let _ = state.cmd_tx.send(AppCommand::SetRealtimeRunning(true));
                    state.status_text = "Running".to_string();
                    state.sync_toolbar();
                }
            }
            CMD_TOGGLE_REALTIME => {
                let has_region = state
                    .shared_config
                    .lock()
                    .ok()
                    .and_then(|c| c.overlay.region)
                    .is_some();
                if !has_region && !state.realtime_running {
                    drop(state_guard);
                    handle_command(controller_hwnd, cell, CMD_SELECT_REGION);
                    return;
                }
                state.realtime_running = !state.realtime_running;
                if state.realtime_running && state.overlay_visible && !state.region_inplace {
                    state.hud.set_visible(&state.renderer, true);
                } else if !state.realtime_running && state.region_inplace {
                    state.inplace.hide();
                }
                let _ = state
                    .cmd_tx
                    .send(AppCommand::SetRealtimeRunning(state.realtime_running));
                state.status_text = if state.realtime_running {
                    "Running".into()
                } else {
                    "Paused".into()
                };
                state.sync_toolbar();
            }
            CMD_SCAN_WINDOW => {
                if state.inplace.is_active() && state.inplace_is_full_window {
                    state.inplace.hide();
                    state.inplace_is_full_window = false;
                    state.status_text = if state.realtime_running { "Running" } else { "Idle" }.into();
                    state.sync_toolbar();
                } else {
                    let _ = state
                        .cmd_tx
                        .send(AppCommand::ScanWindow(state.locked_target_hwnd));
                }
            }
            CMD_TOGGLE_LOCK => {
                state.locked = !state.locked;
                state.hud.set_locked(&state.renderer, state.locked);
                if let Ok(mut cfg) = state.shared_config.lock() {
                    cfg.overlay.click_through_locked = state.locked;
                    cfg.overlay.hud_rect = Some(state.hud.rect());
                    let _ = cfg.save_to(&AppConfig::default_config_path());
                }
                state.sync_toolbar();
            }
            CMD_TOGGLE_VISIBILITY => {
                state.overlay_visible = !state.overlay_visible;
                if !state.overlay_visible {
                    state.hud.set_visible(&state.renderer, false);
                    state.inplace.hide();
                } else if !state.region_inplace {
                    state.hud.set_visible(&state.renderer, true);
                } else {
                    state.inplace.rerender_cached(&state.renderer);
                }
            }
            CMD_TOGGLE_TOOLBAR => {
                let next = !state.toolbar.is_visible();
                state.toolbar.set_visible(next);
            }
            CMD_OPEN_SETTINGS => {
                let already_open = state
                    .settings
                    .as_ref()
                    .map(|s| s.is_open())
                    .unwrap_or(false);
                if !already_open {
                    state.settings = None;
                    if let Ok(dlg) = SettingsDialog::open(controller_hwnd, state.shared_config.clone())
                    {
                        state.settings = Some(dlg);
                    }
                }
            }
            CMD_CLEAR_CACHE => {
                state.inplace.hide();
                state.inplace_is_full_window = false;
                let _ = state.cmd_tx.send(AppCommand::ClearCache);
            }
            CMD_EXIT => unsafe {
                PostQuitMessage(0);
            },
            _ => {}
        }
    }

    unsafe extern "system" fn controller_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<ControllerState>;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let cell = &*ptr;

        match msg {
            WM_HOTKEY => {
                if let Some(action) = HotkeyAction::from_id(wparam.0 as i32) {
                    let cmd = match action {
                        HotkeyAction::SelectRegion => CMD_SELECT_REGION,
                        HotkeyAction::ToggleRealtime => CMD_TOGGLE_REALTIME,
                        HotkeyAction::ScanWindow => CMD_SCAN_WINDOW,
                        HotkeyAction::ToggleLock => CMD_TOGGLE_LOCK,
                        HotkeyAction::ToggleVisibility => CMD_TOGGLE_VISIBILITY,
                    };
                    handle_command(hwnd, cell, cmd);
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd_id = (wparam.0 & 0xFFFF) as u16;
                handle_command(hwnd, cell, cmd_id);
                LRESULT(0)
            }
            WM_APP_TRAY_CALLBACK => {
                let ev = (lparam.0 & 0xFFFF) as u32;
                if ev == WM_RBUTTONUP {
                    let snapshot = cell.try_borrow_mut().ok().map(|state| {
                        (
                            state.tray.controller_hwnd(),
                            state.realtime_running,
                            state.locked,
                            state.overlay_visible,
                            state.toolbar.is_visible(),
                            state.inplace.is_snapshot_backdrop(),
                            state.region_inplace,
                        )
                    });
                    if let Some((
                        tray_hwnd,
                        realtime_running,
                        locked,
                        overlay_visible,
                        toolbar_visible,
                        snap_backdrop,
                        region_inplace,
                    )) = snapshot
                    {
                        TrayIcon::show_context_menu_for_hwnd(
                            tray_hwnd,
                            realtime_running,
                            locked,
                            overlay_visible,
                            toolbar_visible,
                            snap_backdrop,
                            region_inplace,
                        );
                    }
                } else if ev == WM_LBUTTONUP {
                    if let Ok(mut state) = cell.try_borrow_mut() {
                        let next = !state.toolbar.is_visible();
                        state.toolbar.set_visible(next);
                    }
                }
                LRESULT(0)
            }
            WM_APP_SETTINGS_SAVED => {
                if let Ok(mut state_guard) = cell.try_borrow_mut() {
                    let state = &mut *state_guard;
                    let cfg_opt = state.shared_config.lock().ok().map(|g| g.clone());
                    if let Some(cfg) = cfg_opt {
                        state.hud.update_style(
                            &state.renderer,
                            cfg.overlay.font_family.clone(),
                            cfg.overlay.font_size,
                            cfg.overlay.bg_opacity,
                        );
                        state.inplace.update_style(
                            &state.renderer,
                            cfg.overlay.font_family.clone(),
                            cfg.overlay.bg_opacity,
                        );
                        let _ = state.hotkeys.register_all(&cfg.hotkeys);
                        let _ = state.cmd_tx.send(AppCommand::ReloadConfig(cfg));
                    }
                }
                LRESULT(0)
            }
            WM_APP_DOWNLOAD_MODELS => {
                if let Ok(state) = cell.try_borrow_mut() {
                    let _ = state.cmd_tx.send(AppCommand::DownloadOnnxModels);
                }
                LRESULT(0)
            }
            WM_APP_CLEAR_CACHE => {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.inplace.hide();
                    state.inplace_is_full_window = false;
                    let _ = state.cmd_tx.send(AppCommand::ClearCache);
                }
                LRESULT(0)
            }
            WM_APP_UI_EVENT => {
                while let Ok(ev) = {
                    let Ok(mut state) = cell.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let recv_res = state.ui_rx.try_recv();
                    drop(state);
                    recv_res
                } {
                    let Ok(mut state_guard) = cell.try_borrow_mut() else {
                        break;
                    };
                    let state = &mut *state_guard;
                    match ev {
                        UiEvent::RegionTranslation {
                            text,
                            snapshot,
                            badge,
                        } => {
                            if state.overlay_visible {
                                if state.region_inplace {
                                    state.hud.set_visible(&state.renderer, false);
                                    state.inplace_is_full_window = false;
                                    state.inplace.show_snapshot(&state.renderer, snapshot);
                                } else {
                                    state.hud.set_visible(&state.renderer, true);
                                    state
                                        .hud
                                        .set_text_and_render(&state.renderer, text, badge.clone());
                                }
                            }
                            state.status_text = badge;
                            state.sync_toolbar();
                        }
                        UiEvent::InPlaceTranslation { snapshot, badge } => {
                            state.overlay_visible = true;
                            state.hud.set_visible(&state.renderer, false);
                            state.inplace_is_full_window = true;
                            state.inplace.show_snapshot(&state.renderer, snapshot);
                            state.status_text = badge;
                            state.sync_toolbar();
                        }
                        UiEvent::StatusText(s) => {
                            state.status_text = s;
                            state.sync_toolbar();
                        }
                        UiEvent::ModelDownloadStatus(s) => {
                            if let Some(dlg) = &state.settings {
                                if dlg.is_open() {
                                    dlg.set_download_status(&s);
                                } else {
                                    state.settings = None;
                                }
                            }
                        }
                        UiEvent::ErrorNotice(err) => {
                            warn!("Worker error notice: {err}");
                            let short: String = err.chars().take(28).collect();
                            state.status_text = format!("Err: {short}");
                            state.sync_toolbar();
                        }
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn main() {
    #[cfg(windows)]
    win_app::run();

    #[cfg(not(windows))]
    {
        println!(
            "app-layer-translator is a native Windows 10/11 overlay application.\n\
             Run `cargo test` here to verify core modules, or build for Windows with:\n\
             cargo build --release --target x86_64-pc-windows-msvc"
        );
    }
}
