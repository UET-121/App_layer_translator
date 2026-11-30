use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tracing::{info, warn};

#[cfg(windows)]
use crate::capture::diff::ChangeDecision;
use crate::capture::diff::ChangeGate;
#[cfg(windows)]
use crate::capture::{
    contrast_text_color, rect_cache_key, sample_border_bg_color, BgraFrame, CachedSnapshot,
    FrameFingerprint,
};
use crate::capture::{ScreenRect, SnapshotCache};
use crate::config::{AppConfig, OcrEngineKind, TranslatorEngineKind};
#[cfg(windows)]
use crate::ocr::layout::group_lines_into_blocks;
use crate::ocr::layout::TextDeduper;
use crate::ocr::onnx_ppocr::{default_ppocr_specs, download_model_with_sha256, OnnxPpOcrBackend};
use crate::ocr::OcrBackend;
#[cfg(windows)]
use crate::overlay::{expand_boxes_for_english, InPlaceBox};
use crate::translate::google_free::GoogleFreeTranslator;
use crate::translate::llm_api::{LlmApiTranslator, LlmProvider};
use crate::translate::offline::OfflineTranslator;
use crate::translate::{HybridRouter, Translator};
use crate::ui::{AppCommand, UiEvent};

#[cfg(windows)]
const MAX_RENDER_BLOCKS: usize = 120;

fn abort_job(slot: &mut Option<JoinHandle<()>>) {
    if let Some(handle) = slot.take() {
        handle.abort();
    }
}

struct DownloadGuard(Arc<AtomicBool>);

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub trait UiWakeup: Send + Sync {
    fn wake(&self);
}

pub struct NoopWakeup;
impl UiWakeup for NoopWakeup {
    fn wake(&self) {}
}

