# TinyASR Windows Dictation App

**Offline voice dictation for Windows** — hold a hotkey, speak, release to transcribe and paste into any app.

![License](https://img.shields.io/badge/license-GPL--3.0--or--later%20%2F%20Apache--2.0-blue)
![Platform](https://img.shields.io/badge/platform-Windows%20x64-blue)
![Rust](https://img.shields.io/badge/rust-1.75%2B-orange)
![Status](https://img.shields.io/badge/status-stable-green)

---

## Overview

This is a **portable, single-executable** Windows dictation app built on [TinyASR](https://github.com/dkaraush/tinyasr) — Telegram's ultra-lightweight, INT4-quantized Zipformer speech recognition engine supporting **75 languages** in ~30–38 MB per language pack.

### What makes it different

| Feature | Typical cloud dictation | This app |
|---------|------------------------|----------|
| **Privacy** | Audio sent to server | 100% local, never leaves your machine |
| **Latency** | Network-dependent | ~50–150 ms on modern CPU |
| **Cost** | Per-minute / subscription | Free forever |
| **Offline** | ❌ | ✅ Works on airplane mode |
| **Models** | Hidden, proprietary | Open weights, swap anytime |

---

## Features

- **Push-to-talk**: Hold **Left Ctrl** (configurable) → speak → release
- **System tray**: Runs silently, icon in hidden icons area (↑ arrow)
- **Zero-install**: Single `.exe`, no installer, no admin rights needed
- **Offline-first**: No internet required after initial build
- **Multilingual**: English / Russian / Ukrainian / Auto-detect (more via model swap)
- **Audio ducking**: Lowers other apps' volume to 10% while recording
- **Sound cues**: Customizable start/end tones (Felt, Wood, Rubber, Round Pop)
- **Windows startup**: Optional autostart via tray menu
- **Clipboard integration**: Pastes directly at cursor; fallback to clipboard
- **Model hot-swap**: Replace `.tzf.gz` files in `models/` and rebuild

---

## Quick Start (Pre-built)

1. Download `TinyASR.exe` from [`release/`](release/TinyASR.exe) or [Releases](https://github.com/ashishtele/TinyASRwindow/releases)
2. Double-click — it appears in system tray (hidden icons ↑)
3. Click any text field (Notepad, browser, VS Code, Word…)
4. **Hold Left Ctrl** → wait for *ding* → speak → **release**
5. Text appears at your cursor

**Right-click tray icon** → Settings to customize:
- Hotkey (Left Ctrl, Right Ctrl, Alt, Shift, etc.)
- Recognition language: `en` / `ru` / `uk` / `auto`
- Sound theme (Felt / Wood / Rubber / Round Pop / Silent)
- Audio ducking on/off
- Start with Windows on/off

---

## Build from Source

### Prerequisites

| Tool | Version | Install |
|------|---------|---------|
| **Rust (MSVC)** | 1.75+ | `rustup default stable-x86_64-pc-windows-msvc` |
| **Visual Studio Build Tools** | 2022+ | [VS Installer](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio-2022) → "Desktop development with C++" |
| **Windows SDK** | 10.0.19041+ | Included with VS Build Tools |
| **Git** | Any | `winget install Git.Git` |

> ⚠️ **Must use MSVC toolchain** — GNU (`x86_64-pc-windows-gnu`) will not link correctly with Windows APIs.

### One-command build (PowerShell)

```powershell
# Clone
git clone https://github.com/ashishtele/TinyASRwindow.git
cd TinyASRwindow

# Build core TinyASR library (staticlib + C API)
cd tinyasr
cargo build --release --features c-api
cd ..

# Build Windows app (embeds models + VAD + sounds + icon)
cargo build --release --locked
```

**Output:** `target/release/TinyASR.exe` (~37 MB, fully self-contained)

### Build-time configuration

| File | Purpose |
|------|---------|
| `models/en-ru-uk.tzf.gz` | Language pack (embedded) |
| `models/silero_vad.onnx.gz` | Voice activity detection (embedded) |
| `sounds/*.wav` | Start/stop cues (embedded) |
| `icon.ico` | Tray icon (embedded) |
| `app-icon.rc` | Windows resource (version info, manifest) |
| `build.rs` | Embeds all above via `embed-resource` crate |

To **change languages**: download `.tzf.gz` from [TelegramMessenger/TinyASR](https://huggingface.co/TelegramMessenger/TinyASR/tree/main/models), replace `models/en-ru-uk.tzf.gz`, rebuild.

---

## Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                    TinyASR.exe (37 MB)                      │
├─────────────────────────────────────────────────────────────┤
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────────┐  │
│  │   Windows    │  │   Audio      │  │   TinyASR Core   │  │
│  │   Tray App   │──▶│   Capture    │──▶│   (Rust, C API)  │  │
│  │  (jekaok)    │  │  (cpal)      │  │  (dkaraush)      │  │
│  └──────────────┘  └──────────────┘  └────────┬─────────┘  │
│                                               │            │
│                    ┌──────────────────────────┘            │
│                    ▼                                       │
│            ┌──────────────────┐                            │
│            │  Embedded Assets │                            │
│            │  • en-ru-uk.tzf  │                            │
│            │  • silero_vad    │                            │
│            │  • sounds/*.wav  │                            │
│            │  • icon.ico      │                            │
│            └──────────────────┘                            │
└─────────────────────────────────────────────────────────────┘
```

### Crate layout

```
TinyASRwindow/
├── Cargo.toml              # Windows app manifest (path dep on tinyasr/)
├── build.rs                # Embeds models, sounds, icon, manifest
├── src/
│   ├── main.rs             # Entry: tray, hotkey, settings window
│   ├── speech.rs           # Audio → TinyASR → text pipeline
│   ├── ducking.rs          # Windows audio session ducking
│   ├── autostart.rs        # Run-at-startup via registry
│   └── ui.rs               # Settings window (Win32)
├── tinyasr/                # Core ASR library (dkaraush/tinyasr)
│   ├── Cargo.toml          # Library: staticlib + c-api feature
│   ├── src/
│   │   ├── lib.rs          # Public API: Models, Session, Transcription
│   │   ├── ffi.rs          # C API (tasr_*)
│   │   ├── model.rs        # Model loading (INT4 Zipformer)
│   │   ├── session.rs      # Inference session
│   │   ├── vad.rs          # Silero VAD (ONNX)
│   │   ├── kernels.rs      # SIMD kernels (AVX2/AVX512/NEON)
│   │   └── ...             # Zipformer, quantization, etc.
│   ├── include/
│   │   ├── tinyasr.h       # C header
│   │   └── tinylid.h       # Language ID header
│   └── models/             # (gitignored) .tzf.gz, .onnx.gz
├── models/                 # App-level models (copied to tinyasr/models at build)
├── sounds/                 # WAV cues (4 themes × start/stop)
├── release/                # Pre-built TinyASR.exe
└── licenses/               # Third-party license inventory
```

---

## Capturing Both Sides of a Call

The app records from the **default microphone input**. To capture *both* your voice and the other person on Zoom/Teams/Discord:

### Option 1: VB-Cable (free, recommended)

1. Install [VB-Cable](https://vb-audio.com/Cable/) (donationware)
2. **Windows Sound → Input**: set **CABLE Input (VB-Audio)** as *default microphone*
3. **Zoom/Teams/Discord → Audio Settings**: set **CABLE Output (VB-Audio)** as *speaker*
4. Run TinyASR — it now hears the mixed stream (you + them)

### Option 2: Voicemeeter Banana (advanced)

- Virtual mixer with multiple inputs/outputs
- Route headset mic + system audio → virtual mic → TinyASR

### Option 3: Windows "Stereo Mix" (often disabled)

- Sound Control Panel → Recording → Show Disabled Devices → Enable "Stereo Mix"
- Set as default microphone (driver-dependent, often unavailable on modern laptops)

> **Why this is needed:** Windows separates *microphone input* (your voice) from *system audio output* (their voice). A physical mic cannot hear audio playing through your headphones. Virtual cables merge them.

---

## Troubleshooting

| Symptom | Fix |
|---------|-----|
| **No tray icon** | Check hidden icons (↑ arrow); restart app |
| **Hotkey not working** | Run as Administrator once (registers global hotkey); check Settings → Hotkey |
| **"Microphone not found"** | Windows Settings → Privacy → Microphone → Allow desktop apps |
| **Transcribes garbage** | Wrong language selected; try `auto` or match speaker language |
| **High CPU** | Reduce `set_threads(2)` in `speech.rs:34` or use smaller model |
| **Build fails: `link.exe` not found** | Run from **Developer PowerShell for VS 2022** (not regular PowerShell) |
| **Build fails: `cargo metadata`** | `rustup default stable-x86_64-pc-windows-msvc` (must be MSVC) |
| **SmartScreen blocks exe** | "More info → Run anyway" (unsigned build) |

---

## Model Zoo (download from HF)

| Language Group | File | Size | Languages |
|----------------|------|------|-----------|
| English/Spanish/Italian/Portuguese | `en-es-it-pt.tzf.gz` | 36 MB | en, es, it, pt |
| English/Russian/Ukrainian | `en-ru-uk.tzf.gz` | 33 MB | en, ru, uk |
| English/Farsi | `en-fa.tzf.gz` | 30 MB | en, fa |
| French/German | `fr-de.tzf.gz` | 32 MB | fr, de |
| Chinese (Mandarin) | `zh.tzf.gz` | 40 MB | zh |
| Japanese | `ja.tzf.gz` | 39 MB | ja |
| Korean | `ko.tzf.gz` | 38 MB | ko |
| Arabic | `ar.tzf.gz` | 31 MB | ar |
| Hindi/Marathi/Urdu | `hi-mr-ur.tzf.gz` | 32 MB | hi, mr, ur |
| ...and 65 more | See [HF models/](https://huggingface.co/TelegramMessenger/TinyASR/tree/main/models) | 30–38 MB each | 75 total |

**Required for all builds:** `silero_vad.onnx.gz` (1.9 MB) + `tinylid.bin.gz` (3.9 MB, optional language ID)

---

## License

| Component | License | Source |
|-----------|---------|--------|
| TinyASR core library | Apache-2.0 | [dkaraush/tinyasr](https://github.com/dkaraush/tinyasr) |
| Windows wrapper (this app) | GPL-3.0-or-later | [jekaok/TinyASR](https://github.com/jekaok/TinyASR) |
| Embedded en/ru/uk model | GPL-3.0-or-later | Derived from Telegram's training |
| Silero VAD (ONNX) | MIT | [snakers4/silero-vad](https://github.com/snakers4/silero-vad) |
| Sound cues | Custom / Public domain | `sounds/` |

> **GPL-3.0-or-later** applies to the Windows app binary. If you distribute modified binaries, you must provide source. The Apache-2.0 core library can be used independently in proprietary code.

---

## Credits

- **Dmytro Karaush** — TinyASR engine, INT4 Zipformer, C API
- **jekaok** — Windows tray app, hotkey handling, audio ducking, settings UI
- **Telegram Messenger** — Model training, Hugging Face hosting
- **Silero team** — VAD model (MIT)
- **Rust audio ecosystem** — `cpal`, `hound`, `flate2`, `windows-rs`

---

## Contributing

1. Fork → feature branch → PR
2. Run `cargo clippy --all-targets --all-features` before push
3. Keep `Cargo.lock` updated
4. Update `CHANGELOG.md` with user-facing changes

---

## Changelog

See [CHANGELOG.md](CHANGELOG.md) for version history.

---

## Support / Issues

- **Bugs / features**: [GitHub Issues](https://github.com/ashishtele/TinyASRwindow/issues)
- **TinyASR engine**: [dkaraush/tinyasr](https://github.com/dkaraush/tinyasr/issues)
- **Windows wrapper**: [jekaok/TinyASR](https://github.com/jekaok/TinyASR/issues)

---

**Built with ❤️ for offline-first voice productivity.**