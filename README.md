# App Layer Translator (`app-layer-translator`)

Ứng dụng desktop **native siêu nhẹ bằng Rust cho Windows 10/11** giúp tạo lớp phủ **Overlay xuyên chuột (click-through)** lên trên các ứng dụng Windows khác để **dịch đa ngôn ngữ (Nhật, Trung, Hàn, Việt, Âu...) sang tiếng Anh theo thời gian thực**, giữ nguyên ngữ nghĩa đầu cuối.

## Tính Năng Chính

- **2 chế độ Overlay tập trung vào đúng 1 App**:
  1. **Region Realtime (`Ctrl+Alt+R` -> `Ctrl+Alt+S`)**: Chọn vùng màn hình, phát hiện thay đổi bằng **Block-SAD + Debounce** (CPU < 1% khi đứng hình), mặc định phủ bản dịch **In-Place** trực tiếp đúng vị trí chữ trong vùng chọn (có thể đổi sang khung HUD tự giãn chiều cao trong menu Tray).
  2. **In-Place Full-Window (`Ctrl+Alt+T`)**: Chụp riêng biệt cửa sổ mục tiêu (`PrintWindow`), gom dòng thành đoạn văn, mở rộng khung hộp cho tiếng Anh không bị cắt chữ, dịch qua HTTP POST + tự retry dòng ngoại ngữ bị sót, bám cửa sổ và tự ẩn khi chuyển sang app khác.
- **Khóa App & Visual Snapshot Cache (`[App ▾]` & `[Snap]`)**:
  - Nút **`App: Auto ▾`** cho phép khóa chặt vào **1 ứng dụng cụ thể** đang mở (hoặc tự theo dõi app đang focus gần nhất, bỏ qua Desktop/Taskbar/Toolbar).
  - **Visual Snapshot Cache**: Lưu ảnh chụp + bản dịch theo dHash của từng app/vùng; bật **`Snap: On`** để hiển thị lớp ảnh chụp app làm nền ngay dưới các hộp bản dịch giúp đối chiếu trực quan ngay cả khi chuyển trang.
- **Chống tự quét Overlay (`WDA_EXCLUDEFROMCAPTURE`)**: Ảnh chụp màn hình tự bỏ qua lớp HUD/In-Place Overlay/Toolbar, không bao giờ bị vòng lặp OCR nhấp nháy.
- **Dual OCR**:
  - **Windows Native WinRT OCR**: 0 MB tải thêm, RAM ~12–25 MB, dùng trực tiếp gói ngôn ngữ OCR của Windows.
  - **ONNX PP-OCR (tùy chọn `--features onnx-ocr`)**: Tự nhận diện đa ngôn ngữ (CJK, tiếng Việt có dấu, Latin...) không phụ thuộc Windows Language Pack, tải model có kiểm tra SHA-256.
- **Cơ chế dịch Hybrid + LRU Cache**:
  1. **Google Free (mặc định)**: Tự nhận diện ngôn ngữ -> tiếng Anh, ~0% tài nguyên máy.
  2. **API Key (tùy chọn)**: Gemini Flash, OpenAI-compatible (OpenAI, Groq, OpenRouter, Ollama local...), DeepL — khóa API được mã hóa an toàn bằng **Windows DPAPI**.
  3. **Offline Fallback**: Local LLM endpoint (`http://localhost:11434/v1/chat/completions`) hoặc từ điển cục bộ (`offline_glossary.tsv`) nạp lười và tự giải phóng RAM sau 5 phút nhàn rỗi.

## Phím Tắt Mặc Định

| Phím tắt | Chức năng |
|---|---|
| `Ctrl + Alt + R` | Kéo chọn vùng màn hình (Mode 1) |
| `Ctrl + Alt + S` | Bật / Tạm dừng dịch Realtime |
| `Ctrl + Alt + T` | Quét & phủ dịch **In-Place** toàn cửa sổ đang active (bấm lại để tắt) |
| `Ctrl + Alt + L` | Khóa / Mở khóa xuyên chuột (để kéo hoặc co giãn khung HUD) |
| `Ctrl + Alt + H` | Ẩn / Hiện nhanh mọi Overlay |

## Build `.exe` Bằng Docker (Không Cần Cài Rust Trên Windows)

Nếu máy Windows chỉ cài **Docker Desktop** (hoặc build từ Linux/macOS/WSL2 có Docker), bạn có thể tạo file `.exe` độc lập chỉ với 1 lệnh:

```powershell
# Trên Windows PowerShell
.\scripts\build-windows.ps1
```

Hoặc trên Linux / macOS / WSL2:

```bash
./scripts/build-windows.sh
# Hoặc dùng Docker Compose (tận dụng cache volume để rebuild nhanh):
docker compose run --rm build-windows
```

Kết quả xuất ra trong thư mục `dist/`:
- `dist/app-layer-translator.exe` (file thực thi độc lập, đã kiểm tra không phụ thuộc DLL ngoài)
- `dist/app-layer-translator-windows-x64.zip`
- `dist/SHA256SUMS.txt`

*(Muốn bật thêm ONNX PP-OCR khi build qua Docker: `./scripts/build-windows.sh onnx-ocr` hoặc `.\scripts\build-windows.ps1 -Features onnx-ocr`).*

## CI/CD Tự Động Qua GitHub Actions

Workflow [.github/workflows/build-windows.yml](.github/workflows/build-windows.yml) tự động chạy Docker cross-compile:
- Trên mỗi lần `push` (`main`/`master`) hoặc `pull_request`: tự động kiểm thử unit test, build `.exe` và upload artifact `app-layer-translator-windows-x64` (lưu 30 ngày).
- Khi push tag phiên bản (`git tag v0.1.0 && git push origin v0.1.0`): tự động phát hành **GitHub Release** đính kèm `.exe`, `.zip` và `SHA256SUMS.txt`.

## Build Trực Tiếp Trên Windows (Tùy Chọn)

Yêu cầu: Cài Rust (`rustup` + MSVC Build Tools) trên Windows.

```powershell
# Build bản nhẹ nhất dùng Windows Native WinRT OCR (0 MB model)
cargo build --release

# Chạy file .exe độc lập
.\target\release\app-layer-translator.exe
```

Nếu muốn bật thêm **ONNX PP-OCR đa ngôn ngữ** (cần đặt `onnxruntime.dll` cùng thư mục hoặc trong `PATH`):

```powershell
cargo build --release --features onnx-ocr
```

## Kiểm Thử & Cross-Check Từ Linux/WSL2

```bash
# Chạy toàn bộ unit tests logic thuần
cargo test

# Kiểm tra biên dịch toàn bộ Win32/Direct2D/DirectWrite/WinRT/DPAPI code cho Windows
cargo check --target x86_64-pc-windows-gnu
```

## Cấu Hình

File cấu hình lưu tự động tại `%APPDATA%\AppLayerTranslator\config.toml`. API Key được mã hóa bằng Windows DPAPI trước khi lưu.
