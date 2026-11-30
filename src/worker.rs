use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{info, warn};

#[cfg(windows)]
use crate::capture::diff::ChangeDecision;
use crate::capture::diff::ChangeGate;
#[cfg(windows)]
use crate::capture::{contrast_text_color, sample_border_bg_color};
use crate::capture::{BgraFrame, ScreenRect};
use crate::config::{AppConfig, OcrEngineKind, TranslatorEngineKind};
use crate::ocr::layout::{group_lines_into_blocks, TextDeduper};
use crate::ocr::onnx_ppocr::{default_ppocr_specs, download_model_with_sha256, OnnxPpOcrBackend};
use crate::ocr::OcrBackend;
#[cfg(windows)]
use crate::overlay::InPlaceBox;
use crate::translate::google_free::GoogleFreeTranslator;
use crate::translate::llm_api::{LlmApiTranslator, LlmProvider};
use crate::translate::offline::OfflineTranslator;
use crate::translate::{HybridRouter, Translator};
use crate::ui::{AppCommand, UiEvent};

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
    let mut realtime_running = false;

    let mut gate = ChangeGate::new(
        initial_cfg.diff_threshold,
        Duration::from_millis(initial_cfg.debounce_ms),
    );
    let mut deduper = TextDeduper::new(0.92);

    let mut offline = build_offline_translator(&initial_cfg);
    let mut router = build_router(&initial_cfg, offline.clone(), &ui_tx, &wakeup);
    let mut ocr_backend = build_ocr_backend(&initial_cfg, &ui_tx, &wakeup);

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
                    AppCommand::Shutdown => break,
                    AppCommand::SetRegion(rect) => {
                        active_region = Some(rect);
                        gate.reset();
                        deduper.reset();
                    }
                    AppCommand::SetRealtimeRunning(run) => {
                        realtime_running = run;
                        if run {
                            gate.reset();
                            deduper.reset();
                        }
                        emit(&ui_tx, &wakeup, UiEvent::StatusText(if run { "Running".into() } else { "Paused".into() }));
                    }
                    AppCommand::ReloadConfig(new_cfg) => {
                        let need_new_poll = new_cfg.poll_interval_ms != initial_cfg.poll_interval_ms;
                        gate.update_settings(new_cfg.diff_threshold, Duration::from_millis(new_cfg.debounce_ms));
                        offline = build_offline_translator(&new_cfg);
                        router = build_router(&new_cfg, offline.clone(), &ui_tx, &wakeup);
                        ocr_backend = build_ocr_backend(&new_cfg, &ui_tx, &wakeup);
                        if need_new_poll {
                            poll_interval = tokio::time::interval(Duration::from_millis(new_cfg.poll_interval_ms));
                            poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        }
                        initial_cfg = new_cfg;
                    }
                    AppCommand::DownloadOnnxModels => {
                        let tx = ui_tx.clone();
                        let wk = wakeup.clone();
                        tokio::spawn(async move {
                            download_models_task(tx, wk).await;
                        });
                    }
                    AppCommand::ScanActiveWindow => {
                        let Some(ocr) = ocr_backend.clone() else {
                            emit(&ui_tx, &wakeup, UiEvent::ErrorNotice("No OCR backend initialized".into()));
                            continue;
                        };
                        handle_scan_window(ocr, &router, &ui_tx, &wakeup).await;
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
                    use crate::capture::ScreenCapturer;
                    let frame = match capturer.capture_rect(_region) {
                        Ok(f) => f,
                        Err(e) => {
                            warn!("Capture error: {e}");
                            continue;
                        }
                    };
                    match gate.evaluate(&frame, Instant::now()) {
                        ChangeDecision::InitialFrame | ChangeDecision::ReadyToOcr => {
                            process_region_frame(frame, _ocr, &mut deduper, &router, &ui_tx, &wakeup).await;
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

#[cfg_attr(not(windows), allow(dead_code))]
async fn process_region_frame(
    frame: BgraFrame,
    ocr: Arc<dyn OcrBackend>,
    deduper: &mut TextDeduper,
    router: &HybridRouter,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) {
    let ocr_name = ocr.name();
    let lines = match tokio::task::spawn_blocking(move || ocr.recognize(&frame)).await {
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

    let blocks = group_lines_into_blocks(&lines);
    if blocks.is_empty() {
        return;
    }

    let joined: String = blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    if !deduper.should_translate(&joined) {
        return;
    }

    let inputs: Vec<String> = blocks.iter().map(|b| b.text.clone()).collect();
    match router.translate_blocks(&inputs).await {
        Ok(out) => {
            let text = out.translations.join("\n");
            let badge = if out.used_fallback {
                format!("{ocr_name} · {} [Fallback]", out.used_engine)
            } else {
                format!("{ocr_name} · {}", out.used_engine)
            };
            emit(ui_tx, wakeup, UiEvent::RegionTranslation { text, badge });
        }
        Err(e) => {
            emit(
                ui_tx,
                wakeup,
                UiEvent::RegionTranslation {
                    text: format!("[Translation error: {e}]"),
                    badge: format!("{ocr_name} · Error"),
                },
            );
        }
    }
}

async fn handle_scan_window(
    ocr: Arc<dyn OcrBackend>,
    router: &HybridRouter,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) {
    #[cfg(windows)]
    {
        emit(ui_tx, wakeup, UiEvent::StatusText("Scanning...".into()));
        let captured = tokio::task::spawn_blocking(|| {
            crate::capture::bitblt::BitBltCapturer::capture_foreground_window()
        })
        .await;

        let (target_hwnd, window_rect, frame) = match captured {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("Window capture failed: {e}")));
                return;
            }
            Err(e) => {
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("Capture task failed: {e}")));
                return;
            }
        };

        let ocr_name = ocr.name();
        let ocr_clone = ocr.clone();
        let frame_for_ocr = frame.clone();
        let lines = match tokio::task::spawn_blocking(move || ocr_clone.recognize(&frame_for_ocr)).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("OCR failed: {e}")));
                return;
            }
            Err(e) => {
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("OCR task panicked: {e}")));
                return;
            }
        };

        let blocks = group_lines_into_blocks(&lines);
        if blocks.is_empty() {
            emit(ui_tx, wakeup, UiEvent::StatusText("No text found".into()));
            return;
        }

        let inputs: Vec<String> = blocks.iter().map(|b| b.text.clone()).collect();
        match router.translate_blocks(&inputs).await {
            Ok(out) => {
                let boxes: Vec<InPlaceBox> = blocks
                    .iter()
                    .zip(out.translations.into_iter())
                    .map(|(blk, tr)| {
                        let bg_rgb = sample_border_bg_color(&frame, blk.bbox);
                        let fg_rgb = contrast_text_color(bg_rgb.0, bg_rgb.1, bg_rgb.2);
                        InPlaceBox {
                            rect: blk.bbox,
                            text: tr,
                            bg_rgb,
                            fg_rgb,
                        }
                    })
                    .collect();

                let badge = format!("{ocr_name} · {}", out.used_engine);
                emit(
                    ui_tx,
                    wakeup,
                    UiEvent::InPlaceTranslation {
                        target_hwnd,
                        window_rect,
                        boxes,
                        badge,
                    },
                );
            }
            Err(e) => {
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("Batch translate failed: {e}")));
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (ocr, router);
        emit(
            ui_tx,
            wakeup,
            UiEvent::ErrorNotice("Window scan requires Windows host".into()),
        );
    }
}