pub async fn run_worker(
    mut initial_cfg: AppConfig,
    mut cmd_rx: UnboundedReceiver<AppCommand>,
    ui_tx: UnboundedSender<UiEvent>,
    wakeup: Arc<dyn UiWakeup>,
) {
    let mut active_region: Option<ScreenRect> = initial_cfg.overlay.region;
    let mut locked_target_hwnd: Option<isize> = None;
    let mut realtime_running = false;

    let mut gate = ChangeGate::new(
        initial_cfg.diff_threshold,
        Duration::from_millis(initial_cfg.debounce_ms),
    );
    let deduper = Arc::new(Mutex::new(TextDeduper::new(0.92)));
    let snapshot_cache = Arc::new(Mutex::new(SnapshotCache::with_limits(
        initial_cfg.snapshot_cache_max_entries,
        (initial_cfg.snapshot_cache_max_mb as usize) * 1024 * 1024,
    )));

    let mut offline = build_offline_translator(&initial_cfg);
    let mut router = Arc::new(build_router(&initial_cfg, offline.clone(), &ui_tx, &wakeup));
    let mut ocr_backend = build_ocr_backend(&initial_cfg, &ui_tx, &wakeup);

    let mut active_region_job: Option<JoinHandle<()>> = None;
    let mut active_scan_job: Option<JoinHandle<()>> = None;
    let download_in_progress = Arc::new(AtomicBool::new(false));

    #[cfg(windows)]
    let mut capturer = crate::capture::bitblt::BitBltCapturer::new();

    let mut poll_interval = tokio::time::interval(Duration::from_millis(initial_cfg.poll_interval_ms));
    poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut idle_check_interval = tokio::time::interval(Duration::from_secs(30));
    idle_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else { break; };
                match cmd {
                    AppCommand::Shutdown => {
                        abort_job(&mut active_region_job);
                        abort_job(&mut active_scan_job);
                        break;
                    }
                    AppCommand::SetRegion(rect) => {
                        abort_job(&mut active_region_job);
                        active_region = Some(rect);
                        gate.reset();
                        if let Ok(mut d) = deduper.lock() {
                            d.reset();
                        }
                    }
                    AppCommand::SetTargetWindow(hwnd_opt) => {
                        abort_job(&mut active_region_job);
                        locked_target_hwnd = hwnd_opt;
                        gate.reset();
                        if let Ok(mut d) = deduper.lock() {
                            d.reset();
                        }
                    }
                    AppCommand::SetRealtimeRunning(run) => {
                        if !run {
                            abort_job(&mut active_region_job);
                        }
                        realtime_running = run;
                        if run {
                            gate.reset();
                            if let Ok(mut d) = deduper.lock() {
                                d.reset();
                            }
                        }
                        emit(&ui_tx, &wakeup, UiEvent::StatusText(if run { "Running".into() } else { "Paused".into() }));
                    }
                    AppCommand::ReloadConfig(new_cfg) => {
                        abort_job(&mut active_region_job);
                        let need_new_poll = new_cfg.poll_interval_ms != initial_cfg.poll_interval_ms;
                        gate.update_settings(new_cfg.diff_threshold, Duration::from_millis(new_cfg.debounce_ms));
                        offline = build_offline_translator(&new_cfg);
                        router = Arc::new(build_router(&new_cfg, offline.clone(), &ui_tx, &wakeup));
                        ocr_backend = build_ocr_backend(&new_cfg, &ui_tx, &wakeup);
                        if let Ok(mut sc) = snapshot_cache.lock() {
                            sc.update_limits(
                                new_cfg.snapshot_cache_max_entries,
                                (new_cfg.snapshot_cache_max_mb as usize) * 1024 * 1024,
                            );
                        }
                        if need_new_poll {
                            poll_interval = tokio::time::interval(Duration::from_millis(new_cfg.poll_interval_ms));
                            poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        }
                        initial_cfg = new_cfg;
                    }
                    AppCommand::ClearCache => {
                        abort_job(&mut active_region_job);
                        abort_job(&mut active_scan_job);
                        router.clear_cache();
                        if let Ok(mut sc) = snapshot_cache.lock() {
                            sc.clear();
                        }
                        gate.reset();
                        if let Ok(mut d) = deduper.lock() {
                            d.reset();
                        }
                        emit(&ui_tx, &wakeup, UiEvent::StatusText("Cache cleared".into()));
                        emit(
                            &ui_tx,
                            &wakeup,
                            UiEvent::ModelDownloadStatus("Cache cleared (RAM + disk)".into()),
                        );
                    }
                    AppCommand::DownloadOnnxModels => {
                        if download_in_progress
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_err()
                        {
                            emit(
                                &ui_tx,
                                &wakeup,
                                UiEvent::ModelDownloadStatus(
                                    "Download already in progress...".into(),
                                ),
                            );
                            continue;
                        }
                        let flag = download_in_progress.clone();
                        let tx = ui_tx.clone();
                        let wk = wakeup.clone();
                        tokio::spawn(async move {
                            let _guard = DownloadGuard(flag);
                            download_models_task(tx, wk).await;
                        });
                    }
                    AppCommand::ScanWindow(explicit_hwnd) => {
                        let Some(ocr) = ocr_backend.clone() else {
                            emit(&ui_tx, &wakeup, UiEvent::ErrorNotice("No OCR backend initialized".into()));
                            continue;
                        };
                        abort_job(&mut active_scan_job);
                        let target = explicit_hwnd.or(locked_target_hwnd);
                        let router_c = router.clone();
                        let sc_c = snapshot_cache.clone();
                        let tx_c = ui_tx.clone();
                        let wk_c = wakeup.clone();
                        active_scan_job = Some(tokio::spawn(async move {
                            handle_scan_window(target, ocr, router_c, sc_c, tx_c, wk_c).await;
                        }));
                    }
                }
            }
            _ = poll_interval.tick() => {
                if !realtime_running {
                    continue;
                }
                let Some(_region) = active_region else {
                    continue;
                };
                let Some(_ocr) = ocr_backend.clone() else {
                    continue;
                };

                #[cfg(windows)]
                {
                    use std::ffi::c_void;
                    use windows::Win32::Foundation::HWND;
                    use crate::capture::ScreenCapturer;
                    use crate::overlay::inplace_overlay::last_external_hwnd;

                    let preferred_hwnd = locked_target_hwnd.unwrap_or_else(last_external_hwnd);
                    let (used_hwnd, used_rect, offset_in_win, frame) = if preferred_hwnd != 0 {
                        match capturer.capture_window_subrect(HWND(preferred_hwnd as *mut c_void), _region) {
                            Ok((clipped, offset, f)) => (preferred_hwnd, clipped, offset, f),
                            Err(_) if locked_target_hwnd.is_some() => continue,
                            Err(_) => match capturer.capture_rect(_region) {
                                Ok(f) => (0, _region, (0, 0), f),
                                Err(e) => {
                                    warn!("Capture error: {e}");
                                    continue;
                                }
                            },
                        }
                    } else {
                        match capturer.capture_rect(_region) {
                            Ok(f) => (0, _region, (0, 0), f),
                            Err(e) => {
                                warn!("Capture error: {e}");
                                continue;
                            }
                        }
                    };

                    match gate.evaluate(&frame, Instant::now()) {
                        ChangeDecision::InitialFrame | ChangeDecision::ReadyToOcr => {
                            abort_job(&mut active_region_job);
                            let deduper_c = deduper.clone();
                            let router_c = router.clone();
                            let sc_c = snapshot_cache.clone();
                            let tx_c = ui_tx.clone();
                            let wk_c = wakeup.clone();
                            active_region_job = Some(tokio::spawn(async move {
                                process_region_frame(
                                    used_hwnd,
                                    used_rect,
                                    offset_in_win,
                                    frame,
                                    _ocr,
                                    deduper_c,
                                    router_c,
                                    sc_c,
                                    tx_c,
                                    wk_c,
                                )
                                .await;
                            }));
                        }
                        ChangeDecision::Unchanged | ChangeDecision::Settling => {}
                    }
                }
            }
            _ = idle_check_interval.tick() => {
                if offline.unload_if_idle(Instant::now()) {
                    info!("Unloaded idle offline glossary from RAM");
                }
            }
        }
    }
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
async fn process_region_frame(
    target_hwnd: isize,
    region_rect: ScreenRect,
    offset_in_window: (i32, i32),
    frame: BgraFrame,
    ocr: Arc<dyn OcrBackend>,
    deduper: Arc<Mutex<TextDeduper>>,
    router: Arc<HybridRouter>,
    snapshot_cache: Arc<Mutex<SnapshotCache>>,
    ui_tx: UnboundedSender<UiEvent>,
    wakeup: Arc<dyn UiWakeup>,
) {
    let fp = FrameFingerprint::from_frame(&frame);
    let r_key = rect_cache_key(Some(region_rect));

    let cached_hit = snapshot_cache
        .lock()
        .ok()
        .and_then(|mut sc| sc.lookup(target_hwnd, r_key, &fp));

    if let Some(cached) = cached_hit {
        let joined: String = cached
            .boxes
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if let Ok(mut d) = deduper.lock() {
            let _ = d.should_translate(&joined);
        }
        emit(
            &ui_tx,
            &wakeup,
            UiEvent::RegionTranslation {
                text: joined,
                snapshot: cached,
                badge: "Snapshot Cache".to_string(),
            },
        );
        return;
    }

    let ocr_name = ocr.name();
    let frame_arc = Arc::new(frame);
    let frame_for_ocr = (*frame_arc).clone();
    let lines = match tokio::task::spawn_blocking(move || ocr.recognize(&frame_for_ocr)).await {
        Ok(Ok(l)) => l,
        Ok(Err(e)) => {
            warn!("OCR error: {e}");
            return;
        }
        Err(e) => {
            warn!("OCR task panicked: {e}");
            return;
        }
    };

    let mut blocks = group_lines_into_blocks(&lines);
    if blocks.is_empty() {
        return;
    }
    if blocks.len() > MAX_RENDER_BLOCKS {
        blocks.truncate(MAX_RENDER_BLOCKS);
    }

    let joined: String = blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let should_translate = deduper
        .lock()
        .map(|mut d| d.should_translate(&joined))
        .unwrap_or(true);
    if !should_translate {
        return;
    }

    let inputs: Vec<String> = blocks.iter().map(|b| b.text.clone()).collect();
    match router.translate_blocks(&inputs).await {
        Ok(out) => {
            let mut boxes: Vec<InPlaceBox> = blocks
                .iter()
                .zip(out.translations.iter())
                .map(|(blk, tr)| {
                    let bg_rgb = sample_border_bg_color(&frame_arc, blk.bbox);
                    let fg_rgb = contrast_text_color(bg_rgb.0, bg_rgb.1, bg_rgb.2);
                    InPlaceBox {
                        rect: blk.bbox,
                        text: tr.clone(),
                        bg_rgb,
                        fg_rgb,
                        font_size_px: blk.font_size_px,
                    }
                })
                .collect();
            expand_boxes_for_english(&mut boxes, frame_arc.width, frame_arc.height);

            let text = out.translations.join("\n");
            let badge = if out.used_fallback {
                format!("{ocr_name} · {} [Fallback]", out.used_engine)
            } else {
                format!("{ocr_name} · {}", out.used_engine)
            };

            let snap = CachedSnapshot {
                target_hwnd,
                window_rect: region_rect,
                offset_in_window,
                boxes,
                snapshot: frame_arc,
                badge: badge.clone(),
            };
            if !out.used_fallback {
                if let Ok(mut sc) = snapshot_cache.lock() {
                    sc.insert(target_hwnd, r_key, fp, snap.clone());
                }
            }

            emit(
                &ui_tx,
                &wakeup,
                UiEvent::RegionTranslation {
                    text,
                    snapshot: snap,
                    badge,
                },
            );
        }
        Err(e) => {
            emit(
                &ui_tx,
                &wakeup,
                UiEvent::ErrorNotice(format!("Translation error: {e}")),
            );
        }
    }
}

