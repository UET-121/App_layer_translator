use std::mem::size_of;
use std::sync::{Arc, Mutex};

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT, HGDIOBJ};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, IsWindow, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW,
    SetWindowLongPtrW, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOHSCROLL, ES_PASSWORD, GWLP_USERDATA, HMENU, IDC_ARROW, SW_SHOW,
    WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::config::{AppConfig, OcrEngineKind, TranslatorEngineKind};
use crate::ui::{WM_APP_CLEAR_CACHE, WM_APP_DOWNLOAD_MODELS, WM_APP_SETTINGS_SAVED};

const ID_COMBO_TRANSLATOR: u16 = 2001;
const ID_EDIT_API_KEY: u16 = 2002;
const ID_EDIT_MODEL: u16 = 2003;
const ID_EDIT_ENDPOINT: u16 = 2004;
const ID_CHK_FALLBACK: u16 = 2005;
const ID_EDIT_LOCAL_ENDPOINT: u16 = 2006;
const ID_COMBO_OCR: u16 = 2007;
const ID_EDIT_WINRT_LANG: u16 = 2008;
const ID_EDIT_POLL_MS: u16 = 2009;
const ID_EDIT_OPACITY: u16 = 2010;
const ID_EDIT_FONT_SIZE: u16 = 2011;
const ID_BTN_DOWNLOAD_MODELS: u16 = 2012;
const ID_BTN_SAVE: u16 = 2013;
const ID_BTN_CANCEL: u16 = 2014;
const ID_EDIT_CACHE_ENTRIES: u16 = 2015;
const ID_EDIT_CACHE_MB: u16 = 2016;
const ID_BTN_CLEAR_CACHE: u16 = 2017;

struct SettingsDialogState {
    controller_hwnd: HWND,
    shared_config: Arc<Mutex<AppConfig>>,
    combo_translator: HWND,
    edit_api_key: HWND,
    edit_model: HWND,
    edit_endpoint: HWND,
    chk_fallback: HWND,
    edit_local_endpoint: HWND,
    combo_ocr: HWND,
    edit_winrt_lang: HWND,
    edit_poll_ms: HWND,
    edit_opacity: HWND,
    edit_font_size: HWND,
    edit_cache_entries: HWND,
    edit_cache_mb: HWND,
    lbl_download_status: HWND,
}

pub struct SettingsDialog {
    hwnd: HWND,
}

