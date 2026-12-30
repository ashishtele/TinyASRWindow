# TinyASR for Windows

Dictate into a text box or transcribe a Teams call. TinyASR runs offline and understands English, Russian, and Ukrainian.

[Download TinyASR.exe for Windows x64](https://github.com/ashishtele/TinyASRWindow/releases/latest/download/TinyASR.exe) · [Release notes and checksum](https://github.com/ashishtele/TinyASRWindow/releases/latest) · [Changelog](CHANGELOG.md)

The download is a single, unsigned executable. Windows SmartScreen may show a warning. No installer or separate model download is needed.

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

Get everyone's permission first. TinyASR doesn't join the call or notify participants. If you include your microphone, **muting Teams doesn't mute TinyASR**.

### Teams meetings

Open the desktop Teams app, then choose a source under **Start meeting**:

- **Teams only** captures audio from the desktop app, including notifications. **Teams + mic** adds your voice.
- **All apps** works for browser calls but captures everything playing through the default Windows output. Close other audio sources first.

Teams isolation requires Windows build 20348 or later. If it fails, TinyASR reports an error rather than switching to all apps. We've tested it with simulated audio, not a live Teams call. Try a short test call before relying on it.

Choose **Stop and save transcript** when you're done. Leaving the call doesn't stop transcription if Teams stays open.

Use **Open transcripts folder** to find the timestamped text in `%LOCALAPPDATA%\TinyASR\Transcripts`. `Teams`, `Mic` and `Playback` label audio sources, not people. TinyASR doesn't save the audio.

### Private conversations with healthcare professionals

Open **Private HCP conversation → Try fictional demo** to try the review without recording. Check the suggested correction from “Valenix” to “Velunexa,” review the line about dizziness, then preview the call report.

For a real conversation:

1. If you want name suggestions, choose **Import local CSV / SQLite**. Shortlist the physicians and products you expect to discuss to break ties between similar names.
2. Choose Teams or all apps (with or without your mic), just the mic, or a local WAV. Confirm you have permission. During a live call you can pause or bookmark a line.
3. Choose **Stop and review**. Resolve name suggestions. Use **Next safety flag** to check the wording, then edit, redact, or **Mark reviewed**.
4. Use **Include in report** to adjust the selected lines. **Preview call report** groups timestamped excerpts by topic, including questions, access issues and follow-ups. Check the preview before saving.
5. Choose **Save call report**, **Save reviewed text**, or both. Each needs separate approval and creates a plain-text file in `%LOCALAPPDATA%\TinyASR\Reviewed`.

**Check both files before saving.** TinyASR leaves lines flagged for identifying information out of the report, but keeps them in the transcript unless you edit or redact them.

The English safety checks look for possible reactions, product complaints, off-label use, identifiers, doses and negations. They can miss details or flag harmless wording. They don't make clinical assessments or submit safety reports.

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
