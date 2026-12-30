# TinyASR for Windows

Dictate into a text box or transcribe a Teams call. TinyASR runs offline and understands English, Russian, and Ukrainian.

[Download TinyASR.exe for Windows x64](https://github.com/ashishtele/TinyASRWindow/raw/refs/heads/main/release/TinyASR.exe) · [Changelog](CHANGELOG.md)

Run `TinyASR.exe`, choose your microphone, and click **Start practice**. You'll see what TinyASR heard. The text disappears when you close setup.

Right-click the icon near the Windows clock for settings. TinyASR starts with Windows by default. Uncheck **Start with Windows** to turn that off.

## Dictate into a text box

Click where you want the text. Hold **Left Ctrl** while you speak, then release it to paste. TinyASR won't send the message. If you switched windows too soon, choose **Copy last dictation** from the tray menu.

You can also start and stop dictation from the menu. Each dictation lasts up to 60 seconds. Meetings have no such limit.

<details>
<summary>Fix a word TinyASR keeps getting wrong</summary>

Open **Personal vocabulary** and add one rule per line. For example, `GitHub` sets the capitalization and `get hub = GitHub` replaces a phrase.

Or enable learning in setup and use **Correct last dictation** to fix a phrase of up to three words. TinyASR learns the change after you make it in two separate dictations. It doesn't read edits in other apps. You can clear learned corrections in **Personal vocabulary**.

These rules apply to dictation only.

</details>

## Transcribe a call

**Start meeting** saves text as people speak. To review the transcript before saving anything, choose **Private HCP conversation** instead.

Get everyone's permission first. TinyASR doesn't join the call or notify participants. It hears **all apps** playing through the default Windows output, so close anything you don't want transcribed. If you include your microphone, **muting Teams doesn't mute TinyASR**.

### Teams meetings

1. Set the Teams speaker to the Windows default output. If you want your own voice in the transcript, select the same microphone in Teams and TinyASR.
2. In the tray menu, choose **Start meeting (playback + mic)** or **Start meeting (playback only)**.
3. Choose **Stop and save transcript** when you're done. Leaving Teams doesn't stop TinyASR.

Use **Open transcripts folder** to find the timestamped text in `%LOCALAPPDATA%\TinyASR\Transcripts`. `Mic` and `Playback` tell you where the sound came from, not who spoke. TinyASR doesn't save the audio.

### Private conversations with healthcare professionals

Open **Private HCP conversation → Try fictional demo**. You'll see “Valenix” in the transcript and “Velunexa” as a suggested spelling. Nothing changes until you approve it. The demo doesn't use your microphone.

For a real conversation:

1. If you want name suggestions, choose **Import local CSV / SQLite**. Shortlist the physicians and products you expect to discuss to break ties between similar names.
2. Select your microphone, computer audio, both, or a local WAV file. Confirm you have permission. During a live call you can pause or bookmark a line.
3. Choose **Stop and review**. Accept or reject each suggestion, edit mistakes, and redact sensitive lines. Double-check names, doses, and words like “not.”
4. Choose **Save reviewed text** to save a plain-text file in `%LOCALAPPDATA%\TinyASR\Reviewed`, or close without saving to discard it.

Until you save, the transcript stays in memory. TinyASR doesn't save the audio, copy private text to the clipboard, or learn from the call. It forgets the directory when you close the conversation. Your original files stay on disk.

<details>
<summary>Set up a directory of physicians and medications</summary>

Start with the [sample CSV](examples/fictional-directory.csv). Use UTF-8, keep the header, and put one entry on each line. Leave `aliases` blank or separate alternate spellings with `|`.

```csv
kind,name,aliases
drug,Velunexa,vel you nexa|velun eksa
physician,Dr. Mira Lendell,
```

TinyASR checks the transcript against the directory after recognition. For English names, it also looks for similar sounds, so you don't have to list every misspelling.

For SQLite, use a closed `.db`, `.sqlite`, or `.sqlite3` file in `DELETE` journal mode, up to 16 MiB. The table must be `directory(kind TEXT, name TEXT, aliases TEXT)`. `aliases` can be `NULL`. TinyASR reads a copy in memory. It never writes back or syncs changes. Import the file again to refresh it. If your version of Windows doesn't support SQLite snapshots, use CSV.

Both formats allow 25,000 names, 12 aliases per name, 75,000 names and aliases combined, and 4 MiB of directory data. Keep real directories on approved local storage, outside this repository and cloud-synced folders.

</details>

## Build from source

Install [Rust](https://rustup.rs/) and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/) with **Desktop development with C++** and the Windows SDK. For Rust's GNU target, use MinGW-w64 with `windres`, `dlltool`, and the GCC runtime libraries instead. From the repository root, run:

```powershell
cargo test --release --locked
cargo build --release --locked
```

You only need `target\release\TinyASR.exe` to run the app.

## License and credits

[GPL-3.0-or-later](LICENSE). Based on [jekaok/TinyASR](https://github.com/jekaok/TinyASR) and [dkaraush/tinyasr](https://github.com/dkaraush/tinyasr). See [third-party notices](THIRD_PARTY_NOTICES.md) for model and dependency licenses.
