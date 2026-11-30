# PLAN — Windows Realtime Overlay Translator (`app-layer-translator`)

## 1. Mục Tiêu

Xây dựng ứng dụng desktop **native siêu nhẹ bằng Rust cho Windows 10/11** có khả năng phủ lớp **Overlay trong suốt, xuyên chuột (click-through)** lên trên các ứng dụng Windows khác để **dịch đa ngôn ngữ (Nhật, Trung, Hàn, Việt, Âu...) sang tiếng Anh theo thời gian thực**, ưu tiên:

- **Tiêu thụ tài nguyên cực thấp**: mục tiêu **< 25 MB RAM khi idle (WinRT)**, **< 1% CPU khi màn hình tĩnh**, khởi động < 100 ms, đóng gói **1 file `.exe` độc lập**.
- **Giao diện GUI siêu gọn, dễ chạy**: System Tray + thanh công cụ nổi nhỏ gọn + phím tắt toàn cục (`RegisterHotKey`).
- **2 chế độ Overlay**:
  1. **Region Realtime Mode (mặc định)**: Chọn vùng màn hình -> phát hiện thay đổi pixel (Block-SAD + Debounce) -> OCR -> dịch -> hiển thị lên khung HUD nổi xuyên chuột.
  2. **In-Place Full-Window Mode (`Ctrl+Alt+T`)**: Chụp toàn bộ cửa sổ đang active -> OCR -> gom khối đoạn văn -> dịch hàng loạt trong 1 request -> phủ bản dịch tiếng Anh đè trực tiếp lên từng vị trí chữ gốc (lấy mẫu màu nền xung quanh & tự co cỡ chữ).
- **Cơ chế dịch Hybrid** đảm bảo ngữ nghĩa đầu cuối:
  1. **Mặc định**: Online miễn phí (Google Translate GTX endpoint tự nhận diện ngôn ngữ) — tốn ~0% CPU/RAM máy.
  2. **Tùy chọn API Key**: Gemini Flash / OpenAI-compatible (kể cả Ollama local) / DeepL — mã hóa key an toàn bằng Windows DPAPI.
  3. **Offline Fallback**: Model cục bộ / local endpoint (lazy-load + tự giải phóng RAM sau 5 phút nhàn rỗi).

---

## 2. Kiến Trúc Tổng Thể

```mermaid
flowchart LR
    subgraph Input["1. Capture & Change Gate"]
        CAP["BitBlt / DWM Bounds\n(Tự ẩn Overlay nhờ\nWDA_EXCLUDEFROMCAPTURE)"]
        DIFF["Block-SAD Grayscale\n(< 0.2 ms CPU)"]
        DEBOUNCE["Debounce 150-200 ms\n(Chờ chữ dừng chạy)"]
        CAP --> DIFF
        DIFF -- "Không đổi" --> SKIP["Bỏ qua (CPU ~ 0%)"]
        DIFF -- "Có thay đổi" --> DEBOUNCE
    end

    subgraph OCR["2. Dual Pluggable OCR"]
        ONNX["ONNX PP-OCR (RapidOCR)\nĐa ngôn ngữ CJK/Việt/Âu,\nkhông cần Win Language Pack"]
        WINRT["Windows Native WinRT OCR\n0 MB model, siêu nhẹ,\ndùng gói ngôn ngữ Windows"]
        MERGE["Gom dòng -> Đoạn văn\n+ Fuzzy Dedupe"]
        DEBOUNCE --> ONNX
        DEBOUNCE --> WINRT
        ONNX --> MERGE
        WINRT --> MERGE
    end

    subgraph MT["3. Hybrid Translator"]
        CACHE["LRU Cache (RAM)\nHit = 0 ms"]
        FREE["1. Free Online\n(Google GTX batch)"]
        API["2. API Key\n(Gemini / OpenAI / DeepL)"]
        OFFLINE["3. Offline Fallback\n(Lazy-load + auto-unload)"]
        MERGE --> CACHE
        CACHE -- "Miss" --> FREE
        CACHE -- "Miss (nếu bật)" --> API
        FREE -. "Mất mạng / lỗi" .-> OFFLINE
        API -. "Mất mạng / lỗi" .-> OFFLINE
    end

    subgraph UI["4. Win32 Native Overlay"]
        HUD["Mode 1: Region HUD\nClick-through realtime"]
        INPLACE["Mode 2: In-Place Window\nĐè từng bounding box\n+ lấy mẫu màu nền"]
        CACHE --> HUD
        FREE --> HUD
        API --> HUD
        OFFLINE --> HUD
        CACHE --> INPLACE
        FREE --> INPLACE
        API --> INPLACE
        OFFLINE --> INPLACE
    end
```

