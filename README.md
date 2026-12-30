# TinyASR Windows Dictation App

Offline voice dictation for Windows — hold a hotkey, speak, release to transcribe and paste into any app.

Built with:
- **TinyASR** (dkaraush/tinyasr) — INT4 Zipformer models, 75 languages, ~30-38 MB per language pack
- **jekaok/TinyASR** — Windows tray app wrapper (global hotkey, audio capture, auto-paste)
- Local models embedded at build time (no runtime downloads)

## Features

- **Push-to-talk**: Hold **Left Ctrl** (configurable) → speak → release
- **System tray**: Runs silently, icon in hidden icons area
- **Offline**: No internet required after build
- **Multilingual**: English / Russian / Ukrainian / Auto-detect
- **Audio ducking**: Lowers other apps' volume while recording
- **Sound cues**: Start/end tones
- **Windows startup**: Optional autostart

## Build from Source

### Prerequisites

- Windows 10/11 x64
- **Rust MSVC toolchain** (`rustup default stable-x86_64-pc-windows-msvc`)
- Visual Studio Build Tools 2022+ (Desktop development with C++)
- Windows SDK

### Steps

```powershell
# Clone this repo
git clone <this-repo>
cd tinyasr-windows-dictation

# Build the core TinyASR library (MSVC)
cd tinyasr
cargo build --release --features c-api
cd ..

# Build the Windows app (uses local tinyasr as path dependency)
cargo build --release --locked
```

Output: `target/release/TinyASR.exe` (~37 MB, includes models + VAD)

## Models

Language packs (`.tzf.gz`) and VAD (`silero_vad.onnx.gz`) are embedded from `models/` at build time.

To use different languages, replace files in `models/` before building:
- Download from [TelegramMessenger/TinyASR](https://huggingface.co/TelegramMessenger/TinyASR/tree/main/models)
- Place `.tzf.gz` + `silero_vad.onnx.gz` in `models/`

## Usage

1. Run `TinyASR.exe` (or install from `release/`)
2. Click any text field
3. **Hold Left Ctrl** → wait for ding → speak → **release**
4. Text pastes at cursor

Right-click tray icon → Settings to change:
- Hotkey (Left Ctrl, Right Ctrl, Alt, etc.)
- Recognition language (en/ru/uk/auto)
- Sound theme
- Audio ducking
- Start with Windows

## Capturing Both Sides of a Call

The app records from the **default microphone**. To capture *both* your voice and the other person:

1. Install **VB-Cable** (free virtual audio cable)
2. In Windows Sound settings: set **CABLE Input** as default *microphone*
3. In Zoom/Teams/Discord: set **CABLE Output** as *speaker*
4. Now the app hears everything

## License

- TinyASR core: Apache-2.0
- Windows wrapper: GPL-3.0-or-later
- Embedded en/ru/uk model: GPL-3.0-or-later
- Silero VAD: MIT