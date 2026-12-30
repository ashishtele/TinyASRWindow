# Changelog / История изменений

## Unreleased

Added offline English sound-alike suggestions for physician and product names in private review, including unfamiliar spellings not listed as aliases. Ambiguous choices require manual selection.

В конфиденциальных беседах добавлены локальные подсказки для созвучных английских имён врачей и названий препаратов, даже если вариант не указан в справочнике. Неоднозначные варианты выбираются вручную.

Consolidated the Windows builds, parallelized lossless model loading and indexed vocabulary lookups. Private conversations now accept read-only local SQLite snapshots alongside CSV.

Объединены сборки Windows, ускорены загрузка модели и поиск по словарю. В конфиденциальной беседе помимо CSV поддерживается чтение локальных копий SQLite без записи.

Added private rep–HCP conversations with local directory lookup, four audio sources, consent, pause, bookmarks, side-by-side name checks, line redaction and explicit export. Standard meetings still save automatically.

Добавлен режим конфиденциальных бесед с врачами: локальный справочник, четыре источника звука, согласие, пауза, отметки, проверка имён, скрытие строк и сохранение после проверки.

Added a setup and practice window, microphone selection, a recording indicator, tray dictation controls, and automatic spacing between dictations. Personal vocabulary supports manual replacements and optional learning from corrections submitted in TinyASR.

Добавлены окно настройки и тренировки, выбор микрофона, индикатор записи, диктовка из трея и пробелы между фразами. Личный словарь поддерживает ручные замены и обучение на исправлениях в TinyASR.

Transcribe meetings from the tray using Windows playback with or without the microphone. Timestamped transcripts are saved locally, independently of push-to-talk dictation.

Расшифровка встреч из трея с захватом системного звука и, по выбору, микрофона. Текст с отметками времени сохраняется локально, отдельно от диктовки по горячей клавише.

## v0.1.1

Improved automatic paste when the original input temporarily loses focus. If it does not return within 1.15 seconds, the text remains on the clipboard. No added delay when focus is unchanged.

Улучшена автовставка при временной потере фокуса. Если исходное поле не вернуло фокус за 1,15 секунды, текст остаётся в буфере. При сохранённом фокусе задержки нет.

## v0.1.0

First public release of the independent Windows tray utility for offline speech recognition. Includes the Russian and English interface, Russian/Ukrainian/English speech recognition, a configurable push-to-talk shortcut, sound cues and optional audio ducking.

Первый публичный релиз независимой утилиты для офлайн-диктовки из трея Windows. Интерфейс на русском и английском, распознавание русского, украинского и английского, настраиваемая клавиша диктовки, звуковые сигналы и приглушение других приложений.