### Kỹ thuật cốt lõi Win32
1. **Chống tự quét Overlay (`WDA_EXCLUDEFROMCAPTURE`)**: Toàn bộ cửa sổ Overlay gọi `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (Windows 10 2004+ / Windows 11) -> chụp màn hình tự bỏ qua lớp Overlay, tránh vòng lặp OCR nhấp nháy.
2. **Xuyên chuột & không cướp focus**: `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` + vẽ qua `ID2D1DCRenderTarget` & `UpdateLayeredWindow(..., ULW_ALPHA)`.
3. **Per-Monitor DPI Awareness v2**: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` trong manifest & startup.
4. **Phím tắt an toàn (`RegisterHotKey`)**: Không dùng `WH_KEYBOARD_LL` để tránh tốn CPU và tránh báo nhầm keylogger.
5. **Gom đoạn & Batching 1 request**: Gom các dòng chữ kề nhau thành khối đoạn văn giữ nguyên ngữ nghĩa đầu cuối; Mode 2 gom toàn bộ khối vào 1 batch request.
6. **Bảo mật & riêng tư**: Mã hóa API Key bằng **Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`)**; không ghi log văn bản chụp ra đĩa; kiểm tra **SHA-256** khi tải model ONNX.

### Dự toán tài nguyên

| Trạng thái | RAM mục tiêu | CPU mục tiêu | Độ trễ End-to-End |
|---|---|---|---|
| Idle / Màn hình không đổi | **~12–25 MB** (WinRT) / **~55–85 MB** (ONNX) | **< 0.5%** | — |
| Mode 1 — Region Realtime | ~20–30 MB (WinRT) / ~65–95 MB (ONNX) | Burst 30–80 ms | **~180–450 ms** |
| Mode 2 — In-Place Full-Window | +10 MB tạm thời | Burst ~150 ms | **~300–600 ms** |
| Offline Fallback (khi kích hoạt) | Tự xả RAM sau 5 phút idle | Burst khi dịch | ~150–400 ms |

---

## 3. Cấu Trúc Dự Án (`src/`)

```text
App_layer_translator/
├── Cargo.toml
├── build.rs
├── PLAN.md
├── README.md
├── assets/
│   └── app.manifest
└── src/
    ├── lib.rs
    ├── main.rs                    # Entry point, DPI init, single-instance mutex, Win32 loop
    ├── config.rs                  # TOML config (%APPDATA%) + DPAPI mã hóa API key
    ├── hotkeys.rs                 # Parser phím tắt + Win32 RegisterHotKey
    ├── worker.rs                  # Pipeline bất đồng bộ (capture loop + tokio translator)
    ├── capture/
    │   ├── mod.rs                 # ScreenRect, BgraFrame, lấy mẫu màu nền & màu chữ tương phản
    │   ├── bitblt.rs              # BitBlt + DWMWA_EXTENDED_FRAME_BOUNDS (Windows)
    │   └── diff.rs                # Downscale grayscale + Block-SAD + Debounce state machine
    ├── ocr/
    │   ├── mod.rs                 # Trait OcrBackend, OcrLine, OcrBlock
    │   ├── layout.rs              # Gom dòng -> đoạn văn (CJK vs Latin) + Fuzzy dedupe
    │   ├── winrt.rs               # Windows.Media.Ocr (0 MB download)
    │   └── onnx_ppocr.rs          # PP-OCR ONNX pre/post-processing + model downloader SHA-256
    ├── translate/
    │   ├── mod.rs                 # Trait Translator + HybridRouter + Batch codec + LRU cache
    │   ├── google_free.rs         # Google Translate GTX free endpoint (sl=auto -> tl=en)
    │   ├── llm_api.rs             # Gemini / OpenAI-compatible (cả Ollama) / DeepL
    │   └── offline.rs             # Offline fallback (lazy-load + auto-unload sau idle)
    ├── overlay/
    │   ├── mod.rs
    │   ├── renderer.rs            # Direct2D/DirectWrite + UpdateLayeredWindow + auto-fit font size
    │   ├── region_hud.rs          # Mode 1: Khung HUD realtime click-through
    │   ├── inplace_overlay.rs     # Mode 2: Phủ từng bounding box + bám cửa sổ SetWinEventHook
    │   └── region_selector.rs     # Cửa sổ chọn vùng kéo-thả đa màn hình
    └── ui/
        ├── mod.rs
        ├── tray.rs                # System Tray icon + menu chuột phải
        ├── toolbar.rs             # Thanh công cụ mini nổi
        └── settings_dialog.rs     # Hộp thoại cấu hình Win32 native
