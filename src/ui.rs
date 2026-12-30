#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum UiLanguage {
    #[default]
    Russian,
    English,
}

impl UiLanguage {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "ru" => Some(Self::Russian),
            "en" => Some(Self::English),
            _ => None,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Russian => "ru",
            Self::English => "en",
        }
    }

    pub(crate) fn choose<T>(self, ru: T, en: T) -> T {
        match self {
            Self::Russian => ru,
            Self::English => en,
        }
    }

    pub(crate) fn text(self) -> &'static Text {
        self.choose(&RU, &EN)
    }
}

macro_rules! translations {
    ($($key:ident: $ru:literal, $en:literal;)*
        @arrays $($field:ident: $size:literal, $rus:expr, $eng:expr;)*) => {
        pub(crate) struct Text {
            $(pub(crate) $key: &'static str,)*
            $(pub(crate) $field: [&'static str; $size],)*
        }
        const RU: Text = Text { $($key: $ru,)* $($field: $rus,)* };
        const EN: Text = Text { $($key: $en,)* $($field: $eng,)* };
    };
}

translations! {
    model_error: "ошибка модели", "model error";
    recording: "запись", "recording";
    processing: "обработка", "processing";
    binder: "нажми новую клавишу", "press a new shortcut";
    no_speech: "Речь не распознана", "No speech detected";
    ready: "готово", "ready";
    save_error: "Не удалось сохранить настройки.", "Couldn't save settings.";
    mic_error: "Микрофон не открылся. Проверь устройство и разрешения Windows.", "Couldn't open the microphone. Check the device and Windows permissions.";
    recording_error: "Запись прервалась: проверь микрофон.", "Recording stopped unexpectedly. Check the microphone.";
    recognition_error: "Распознавание недоступно.", "Speech recognition is unavailable.";
    model_load_error: "Встроенная модель не загрузилась.", "Couldn't load the built-in model.";
    copied: "Текст в буфере обмена. Вставь его вручную.", "Text copied to the clipboard. Paste it manually.";
    clipboard_error: "Буфер обмена занят. Не удалось вставить текст.", "The clipboard is busy. Couldn't paste the text.";
    autostart_save_error: "Не удалось сохранить настройку автозапуска.", "Couldn't save the startup setting.";
    autostart_enable_error: "Не удалось включить автозапуск TinyASR.", "Couldn't enable TinyASR at Windows startup.";
    recording_menu: "Идёт запись", "Recording";
    start_meeting: "Начать встречу (автосохранение текста)", "Start meeting (autosave text)";
    teams_playback: "Только Teams · без микрофона", "Teams only (no mic)";
    teams_mic: "Teams + микрофон", "Teams + mic";
    meeting_mic: "Все приложения + микрофон", "All apps + mic";
    meeting_playback: "Все приложения · без микрофона", "All apps (no mic)";
    teams_notice: "Только звук приложения Teams. Микрофон выключен.", "Transcribing Teams desktop audio only. Microphone is off.";
    teams_mic_notice: "Звук Teams и микрофон, даже если он выключен в Teams.", "Transcribing Teams desktop audio and your microphone, even when muted in Teams.";
    meeting_active: "Идёт расшифровка встречи", "Transcribing meeting";
    stop_meeting: "Остановить и сохранить расшифровку", "Stop and save transcript";
    open_transcripts: "Открыть папку расшифровок", "Open transcripts folder";
    mic_notice: "Идёт расшифровка всего системного звука и микрофона, даже если микрофон выключен в Teams.", "Transcribing all default playback and your microphone, even when muted in Teams.";
    playback_notice: "Идёт расшифровка всего системного звука. Микрофон не используется.", "Transcribing all default playback. Microphone is off.";
    meeting_error: "Ошибка расшифровки встречи:", "Meeting transcription failed:";
    folder_error: "Не удалось открыть папку расшифровок.", "Couldn't open the transcripts folder.";
    saved: "Расшифровка сохранена:", "Transcript saved:";
    recognizing_menu: "Распознавание…", "Recognizing speech…";
    idle_menu: "Зажми клавишу, чтобы говорить", "Hold the shortcut to dictate";
    auto_language: "Авто", "Auto";
    speech_language: "Язык распознавания", "Recognition language";
    enable_sounds: "Включить сигналы", "Enable sounds";
    sounds: "Звуки", "Sounds";
    ducking: "Приглушать звук при диктовке", "Lower other sounds during dictation";
    windows_startup: "Запускать с Windows", "Start with Windows";
    loopback: "Системный звук", "System audio";
    loopback_enable: "Включить захват системного звука", "Capture system audio";
    exit: "Выход", "Exit";
    binding_hint: "Нажми клавишу, колёсико или боковую кнопку. Esc — отмена.", "Press a key, the mouse wheel, or a side button. Press Esc to cancel.";
    autostart_change_error: "Не удалось изменить автозапуск TinyASR.", "Couldn't change the TinyASR startup setting.";
    interface_language: "Язык интерфейса", "Interface language";
    start_error: "Не удалось запустить TinyASR.", "Couldn't start TinyASR.";
    class_error: "Не удалось зарегистрировать окно TinyASR.", "Couldn't register the TinyASR window.";
    window_error: "Не удалось создать окно TinyASR.", "Couldn't create the TinyASR window.";
    hook_error: "Не удалось подключить горячую клавишу.", "Couldn't set up the global shortcut.";
    tray_error: "Не удалось добавить значок в трей.", "Couldn't add the tray icon.";
    shortcut: "Горячая клавиша", "Shortcut";
    private_conversation: "Конфиденциальная беседа с врачом…", "Private HCP conversation…";
    start_dictation: "Начать диктовку", "Start dictation";
    stop_dictation: "Остановить диктовку", "Stop dictation";
    copy_last: "Копировать последнюю диктовку", "Copy last dictation";
    correct_last: "Исправить диктовку…", "Correct last dictation…";
    setup: "Настройка и микрофон…", "Setup and microphone…";
    vocabulary: "Личный словарь…", "Personal vocabulary…";
    @arrays
    sound_labels: 4,
        ["Войлок", "Дерево", "Резина", "Капля"],
        ["Felt", "Wood", "Rubber", "Drop"];
    balances: 5,
        ["Только микрофон (0%)", "Микрофон 75% / Система 25%", "Микрофон 50% / Система 50%", "Микрофон 25% / Система 75%", "Только системный звук (100%)"],
        ["Microphone only (0%)", "Mic 75% / System 25%", "Mic 50% / System 50%", "Mic 25% / System 75%", "System audio only (100%)"];
}