impl SettingsDialog {
    pub fn open(
        controller_hwnd: HWND,
        shared_config: Arc<Mutex<AppConfig>>,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class_name = w!("AppLayerTranslatorSettings");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(settings_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                    (windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 + 1) as usize
                        as *mut std::ffi::c_void,
                ),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                Default::default(),
                class_name,
                w!("App Layer Translator — Settings"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                160,
                120,
                470,
                518,
                None,
                None,
                hinstance,
                None,
            )?;

            let font = GetStockObject(DEFAULT_GUI_FONT);
            let cfg = shared_config
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();

            let mut y = 14;
            make_label(hwnd, hinstance, font, "Translator Engine:", 16, y + 3, 140, 20)?;
            let combo_translator = make_combo(hwnd, hinstance, font, 165, y, 275, 160, ID_COMBO_TRANSLATOR)?;
            for item in [
                w!("Google Free (Auto -> EN)"),
                w!("Gemini API"),
                w!("OpenAI-Compatible (OpenAI / Ollama / Groq)"),
                w!("DeepL API"),
                w!("Offline Only"),
            ] {
                SendMessageW(combo_translator, CB_ADDSTRING, WPARAM(0), LPARAM(item.as_ptr() as isize));
            }
            let tr_idx = match cfg.translator_engine {
                TranslatorEngineKind::GoogleFree => 0,
                TranslatorEngineKind::Gemini => 1,
                TranslatorEngineKind::OpenAiCompatible => 2,
                TranslatorEngineKind::DeepL => 3,
                TranslatorEngineKind::Offline => 4,
            };
            SendMessageW(combo_translator, CB_SETCURSEL, WPARAM(tr_idx), LPARAM(0));

            y += 32;
            make_label(hwnd, hinstance, font, "API Key (DPAPI safe):", 16, y + 3, 140, 20)?;
            let key_placeholder = if cfg.encrypted_api_key.is_empty() { "" } else { "********" };
            let edit_api_key = make_edit(hwnd, hinstance, font, key_placeholder, 165, y, 275, 22, ID_EDIT_API_KEY, true)?;

            y += 30;
            make_label(hwnd, hinstance, font, "API Model:", 16, y + 3, 140, 20)?;
            let edit_model = make_edit(hwnd, hinstance, font, &cfg.api_model, 165, y, 275, 22, ID_EDIT_MODEL, false)?;

            y += 30;
            make_label(hwnd, hinstance, font, "API Endpoint (opt):", 16, y + 3, 140, 20)?;
            let edit_endpoint = make_edit(hwnd, hinstance, font, &cfg.api_endpoint, 165, y, 275, 22, ID_EDIT_ENDPOINT, false)?;

            y += 30;
            let chk_fallback = CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                w!("Enable Offline Fallback when online fails"),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                165,
                y,
                275,
                22,
                hwnd,
                HMENU(ID_CHK_FALLBACK as usize as *mut std::ffi::c_void),
                hinstance,
                None,
            )?;
            SendMessageW(chk_fallback, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            SendMessageW(
                chk_fallback,
                BM_SETCHECK,
                WPARAM(if cfg.offline_fallback_enabled { 1 } else { 0 }),
                LPARAM(0),
            );

            y += 30;
            make_label(hwnd, hinstance, font, "Local LLM URL:", 16, y + 3, 140, 20)?;
            let edit_local_endpoint = make_edit(hwnd, hinstance, font, &cfg.local_llm_endpoint, 165, y, 275, 22, ID_EDIT_LOCAL_ENDPOINT, false)?;

            y += 36;
            make_label(hwnd, hinstance, font, "OCR Backend:", 16, y + 3, 140, 20)?;
            let combo_ocr = make_combo(hwnd, hinstance, font, 165, y, 275, 100, ID_COMBO_OCR)?;
            SendMessageW(combo_ocr, CB_ADDSTRING, WPARAM(0), LPARAM(w!("Auto (ONNX PP-OCR Multilingual)").as_ptr() as isize));
            SendMessageW(combo_ocr, CB_ADDSTRING, WPARAM(0), LPARAM(w!("Windows Native WinRT OCR (0 MB)").as_ptr() as isize));
            let ocr_idx = match cfg.ocr_engine {
                OcrEngineKind::AutoOnnx => 0,
                OcrEngineKind::WinRt => 1,
            };
            SendMessageW(combo_ocr, CB_SETCURSEL, WPARAM(ocr_idx), LPARAM(0));

            y += 32;
            make_label(hwnd, hinstance, font, "WinRT Lang Tag:", 16, y + 3, 140, 20)?;
            let edit_winrt_lang = make_edit(hwnd, hinstance, font, &cfg.winrt_language, 165, y, 130, 22, ID_EDIT_WINRT_LANG, false)?;
            make_button(hwnd, hinstance, font, "Download ONNX", 305, y - 1, 135, 24, ID_BTN_DOWNLOAD_MODELS)?;

            y += 28;
            let installed_langs = crate::ocr::winrt::WinRtOcrBackend::available_languages();
            let lang_hint = if installed_langs.is_empty() {
                "WinRT packs: none detected (install Windows OCR language pack)".to_string()
            } else {
                let tags: Vec<&str> = installed_langs
                    .iter()
                    .take(5)
                    .map(|(t, _)| t.as_str())
                    .collect();
                format!("Installed WinRT: {}", tags.join(", "))
            };
            let lbl_download_status = make_label(hwnd, hinstance, font, &lang_hint, 165, y, 275, 32)?;

            y += 38;
            make_label(hwnd, hinstance, font, "Poll Interval (ms):", 16, y + 3, 140, 20)?;
            let edit_poll_ms = make_edit(hwnd, hinstance, font, &cfg.poll_interval_ms.to_string(), 165, y, 80, 22, ID_EDIT_POLL_MS, false)?;

            make_label(hwnd, hinstance, font, "Opacity (0.3-0.98):", 258, y + 3, 110, 20)?;
            let edit_opacity = make_edit(hwnd, hinstance, font, &format!("{:.2}", cfg.overlay.bg_opacity), 372, y, 68, 22, ID_EDIT_OPACITY, false)?;

            y += 30;
            make_label(hwnd, hinstance, font, "HUD Font Size:", 16, y + 3, 140, 20)?;
            let edit_font_size = make_edit(hwnd, hinstance, font, &format!("{:.0}", cfg.overlay.font_size), 165, y, 80, 22, ID_EDIT_FONT_SIZE, false)?;

            y += 30;
            make_label(hwnd, hinstance, font, "Cache Max Entries:", 16, y + 3, 140, 20)?;
            let edit_cache_entries = make_edit(hwnd, hinstance, font, &cfg.cache_max_entries.to_string(), 165, y, 80, 22, ID_EDIT_CACHE_ENTRIES, false)?;

            make_label(hwnd, hinstance, font, "Cache Cap (MB):", 258, y + 3, 110, 20)?;
            let edit_cache_mb = make_edit(hwnd, hinstance, font, &cfg.cache_max_mb.to_string(), 372, y, 68, 22, ID_EDIT_CACHE_MB, false)?;

            y += 38;
            make_button(hwnd, hinstance, font, "Clear Cache", 16, y, 110, 28, ID_BTN_CLEAR_CACHE)?;
            make_button(hwnd, hinstance, font, "Save", 252, y, 90, 28, ID_BTN_SAVE)?;
            make_button(hwnd, hinstance, font, "Cancel", 350, y, 90, 28, ID_BTN_CANCEL)?;

            let state = Box::new(SettingsDialogState {
                controller_hwnd,
                shared_config,
                combo_translator,
                edit_api_key,
                edit_model,
                edit_endpoint,
                chk_fallback,
                edit_local_endpoint,
                combo_ocr,
                edit_winrt_lang,
                edit_poll_ms,
                edit_opacity,
                edit_font_size,
                edit_cache_entries,
                edit_cache_mb,
                lbl_download_status,
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);

            Ok(Self { hwnd })
        }
    }

