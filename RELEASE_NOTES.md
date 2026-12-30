Download **TinyASR.exe** under **Assets** and run it on Windows x64. It works offline without an installer or a separate model download. The executable is unsigned, so Windows may show a warning.

### What's new

- Capture the Teams desktop app with or without your microphone. Teams isolation requires Windows build 20348 or later. It was tested with simulated audio, not a live call.
- Review names against a local CSV or SQLite directory. English safety flags highlight wording to check, not clinical findings.
- Preview a call report with timestamped questions, follow-ups and other excerpts. Save it separately from the transcript.

Try **Private HCP conversation → Try fictional demo** from the tray menu without recording anything. For real calls, get permission first. **Start meeting** saves text automatically. Muting Teams does not mute a microphone selected in TinyASR.

To verify the download, run `Get-FileHash .\TinyASR.exe -Algorithm SHA256` in PowerShell and compare the result with **SHA256SUMS.txt**.

[User guide and build instructions](https://github.com/ashishtele/TinyASRWindow/blob/v0.2.0/README.md) · [GPL-3.0-or-later](https://github.com/ashishtele/TinyASRWindow/blob/v0.2.0/LICENSE)
