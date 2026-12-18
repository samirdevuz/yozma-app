//! User choices that affect a dictation. Stored by whoever implements `SessionStore`.

use crate::errors::Locale;
use yozma_text::{ApostropheStyle, RussianWords, Script, TextStyle};

/// How long finished dictations stay in the local history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Retention {
    /// Sessions are counted but their text is never written to disk.
    Never,
    Day,
    #[default]
    Month,
    Forever,
}

impl Retention {
    pub fn as_str(self) -> &'static str {
        match self {
            Retention::Never => "never",
            Retention::Day => "day",
            Retention::Month => "month",
            Retention::Forever => "forever",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Retention::Never, Retention::Day, Retention::Month, Retention::Forever].into_iter().find(|retention| retention.as_str() == value)
    }

    pub fn keep_ms(self) -> Option<u64> {
        const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
        match self {
            Retention::Never => Some(0),
            Retention::Day => Some(DAY_MS),
            Retention::Month => Some(30 * DAY_MS),
            Retention::Forever => None,
        }
    }
}

/// Whether the speech model may clean up filler words and false starts.
///
/// Verbatim is the default because Smart silently dropped whole sentences: on a 30 s clip it
/// kept 140 characters where Verbatim kept 465, and it lost over 30% of the words on about one
/// clip in eight. Cleaning up afterwards keeps the original; losing it here cannot be undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SttMode {
    Smart,
    #[default]
    Verbatim,
}

impl SttMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SttMode::Smart => "SMART",
            SttMode::Verbatim => "VERBATIM",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [SttMode::Smart, SttMode::Verbatim].into_iter().find(|mode| mode.as_str() == value)
    }
}

/// Where along its edge the Bar sits, in thousandths of the screen's width: the hand that carried it
/// may have been on another monitor, so pixels would mean nothing here.
pub const BAR_X_MIDDLE: u16 = 500;
pub const BAR_X_MAX: u16 = 1_000;

/// Which edge the Bar sits on. Along it, the person carries the Bar wherever it is out of the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BarPosition {
    #[default]
    Bottom,
    Top,
}

impl BarPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            BarPosition::Bottom => "bottom",
            BarPosition::Top => "top",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [BarPosition::Bottom, BarPosition::Top].into_iter().find(|position| position.as_str() == value)
    }
}

/// How much a dictation is tidied after it is transcribed. `Medium` also asks a model, which takes
/// longer and needs the internet; `Light` is by rule, so it costs nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cleanup {
    None,
    #[default]
    Light,
    Medium,
}

impl Cleanup {
    pub fn as_str(self) -> &'static str {
        match self {
            Cleanup::None => "none",
            Cleanup::Light => "light",
            Cleanup::Medium => "medium",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Cleanup::None, Cleanup::Light, Cleanup::Medium].into_iter().find(|cleanup| cleanup.as_str() == value)
    }
}

/// Which programs get which style. Only a group's name is ever kept, never the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleGroup {
    Personal,
    Work,
    Email,
    Other,
}

// Windows process names, then Android package names (compared in lowercase, so `com.Slack` matches).
const PERSONAL_APPS: &[&str] = &[
    "telegram.exe",
    "whatsapp.exe",
    "discord.exe",
    "viber.exe",
    "signal.exe",
    "messenger.exe",
    "org.telegram.messenger",
    "org.telegram.messenger.web",
    "org.thunderdog.challegram",
    "com.whatsapp",
    "com.discord",
    "com.viber.voip",
    "org.thoughtcrime.securesms",
    "com.facebook.orca",
    "com.instagram.android",
];
const WORK_APPS: &[&str] = &[
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "zoom.exe",
    "skype.exe",
    "com.slack",
    "com.microsoft.teams",
    "us.zoom.videomeetings",
    "com.skype.raider",
    "com.whatsapp.w4b",
];
const EMAIL_APPS: &[&str] = &[
    "outlook.exe",
    "olk.exe",
    "thunderbird.exe",
    "mailspring.exe",
    "com.google.android.gm",
    "com.microsoft.office.outlook",
    "com.samsung.android.email.provider",
    "ru.mail.mailapp",
    "ru.yandex.mail",
];

pub fn style_group(process_name: &str) -> StyleGroup {
    let name = process_name.to_ascii_lowercase();
    let name = name.as_str();
    if PERSONAL_APPS.contains(&name) {
        StyleGroup::Personal
    } else if WORK_APPS.contains(&name) {
        StyleGroup::Work
    } else if EMAIL_APPS.contains(&name) {
        StyleGroup::Email
    } else {
        StyleGroup::Other
    }
}