    pub fn is_open(&self) -> bool {
        unsafe { IsWindow(self.hwnd).as_bool() }
    }

    pub fn set_download_status(&self, status: &str) {
        if !self.is_open() {
            return;
        }
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SettingsDialogState;
            if !ptr.is_null() {
                let h = HSTRING::from(status);
                let _ = SetWindowTextW((*ptr).lbl_download_status, &h);
            }
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for SettingsDialog {
    fn drop(&mut self) {
        if self.is_open() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe fn make_label(
    parent: HWND,
    hinstance: HINSTANCE,
    font: HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> windows::core::Result<HWND> {
    let label = CreateWindowExW(
        Default::default(),
        w!("STATIC"),
        &HSTRING::from(text),
        WS_CHILD | WS_VISIBLE,
        x,
        y,
        w,
        h,
        parent,
        None,
        hinstance,
        None,
    )?;
    SendMessageW(label, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    Ok(label)
}

unsafe fn make_edit(
    parent: HWND,
    hinstance: HINSTANCE,
    font: HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
    password: bool,
) -> windows::core::Result<HWND> {
    let mut style = WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
    if password {
        style |= WINDOW_STYLE(ES_PASSWORD as u32);
    }
    let edit = CreateWindowExW(
        Default::default(),
        w!("EDIT"),
        &HSTRING::from(text),
        style,
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as usize as *mut std::ffi::c_void),
        hinstance,
        None,
    )?;
    SendMessageW(edit, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    Ok(edit)
}

unsafe fn make_combo(
    parent: HWND,
    hinstance: HINSTANCE,
    font: HGDIOBJ,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
) -> windows::core::Result<HWND> {
    let combo = CreateWindowExW(
        Default::default(),
        w!("COMBOBOX"),
        None,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as usize as *mut std::ffi::c_void),
        hinstance,
        None,
    )?;
    SendMessageW(combo, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    Ok(combo)
}

unsafe fn make_button(
    parent: HWND,
    hinstance: HINSTANCE,
    font: HGDIOBJ,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: u16,
) -> windows::core::Result<HWND> {
    let btn = CreateWindowExW(
        Default::default(),
        w!("BUTTON"),
        &HSTRING::from(text),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as usize as *mut std::ffi::c_void),
        hinstance,
        None,
    )?;
    SendMessageW(btn, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    Ok(btn)
}

unsafe fn read_control_text(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = GetWindowTextW(hwnd, &mut buf);
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsDialogState;
    match msg {
        WM_COMMAND if !ptr.is_null() => {
            let cmd_id = (wparam.0 & 0xFFFF) as u16;
            match cmd_id {
                ID_BTN_DOWNLOAD_MODELS => {
                    let controller_hwnd = {
                        let state = &*ptr;
                        let _ = SetWindowTextW(
                            state.lbl_download_status,
                            w!("Starting ONNX download..."),
                        );
                        state.controller_hwnd
                    };
                    let _ = PostMessageW(
                        controller_hwnd,
                        WM_APP_DOWNLOAD_MODELS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                ID_BTN_CLEAR_CACHE => {
                    let controller_hwnd = {
                        let state = &*ptr;
                        let _ = SetWindowTextW(state.lbl_download_status, w!("Clearing cache..."));
                        state.controller_hwnd
                    };
                    let _ = PostMessageW(controller_hwnd, WM_APP_CLEAR_CACHE, WPARAM(0), LPARAM(0));
                }
                ID_BTN_SAVE => {
                    let controller_hwnd = {
                        let state = &*ptr;
                        if let Ok(mut cfg) = state.shared_config.lock() {
                            let tr_sel = SendMessageW(
                                state.combo_translator,
                                CB_GETCURSEL,
                                WPARAM(0),
                                LPARAM(0),
                            )
                            .0;
                            cfg.translator_engine = match tr_sel {
                                1 => TranslatorEngineKind::Gemini,
                                2 => TranslatorEngineKind::OpenAiCompatible,
                                3 => TranslatorEngineKind::DeepL,
                                4 => TranslatorEngineKind::Offline,
                                _ => TranslatorEngineKind::GoogleFree,
                            };

                            let key_text = read_control_text(state.edit_api_key);
                            if key_text != "********" {
                                let _ = cfg.set_api_key(&key_text);
                            }

                            cfg.api_model = read_control_text(state.edit_model);
                            cfg.api_endpoint = read_control_text(state.edit_endpoint);
                            cfg.offline_fallback_enabled =
                                SendMessageW(state.chk_fallback, BM_GETCHECK, WPARAM(0), LPARAM(0))
                                    .0
                                    == 1;
                            cfg.local_llm_endpoint = read_control_text(state.edit_local_endpoint);

                            let ocr_sel =
                                SendMessageW(state.combo_ocr, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                            cfg.ocr_engine = if ocr_sel == 1 {
                                OcrEngineKind::WinRt
                            } else {
                                OcrEngineKind::AutoOnnx
                            };

                            let lang = read_control_text(state.edit_winrt_lang);
                            if !lang.trim().is_empty() {
                                cfg.winrt_language = lang.trim().to_string();
                            }
                            if let Ok(ms) =
                                read_control_text(state.edit_poll_ms).trim().parse::<u64>()
                            {
                                cfg.poll_interval_ms = ms;
                            }
                            if let Ok(op) =
                                read_control_text(state.edit_opacity).trim().parse::<f32>()
                            {
                                cfg.overlay.bg_opacity = op;
                            }
                            if let Ok(fs) =
                                read_control_text(state.edit_font_size).trim().parse::<f32>()
                            {
                                cfg.overlay.font_size = fs;
                            }
                            if let Ok(entries) = read_control_text(state.edit_cache_entries)
                                .trim()
                                .parse::<usize>()
                            {
                                cfg.cache_max_entries = entries;
                            }
                            if let Ok(mb) =
                                read_control_text(state.edit_cache_mb).trim().parse::<u32>()
                            {
                                cfg.cache_max_mb = mb;
                            }
                            let clean = cfg.clone().sanitized();
                            *cfg = clean;
                            let _ = cfg.save_to(&AppConfig::default_config_path());
                        }
                        state.controller_hwnd
                    };
                    let _ = PostMessageW(controller_hwnd, WM_APP_SETTINGS_SAVED, WPARAM(0), LPARAM(0));
                    let _ = DestroyWindow(hwnd);
                }
                ID_BTN_CANCEL => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DESTROY => {
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
