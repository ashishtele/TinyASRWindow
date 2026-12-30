# Changelog

## v0.2.0 — 2026-12-30

Meetings and private conversations can capture just the Teams desktop app, with or without a microphone. Private review now flags English safety language and lets you preview and save a separate call report with timestamped excerpts.

Added offline English sound-alike suggestions for physician and product names in private review, including unfamiliar spellings not listed as aliases. Ambiguous choices require manual selection.

Consolidated the Windows builds, parallelized lossless model loading and indexed vocabulary lookups. Private conversations now accept read-only local SQLite snapshots alongside CSV.

Added private rep–HCP conversations with local directory lookup, consent, pause, bookmarks, side-by-side name checks, line redaction and explicit export. Standard meetings still save automatically.

Added a setup and practice window, microphone selection, a recording indicator, tray dictation controls, and automatic spacing between dictations. Personal vocabulary supports manual replacements and optional learning from corrections submitted in TinyASR.

Transcribe meetings from the tray using Windows playback with or without the microphone. Timestamped transcripts are saved locally, independently of push-to-talk dictation.

## v0.1.1

Improved automatic paste when the original input temporarily loses focus. If it does not return within 1.15 seconds, the text remains on the clipboard. No added delay when focus is unchanged.

## v0.1.0

First public release of the independent Windows tray utility for offline speech recognition. Includes the Russian and English interface, Russian/Ukrainian/English speech recognition, a configurable push-to-talk shortcut, sound cues and optional audio ducking.