async fn handle_scan_window(
    explicit_hwnd: Option<isize>,
    ocr: Arc<dyn OcrBackend>,
    router: Arc<HybridRouter>,
    snapshot_cache: Arc<Mutex<SnapshotCache>>,
    ui_tx: UnboundedSender<UiEvent>,
    wakeup: Arc<dyn UiWakeup>,
) {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use windows::Win32::Foundation::HWND;
        use crate::capture::bitblt::{
            find_window_at_point_or_foreground, own_process_id, BitBltCapturer,
        };
        use crate::overlay::inplace_overlay::last_external_hwnd;

        emit(&ui_tx, &wakeup, UiEvent::StatusText("Scanning...".into()));

        let target_hwnd = match explicit_hwnd {
            Some(raw) if raw != 0 => HWND(raw as *mut c_void),
            _ => match find_window_at_point_or_foreground(own_process_id(), last_external_hwnd()) {
                Some(h) => h,
                None => {
                    emit(
                        &ui_tx,
                        &wakeup,
                        UiEvent::ErrorNotice(
                            "No target app window found. Click the target app or pick it from [App ▾]."
                                .into(),
                        ),
                    );
                    return;
                }
            },
        };
        let target_raw = target_hwnd.0 as isize;

        let captured = tokio::task::spawn_blocking(move || {
            let mut cap = BitBltCapturer::new();
            cap.capture_window_strict(HWND(target_raw as *mut c_void))
        })
        .await;

        let (window_rect, frame) = match captured {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                emit(&ui_tx, &wakeup, UiEvent::ErrorNotice(format!("Window capture failed: {e}")));
                return;
            }
            Err(e) => {
                emit(&ui_tx, &wakeup, UiEvent::ErrorNotice(format!("Capture task failed: {e}")));
                return;
            }
        };

        let fp = FrameFingerprint::from_frame(&frame);
        let cached_hit = snapshot_cache
            .lock()
            .ok()
            .and_then(|mut sc| sc.lookup(target_raw, 0, &fp));
        if let Some(mut cached) = cached_hit {
            cached.window_rect = window_rect;
            emit(
                &ui_tx,
                &wakeup,
                UiEvent::InPlaceTranslation {
                    snapshot: cached,
                    badge: "Snapshot Cache".to_string(),
                },
            );
            return;
        }

        let ocr_name = ocr.name();
        let frame_arc = Arc::new(frame);
        let frame_for_ocr = (*frame_arc).clone();
        let lines = match tokio::task::spawn_blocking(move || ocr.recognize(&frame_for_ocr)).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                emit(&ui_tx, &wakeup, UiEvent::ErrorNotice(format!("OCR failed: {e}")));
                return;
            }
            Err(e) => {
                emit(&ui_tx, &wakeup, UiEvent::ErrorNotice(format!("OCR task panicked: {e}")));
                return;
            }
        };

        let mut blocks = group_lines_into_blocks(&lines);
        if blocks.is_empty() {
            emit(&ui_tx, &wakeup, UiEvent::StatusText("No text found".into()));
            return;
        }
        if blocks.len() > MAX_RENDER_BLOCKS {
            blocks.truncate(MAX_RENDER_BLOCKS);
        }

        let inputs: Vec<String> = blocks.iter().map(|b| b.text.clone()).collect();
        match router.translate_blocks(&inputs).await {
            Ok(out) => {
                let mut boxes: Vec<InPlaceBox> = blocks
                    .iter()
                    .zip(out.translations.into_iter())
                    .map(|(blk, tr)| {
                        let bg_rgb = sample_border_bg_color(&frame_arc, blk.bbox);
                        let fg_rgb = contrast_text_color(bg_rgb.0, bg_rgb.1, bg_rgb.2);
                        InPlaceBox {
                            rect: blk.bbox,
                            text: tr,
                            bg_rgb,
                            fg_rgb,
                            font_size_px: blk.font_size_px,
                        }
                    })
                    .collect();
                expand_boxes_for_english(&mut boxes, frame_arc.width, frame_arc.height);

                let badge = if out.used_fallback {
                    format!("{ocr_name} · {} [Fallback]", out.used_engine)
                } else {
                    format!("{ocr_name} · {}", out.used_engine)
                };
                let snap = CachedSnapshot {
                    target_hwnd: target_raw,
                    window_rect,
                    offset_in_window: (0, 0),
                    boxes,
                    snapshot: frame_arc,
                    badge: badge.clone(),
                };
                if !out.used_fallback {
                    if let Ok(mut sc) = snapshot_cache.lock() {
                        sc.insert(target_raw, 0, fp, snap.clone());
                    }
                }

                emit(
                    &ui_tx,
                    &wakeup,
                    UiEvent::InPlaceTranslation {
                        snapshot: snap,
                        badge,
                    },
                );
            }
            Err(e) => {
                emit(&ui_tx, &wakeup, UiEvent::ErrorNotice(format!("Batch translate failed: {e}")));
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (explicit_hwnd, ocr, router, snapshot_cache);
        emit(
            &ui_tx,
            &wakeup,
            UiEvent::ErrorNotice("Window scan requires Windows host".into()),
        );
    }
}

