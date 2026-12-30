# TinyASR for Windows

Transcribe meetings and dictate into any app on Windows x64. Speech recognition runs offline in a single executable with English, Russian, and Ukrainian models built in.

[Русский](README.ru.md) · [Changelog](CHANGELOG.md)

## Get started

[Download TinyASR.exe for Windows x64](https://github.com/ashishtele/TinyASRWindow/raw/refs/heads/main/release/TinyASR.exe) or [build from source](#build-from-source). No installer is needed.

Run `TinyASR.exe` and choose a microphone in **Setup and microphone**. Try **Start practice** and **Stop practice** to check recognition without changing your clipboard. Practice text disappears when you close setup.

Right-click the tray icon to reopen setup, choose **Recognition language**, or disable **Start with Windows** (enabled on first launch).

## Private rep–HCP conversations

Choose **Private HCP conversation** in the tray. **Try fictional demo** opens a sample review without starting the microphone or reading your files. Try resolving “Dr. Mairo Landel” and “Valenix” without adding aliases.

1. **Prepare.** Choose **Import local CSV / SQLite** and select an approved directory. Search for physicians or products and add expected names to the call. The shortlist breaks ties; it never authorizes a replacement. Without a directory, you can still transcribe and edit, but there are no name checks.
2. **Transcribe.** Select in-person microphone, Teams playback + microphone, playback only, or a local WAV. Confirm permission first. Playback includes all apps on the default output; Teams mute does not mute TinyASR. Participants are not notified. For live calls, pause or resume capture, bookmark a line, then **Stop and review**. Audio source labels do not identify speakers.
3. **Review.** Compare each suggested spelling with the original and choose **Use selected name** or **Keep original**. Use **Edit text** for missed words and **Redact line** to exclude sensitive content. Verify doses, negations and identities yourself: the directory checks text after recognition, not clinical facts.
4. **Save or discard.** Confirm review and select **Save reviewed text** to create a plain-text file in `%LOCALAPPDATA%\TinyASR\Reviewed`. Closing without saving discards the working transcript. The app does not save private audio, automatically copy text to the clipboard, learn from the call, or retain the imported directory. Existing CSV and WAV files remain on disk.

### Local name directory

TinyASR checks listed aliases and spelling first. For English names it also looks for similar sounds in the recognized text, including words split into syllables. **Sounds similar** is a suggestion, not a verified identity. **Ambiguous** means you must select a candidate or keep the original. No corrections are learned from private calls.

Both formats use `kind` (`drug` or `physician`), `name` (canonical spelling) and `aliases` (optional spellings separated by `|`). Limit: 25,000 names, 12 aliases per name, 75,000 forms total and 4 MiB of directory data.

- **CSV:** Use the [fictional UTF-8 example](examples/fictional-directory.csv), including the header. One record per line.
- **SQLite:** Select a closed, standalone `.db`, `.sqlite` or `.sqlite3` snapshot (up to 16 MiB, DELETE journal mode) with a `directory(kind TEXT, name TEXT, aliases TEXT)` table. `aliases` may be NULL. TinyASR reads a copy in memory using Windows SQLite. There is no live connection, background sync or write-back. Reimport to refresh. If your Windows version lacks SQLite snapshot support, use CSV.

Keep real data on approved local storage outside the repository and cloud-synced folders. Suggestions do not validate medical facts or guarantee compliance.

## Standard Teams meetings (automatic text saving)

Get participants' permission first. TinyASR does not join the call or notify participants.

1. Set the Teams speaker to the Windows default output and select the same microphone in Teams and TinyASR. A headset helps prevent echo.
2. From the tray, choose **Start meeting (playback + mic)** for both sides or **Start meeting (playback only)** to leave out your microphone.
3. When finished, choose **Stop and save transcript**, then **Open transcripts folder**. Leaving the call does not stop transcription.

**Both modes capture all apps on the default audio output.** In mic mode, muting yourself in Teams does not mute TinyASR. If you switch devices, restart transcription.

Meeting mode saves timestamped text under `%LOCALAPPDATA%\TinyASR\Transcripts`. The labels `Playback` and `Mic` identify audio sources, not individual speakers. No audio is saved, and nothing is pasted into Teams.

## Dictate into a text field

Click a text field, hold **Left Ctrl**, speak, then release to paste. Alternatively, use **Start dictation** and **Stop dictation** in the tray. The waveform responds to audio; three dots mean recognition is in progress.

Consecutive dictations in the same field adjust spacing and capitalization. Typing, clicking, switching fields, or waiting 30 seconds resets the sequence. Each dictation lasts up to 60 seconds. Use **Copy last dictation** if the target lost focus.

## Personal vocabulary

In **Personal vocabulary**, enter one term per line for preferred spelling (`GitHub`) or a phrase replacement (`get hub = GitHub`). These rules apply after recognition, not to meetings or practice.

To learn replacements, enable **Learn from corrections** in setup. Choose **Correct last dictation** and change one phrase of up to three words. The same correction in **two separate dictations** activates it. TinyASR never reads text from other apps. Review or clear the local phrase pairs in **Personal vocabulary**. Turning learning off pauses learned rules but keeps manual ones.

## Build from source

Install [stable Rust](https://rustup.rs/) for Windows x64 and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with **Desktop development with C++** and the Windows SDK. Alternatively, use Rust's GNU target with MinGW-w64, including `windres`, `dlltool`, and the GCC runtime libraries.

From the repository root:

```powershell
cargo test --release --locked
cargo build --release --locked
```

The portable executable is `target\release\TinyASR.exe`. Only this file is needed to run the app. The root is the single Cargo project; running Cargo from `tinyasr` uses the same build.

## License and credits

[GPL-3.0-or-later](LICENSE). Based on [jekaok/TinyASR](https://github.com/jekaok/TinyASR) and [dkaraush/tinyasr](https://github.com/dkaraush/tinyasr). See [third-party notices](THIRD_PARTY_NOTICES.md) for model and dependency licenses.
