# TinyASR for Windows

Transcribe meetings and dictate into any app on Windows x64. Speech recognition runs offline in a single executable with English, Russian, and Ukrainian models built in.

[Русский](README.ru.md) · [Changelog](CHANGELOG.md)

## Get started

[Download TinyASR.exe for Windows x64](https://github.com/ashishtele/TinyASRWindow/raw/refs/heads/main/release/TinyASR.exe) or [build from source](#build-from-source). No installer is needed.

Run `TinyASR.exe`, then right-click its system tray icon (check hidden icons) to choose **Recognition language**. You can also disable **Start with Windows**, which is enabled on first launch.

## Transcribe a Teams meeting

Get participants' permission first. TinyASR does not join the call or notify participants.

1. In Teams, match **Speaker** and **Microphone** to the Windows default devices. A headset helps prevent echo.
2. From the tray, choose **Start meeting (playback + mic)** for both sides or **Start meeting (playback only)** to leave out your microphone.
3. When finished, choose **Stop and save transcript**, then **Open transcripts folder**. Leaving the call does not stop transcription.

**Both modes capture all apps on the default audio output.** In mic mode, muting yourself in Teams does not mute TinyASR. If you switch devices, restart transcription.

Meeting mode saves timestamped text under `%LOCALAPPDATA%\TinyASR\Transcripts`. The labels `Playback` and `Mic` identify audio sources, not individual speakers. No audio is saved, and nothing is pasted into Teams.

## Dictate into a text field

Click a text field, hold **Left Ctrl**, speak, then release to paste. If the target loses focus, the text stays on the clipboard. The 60-second limit applies to dictation only.

The tray menu lets you change the shortcut, sound cues, audio ducking, and microphone/system audio balance.

## Build from source

Install [stable Rust](https://rustup.rs/) for Windows x64 and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with **Desktop development with C++** and the Windows SDK. Alternatively, use Rust's GNU target with MinGW-w64, including `windres`, `dlltool`, and the GCC runtime libraries.

From the repository root:

```powershell
cargo test --release --locked
cargo build --release --locked
```

The portable executable is `target\release\TinyASR.exe`. Only this file is needed to run the app.

## License and credits

[GPL-3.0-or-later](LICENSE). Based on [jekaok/TinyASR](https://github.com/jekaok/TinyASR) and [dkaraush/tinyasr](https://github.com/dkaraush/tinyasr). See [third-party notices](THIRD_PARTY_NOTICES.md) for model and dependency licenses.