async fn download_models_task(ui_tx: UnboundedSender<UiEvent>, wakeup: Arc<dyn UiWakeup>) {
    let dir = AppConfig::models_dir();
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(60)).build() {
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
            UiEvent::ModelDownloadStatus(format!("Downloading {}/{}: {}...", idx + 1, specs.len(), spec.name)),
        );
        if let Err(e) = download_model_with_sha256(&client, spec, &dir).await {
            emit(
                &ui_tx,
                &wakeup,
                UiEvent::ModelDownloadStatus(format!("Failed {}: {e}", spec.filename)),
            );
            return;
        }
    }
    emit(
        &ui_tx,
        &wakeup,
        UiEvent::ModelDownloadStatus("ONNX models ready!".to_string()),
    );
}

fn build_offline_translator(cfg: &AppConfig) -> Arc<OfflineTranslator> {
    Arc::new(OfflineTranslator::new(
        cfg.local_llm_endpoint.clone(),
        cfg.local_llm_model.clone(),
        AppConfig::models_dir(),
        Duration::from_secs(cfg.offline_idle_unload_secs),
    ))
}

fn build_router(
    cfg: &AppConfig,
    offline: Arc<OfflineTranslator>,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) -> HybridRouter {
    let api_key = cfg.get_api_key().ok().flatten().unwrap_or_default();

    let primary: Arc<dyn Translator> = match cfg.translator_engine {
        TranslatorEngineKind::GoogleFree => {
            Arc::new(GoogleFreeTranslator::new().expect("reqwest client"))
        }
        TranslatorEngineKind::Gemini => {
            match LlmApiTranslator::new(
                LlmProvider::Gemini,
                cfg.api_endpoint.clone(),
                cfg.api_model.clone(),
                api_key,
            ) {
                Ok(t) => Arc::new(t),
                Err(e) => {
                    emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("Gemini config issue ({e}), using GoogleFree")));
                    Arc::new(GoogleFreeTranslator::new().expect("reqwest client"))
                }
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
                Err(e) => {
                    emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("OpenAI config issue ({e}), using GoogleFree")));
                    Arc::new(GoogleFreeTranslator::new().expect("reqwest client"))
                }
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
                Err(e) => {
                    emit(ui_tx, wakeup, UiEvent::ErrorNotice(format!("DeepL config issue ({e}), using GoogleFree")));
                    Arc::new(GoogleFreeTranslator::new().expect("reqwest client"))
                }
            }
        }
        TranslatorEngineKind::Offline => offline.clone(),
    };

    HybridRouter::new(
        primary,
        Some(offline),
        cfg.offline_fallback_enabled,
        2048,
    )
}

fn build_ocr_backend(
    cfg: &AppConfig,
    ui_tx: &UnboundedSender<UiEvent>,
    wakeup: &Arc<dyn UiWakeup>,
) -> Option<Arc<dyn OcrBackend>> {
    match cfg.ocr_engine {
        OcrEngineKind::AutoOnnx => match OnnxPpOcrBackend::load(&AppConfig::models_dir()) {
            Ok(b) => Some(Arc::new(b)),
            Err(err) => {
                #[cfg(windows)]
                {
                    if let Ok(winrt) = crate::ocr::winrt::WinRtOcrBackend::new(&cfg.winrt_language) {
                        emit(
                            ui_tx,
                            wakeup,
                            UiEvent::StatusText("WinRT fallback".to_string()),
                        );
                        info!("ONNX OCR unavailable ({err}); falling back to WinRT OCR");
                        return Some(Arc::new(winrt));
                    }
                }
                emit(ui_tx, wakeup, UiEvent::ErrorNotice(err.to_string()));
                None
            }
        },
        OcrEngineKind::WinRt => {
            #[cfg(windows)]
            {
                match crate::ocr::winrt::WinRtOcrBackend::new(&cfg.winrt_language) {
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