async fn download_models_task(ui_tx: UnboundedSender<UiEvent>, wakeup: Arc<dyn UiWakeup>) {
    let dir = AppConfig::models_dir();
    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent("app-layer-translator/0.1")
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            emit(
                &ui_tx,
                &wakeup,
                UiEvent::ModelDownloadStatus(format!("HTTP client error: {e}")),
            );
            return;
        }
    };

    let specs = default_ppocr_specs();
    for (idx, spec) in specs.iter().enumerate() {
        emit(
            &ui_tx,
            &wakeup,
            UiEvent::ModelDownloadStatus(format!(
                "Downloading {}/{}: {}...",
                idx + 1,
                specs.len(),
                spec.name
            )),
        );
        if let Err(e) = download_model_with_sha256(&client, spec, &dir).await {
            let detail = match &e {
                crate::ocr::OcrError::Http(he) => {
                    if let Some(status) = he.status() {
                        format!("HTTP {status}")
                    } else if he.is_timeout() {
                        "Timed out".to_string()
                    } else if he.is_connect() {
                        "TLS/connect error".to_string()
                    } else {
                        he.to_string()
                    }
                }
                other => other.to_string(),
            };
            emit(
                &ui_tx,
                &wakeup,
                UiEvent::ModelDownloadStatus(format!("Failed {}: {detail}", spec.filename)),
            );
            return;
        }
    }

    let done_msg = if cfg!(feature = "onnx-ocr") {
        "ONNX models ready!".to_string()
    } else {
        "Models saved (this build uses WinRT OCR; build with onnx-ocr to run ONNX)".to_string()
    };
    emit(&ui_tx, &wakeup, UiEvent::ModelDownloadStatus(done_msg));
}