```

---

## 4. Lộ Trình Triển Khai

- [x] **Giai đoạn 1 — Khung Native Win32 & Overlay Cơ Bản**
  - Dọn khung Python, khởi tạo `Cargo.toml`, `build.rs`, `app.manifest`, `config.rs`, `hotkeys.rs`.
  - Xây dựng `bitblt.rs`, `renderer.rs`, `region_selector.rs`, `region_hud.rs`, `tray.rs`, `toolbar.rs`.
- [x] **Giai đoạn 2 — Change Gate & Dual OCR**
  - Hoàn thiện `diff.rs` (Block-SAD + debounce), `layout.rs` (gom đoạn + fuzzy dedupe).
  - Cài đặt `winrt.rs` và `onnx_ppocr.rs` (pre/post-processing, model downloader SHA-256, `ort` optional feature).
- [x] **Giai đoạn 3 — Hybrid Translator & Cache**
  - Cài đặt `google_free.rs`, `llm_api.rs`, `offline.rs`, `HybridRouter` + `LruCache`, và nối pipeline trong `worker.rs`.
- [x] **Giai đoạn 4 — Mode 2 In-Place Full-Window Overlay**
  - Cài đặt `inplace_overlay.rs` (auto-fit DirectWrite, lấy mẫu màu nền biên hộp, bám cửa sổ `SetWinEventHook`).
- [x] **Giai đoạn 5 — Settings, Kiểm Chứng & Đóng Gói**
  - Hoàn thiện `settings_dialog.rs`, chạy `cargo test` và `cargo check --target x86_64-pc-windows-gnu`, cập nhật `README.md`.
- [x] **Giai đoạn 6 — Docker Cross-Compile & CI/CD Shipping**
  - Cấu hình `Dockerfile.windows` (multi-stage `rust:1-bookworm` + `mingw-w64` + nhúng manifest qua `assets/app.rc` + kiểm tra import DLL), `docker-compose.yml`, script `scripts/build-windows.{sh,ps1}` và workflow `.github/workflows/build-windows.yml`.

---

## 5. Kế Hoạch Kiểm Chứng (Verification Matrix)

- **Automated (`cargo test`)**:
  - `capture::diff`: phát hiện thay đổi theo block-SAD, debounce ổn định.
  - `ocr::layout`: gom khối đoạn văn CJK & Latin/Việt, tính độ tương đồng Levenshtein.
  - `translate`: batch delimiter codec, LRU cache hit/miss, HybridRouter fallback khi mock Online lỗi, parser Google GTX & LLM JSON.
  - `config` & `hotkeys`: parse TOML, parse phím tắt, encrypt/decrypt stub.
- **Cross-compile type-check (`cargo check --target x86_64-pc-windows-gnu`)**:
  - Kiểm tra toàn bộ mã Win32 / Direct2D / DirectWrite / WinRT / DPAPI biên dịch sạch không lỗi.
- **Manual trên Windows 10/11**:
  - Task Manager idle RAM & CPU (< 1% CPU).
  - Test `WDA_EXCLUDEFROMCAPTURE` khi đặt HUD đè lên vùng quét.
  - Test Mode 1 & Mode 2 với tiếng Nhật, Trung, Hàn, Việt ở Display Scaling 100% và 150%.