/// `uz-UZ` alone translated Russian speech into Uzbek, and adding `ru-RU` pushed Uzbek into
/// Cyrillic. This pair kept every language in the words it was spoken in (Phase 0 report).
pub const DEFAULT_LANGUAGE_HINTS: [&str; 2] = ["uz-UZ", "en-US"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub script: Script,
    pub apostrophe: ApostropheStyle,
    pub russian_words: RussianWords,
    pub language_hints: Vec<String>,
    pub stt_mode: SttMode,
    pub locale: Locale,
    pub retention: Retention,
    pub bar_position: BarPosition,
    pub bar_x: u16,
    pub sounds: bool,
    /// Keeps each dictation's audio with its text, for playing back and trying again.
    pub save_audio: bool,
    /// Sends each dictation's audio to the backend for improving the model. Only after a yes in
    /// the Hub that the backend has recorded; off by default.
    pub donate_voice: bool,
    pub style_personal: TextStyle,
    pub style_work: TextStyle,
    pub style_email: TextStyle,
    pub style_other: TextStyle,
    /// What the person wrote for their own style; empty until they write it.
    pub style_own: String,
    pub cleanup: Cleanup,
    pub transforms_enabled: bool,
    /// A transform applied to every dictation; empty for none.
    pub transform_auto: String,
}

/// How long a description of one's own style may be. The backend takes 1 000 characters of
/// instruction, and the words around it need room too.
pub const MAX_OWN_STYLE_CHARS: usize = 500;

impl Settings {
    pub fn style_for(&self, group: StyleGroup) -> TextStyle {
        match group {
            StyleGroup::Personal => self.style_personal,
            StyleGroup::Work => self.style_work,
            StyleGroup::Email => self.style_email,
            StyleGroup::Other => self.style_other,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            script: Script::default(),
            apostrophe: ApostropheStyle::default(),
            russian_words: RussianWords::default(),
            language_hints: DEFAULT_LANGUAGE_HINTS.iter().map(ToString::to_string).collect(),
            stt_mode: SttMode::default(),
            locale: Locale::default(),
            retention: Retention::default(),
            bar_position: BarPosition::default(),
            bar_x: BAR_X_MIDDLE,
            sounds: true,
            // The owner's choice: on, said plainly on the privacy page, off with one switch.
            save_audio: true,
            donate_voice: false,
            // Text comes out as it was said until someone asks for something else.
            style_personal: TextStyle::Formal,
            style_work: TextStyle::Formal,
            style_email: TextStyle::Formal,
            style_other: TextStyle::Formal,
            style_own: String::new(),
            cleanup: Cleanup::default(),
            transforms_enabled: true,
            transform_auto: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hints_never_use_uzbek_alone() {
        assert_eq!(Settings::default().language_hints, ["uz-UZ", "en-US"]);
    }

    #[test]
    fn the_default_mode_keeps_every_word() {
        assert_eq!(Settings::default().stt_mode, SttMode::Verbatim);
        assert_eq!(SttMode::parse("SMART"), Some(SttMode::Smart));
        assert_eq!(SttMode::parse("loud"), None);
    }

    #[test]
    fn each_program_belongs_to_one_style_group_whatever_its_capitals() {
        assert_eq!(style_group("Telegram.EXE"), StyleGroup::Personal);
        assert_eq!(style_group("slack.exe"), StyleGroup::Work);
        assert_eq!(style_group("OUTLOOK.EXE"), StyleGroup::Email);
        assert_eq!(style_group("chrome.exe"), StyleGroup::Other);
    }

    #[test]
    fn android_packages_have_the_same_groups() {
        assert_eq!(style_group("org.telegram.messenger"), StyleGroup::Personal);
        assert_eq!(style_group("com.Slack"), StyleGroup::Work);
        assert_eq!(style_group("com.google.android.gm"), StyleGroup::Email);
        assert_eq!(style_group("com.android.chrome"), StyleGroup::Other);
    }

    #[test]
    fn nothing_is_dressed_up_until_someone_asks_and_cleanup_costs_nothing() {
        let settings = Settings { style_personal: TextStyle::Casual, ..Settings::default() };
        assert_eq!(settings.style_for(StyleGroup::Personal), TextStyle::Casual);
        assert_eq!(settings.style_for(StyleGroup::Email), TextStyle::Formal);
        assert_eq!(Settings::default().style_for(StyleGroup::Personal), TextStyle::Formal);
        assert_eq!(Cleanup::default(), Cleanup::Light, "by rule, so it costs nothing");
    }

    #[test]
    fn retention_round_trips_and_defaults_to_a_month() {
        assert_eq!(Retention::default(), Retention::Month);
        for retention in [Retention::Never, Retention::Day, Retention::Month, Retention::Forever] {
            assert_eq!(Retention::parse(retention.as_str()), Some(retention));
        }
        assert_eq!(Retention::parse("year"), None);
    }
}