fn build_offline_translator(cfg: &AppConfig) -> Arc<OfflineTranslator> {
    Arc::new(OfflineTranslator::new(
        cfg.local_llm_endpoint.clone(),
        cfg.local_llm_model.clone(),
        AppConfig::models_dir(),
        Duration::from_secs(cfg.offline_idle_unload_secs),
    ))
}

fn build_default_translator(
    offline: &Arc<OfflineTranslator>,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
    prefix_notice: Option<String>,
) -> Arc<dyn Translator> {
    if let Some(msg) = prefix_notice {
        emit(ui_tx, wakeup, UiEvent::ErrorNotice(msg));
    }
    match GoogleFreeTranslator::new() {
        Ok(t) => Arc::new(t),
        Err(e) => {
            warn!("GoogleFree HTTP client init failed ({e}); falling back to Offline translator");
            emit(
                ui_tx,
                wakeup,
                UiEvent::StatusText("HTTP init failed (offline)".into()),
            );
            offline.clone()
        }
    }
}

fn build_router(
    cfg: &AppConfig,
    offline: Arc<OfflineTranslator>,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) -> HybridRouter {
    let api_key = cfg.get_api_key().ok().flatten().unwrap_or_default();

    let primary: Arc<dyn Translator> = match cfg.translator_engine {
        TranslatorEngineKind::GoogleFree => build_default_translator(&offline, ui_tx, wakeup, None),
        TranslatorEngineKind::Gemini => {
            match LlmApiTranslator::new(
                LlmProvider::Gemini,
                cfg.api_endpoint.clone(),
                cfg.api_model.clone(),
                api_key,
            ) {
                Ok(t) => Arc::new(t),
                Err(e) => build_default_translator(
                    &offline,
                    ui_tx,
                    wakeup,
                    Some(format!("Gemini config issue ({e}), using GoogleFree")),
                ),
            }
        }
        TranslatorEngineKind::OpenAiCompatible => {
            match LlmApiTranslator::new(
                LlmProvider::OpenAiCompatible,
                cfg.api_endpoint.clone(),
                cfg.api_model.clone(),
                api_key,
            ) {
                Ok(t) => Arc::new(t),
                Err(e) => build_default_translator(
                    &offline,
                    ui_tx,
                    wakeup,
                    Some(format!("OpenAI config issue ({e}), using GoogleFree")),
                ),
            }
        }
        TranslatorEngineKind::DeepL => {
            match LlmApiTranslator::new(
                LlmProvider::DeepL,
                cfg.api_endpoint.clone(),
                cfg.api_model.clone(),
                api_key,
            ) {
                Ok(t) => Arc::new(t),
                Err(e) => build_default_translator(
                    &offline,
                    ui_tx,
                    wakeup,
                    Some(format!("DeepL config issue ({e}), using GoogleFree")),
                ),
            }
        }
        TranslatorEngineKind::Offline => offline.clone(),
    };

    let cache_path = if cfg.persist_translation_cache {
        Some(AppConfig::translation_cache_path())
    } else {
        None
    };

    HybridRouter::with_disk_cache(
        primary,
        Some(offline),
        cfg.offline_fallback_enabled,
        cfg.cache_max_entries,
        (cfg.cache_max_mb as usize) * 1024 * 1024,
        cache_path,
    )
}

fn try_load_onnx_safely(models_dir: &Path) -> Result<OnnxPpOcrBackend, crate::ocr::OcrError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        OnnxPpOcrBackend::load(models_dir)
    })) {
        Ok(res) => res,
        Err(_) => Err(crate::ocr::OcrError::Inference(
            "ONNX runtime panicked while loading model".to_string(),
        )),
    }
}

#[cfg(windows)]
fn try_init_winrt(lang: &str) -> Result<crate::ocr::winrt::WinRtOcrBackend, crate::ocr::OcrError> {
    let run_once = |tag: &str| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::ocr::winrt::WinRtOcrBackend::new(tag)
        })) {
            Ok(res) => res,
            Err(_) => Err(crate::ocr::OcrError::Win32(
                "WinRT OCR initialization panicked".to_string(),
            )),
        }
    };

    match run_once(lang) {
        Ok(backend) => Ok(backend),
        Err(first_err) => {
            let trimmed = lang.trim();
            if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("auto") {
                warn!("WinRT OCR for '{trimmed}' failed ({first_err}); retrying 'auto'");
                run_once("auto")
            } else {
                Err(first_err)
            }
        }
    }
}

fn build_ocr_backend(
    cfg: &AppConfig,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) -> Option<Arc<dyn OcrBackend>> {
    match cfg.ocr_engine {
        OcrEngineKind::AutoOnnx => match try_load_onnx_safely(&AppConfig::models_dir()) {
            Ok(b) => Some(Arc::new(b)),
            Err(err) => {
                #[cfg(windows)]
                {
                    match try_init_winrt(&cfg.winrt_language) {
                        Ok(winrt) => {
                            let label = if cfg!(feature = "onnx-ocr") {
                                "WinRT fallback"
                            } else {
                                "WinRT Ready"
                            };
                            emit(ui_tx, wakeup, UiEvent::StatusText(label.to_string()));
                            info!("ONNX OCR unavailable ({err}); falling back to WinRT OCR");
                            return Some(Arc::new(winrt));
                        }
                        Err(winrt_err) => {
                            emit(
                                ui_tx,
                                wakeup,
                                UiEvent::ErrorNotice(format!(
                                    "OCR unavailable (WinRT: {winrt_err})"
                                )),
                            );
                            return None;
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    emit(ui_tx, wakeup, UiEvent::ErrorNotice(err.to_string()));
                    None
                }
            }
        },
        OcrEngineKind::WinRt => {
            #[cfg(windows)]
            {
                match try_init_winrt(&cfg.winrt_language) {
                    Ok(winrt) => Some(Arc::new(winrt)),
                    Err(e) => {
                        emit(ui_tx, wakeup, UiEvent::ErrorNotice(e.to_string()));
                        None
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (ui_tx, wakeup);
                None
            }
        }
    }
}

fn emit(ui_tx: &UnboundedSender<UiEvent>, wakeup: &Arc<dyn UiWakeup>, event: UiEvent) {
    let _ = ui_tx.send(event);
    wakeup.wake();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_onnx_does_not_panic_and_emits_clean_status() {
        let res = try_load_onnx_safely(Path::new("/nonexistent_alt_models_dir_12345"));
        assert!(res.is_err());

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let wakeup: Arc<dyn UiWakeup> = Arc::new(NoopWakeup);
        let cfg = AppConfig::default();
        let _backend = build_ocr_backend(&cfg, &tx, &wakeup);
        let ev = rx.try_recv().expect("should emit status or error notice");
        match ev {
            UiEvent::StatusText(_) | UiEvent::ErrorNotice(_) => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
