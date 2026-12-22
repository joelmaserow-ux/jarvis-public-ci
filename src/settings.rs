//! The person's Jarvis settings (Skydive parity #10): %USERPROFILE%\.config\jarvis\settings.toml
//!
//! ```toml
//! model = "smartest"          # "default" (Claude Haiku) or "smartest" (Claude Sonnet)
//! instructions = "Always reply in British English."   # sent with every task
//! shortcut = "ctrl+space"     # ctrl+space, alt+space, ctrl+shift+space or ctrl+alt+j
//! action_speed = "balanced"   # deliberate, balanced or fast
//! follow_me = true            # true: Jarvis brings its windows to the front; false: it works in the background
//! ```
//! The Settings window writes this file at once; the next task picks it up with no restart.
//! Under the CI test hook the file is only read from JARVIS_TEST_SETTINGS.
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_speed: Option<String>,
    /// Jarvis 1.5.1: true (the default) means Jarvis brings its windows to the front and the screen follows it.
    /// false means it works in its own browser window in the background and does not take over the screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_me: Option<bool>,
    /// Jarvis 1.5.7: false turns the Haiku fast lane off (short one-step commands then use the normal model too).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_lane: Option<bool>,
}

/// The keys that can open Jarvis from any app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    CtrlSpace,
    AltSpace,
    CtrlShiftSpace,
    CtrlAltJ,
}

pub const SHORTCUTS: [Shortcut; 4] = [Shortcut::CtrlSpace, Shortcut::AltSpace, Shortcut::CtrlShiftSpace, Shortcut::CtrlAltJ];

impl Shortcut {
    pub fn label(self) -> &'static str {
        match self {
            Self::CtrlSpace => "Ctrl+Space",
            Self::AltSpace => "Alt+Space",
            Self::CtrlShiftSpace => "Ctrl+Shift+Space",
            Self::CtrlAltJ => "Ctrl+Alt+J",
        }
    }
    /// The word kept in settings.toml.
    pub fn key(self) -> &'static str {
        match self {
            Self::CtrlSpace => "ctrl+space",
            Self::AltSpace => "alt+space",
            Self::CtrlShiftSpace => "ctrl+shift+space",
            Self::CtrlAltJ => "ctrl+alt+j",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        let norm: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        SHORTCUTS.into_iter().find(|s| s.key() == norm)
    }
    /// (ctrl, alt, shift, virtual key code) for RegisterHotKey.
    pub fn parts(self) -> (bool, bool, bool, u32) {
        match self {
            Self::CtrlSpace => (true, false, false, 0x20),
            Self::AltSpace => (false, true, false, 0x20),
            Self::CtrlShiftSpace => (true, false, true, 0x20),
            Self::CtrlAltJ => (true, true, false, 0x4a),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionSpeed {
    Deliberate,
    Balanced,
    Fast,
}

pub const SPEEDS: [ActionSpeed; 3] = [ActionSpeed::Deliberate, ActionSpeed::Balanced, ActionSpeed::Fast];

/// How long Jarvis takes over each physical step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    /// The longest a pointer move takes (shorter moves are quicker; zero means it jumps).
    pub glide: Duration,
    /// Pause after each typed character.
    pub per_char: Duration,
}

impl ActionSpeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Deliberate => "Deliberate",
            Self::Balanced => "Balanced",
            Self::Fast => "Fast",
        }
    }
    pub fn key(self) -> &'static str {
        match self { Self::Deliberate => "deliberate", Self::Balanced => "balanced", Self::Fast => "fast" }
    }
    pub fn parse(text: &str) -> Option<Self> {
        SPEEDS.into_iter().find(|s| s.label().eq_ignore_ascii_case(text.trim()))
    }
    pub fn pace(self) -> Pace {
        let ms = Duration::from_millis;
        match self {
            Self::Deliberate => Pace { glide: ms(450), per_char: ms(45) },
            Self::Balanced => Pace { glide: ms(260), per_char: ms(8) },
            // 1.5.32: Fast still moves like a hand (curved, eased, 40-170 ms by distance), never a teleport (Joel 20 Dec 2026).
            Self::Fast => Pace { glide: ms(170), per_char: ms(0) },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSpeed {
    /// Claude Haiku.
    Default,
    /// Claude Sonnet.
    Smartest,
}

impl ModelSpeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default (Sonnet)",
            Self::Smartest => "Smartest (Opus)",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Smartest => "smartest",
        }
    }
    pub fn cli_model(self) -> &'static str {
        match self {
            Self::Default => "sonnet",
            Self::Smartest => "opus",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "fast" | "faster" | "haiku" | "sonnet" | "default" => Some(Self::Default),
            "fastest" | "smart" | "smartest" | "opus" => Some(Self::Smartest),
            _ => None,
        }
    }
}

pub fn path() -> Option<std::path::PathBuf> {
    if crate::testhook::enabled() {
        return std::env::var_os("JARVIS_TEST_SETTINGS").map(Into::into);
    }
    let home = std::env::var_os("USERPROFILE")?;
    Some(std::path::PathBuf::from(home).join(".config").join("jarvis").join("settings.toml"))
}

pub fn load() -> Settings {
    load_checked().0
}

/// The settings plus a plain note for each thing that had to fall back to its normal value.
pub fn load_checked() -> (Settings, Vec<String>) {
    let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return (Settings::default(), Vec::new());
    };
    check(&text)
}

pub fn check(text: &str) -> (Settings, Vec<String>) {
    let mut notes = Vec::new();
    let Ok(mut s) = toml::from_str::<Settings>(text) else {
        notes.push("Your settings file could not be read, so Jarvis is using its normal settings.".to_string());
        return (Settings::default(), notes);
    };
    if let Some(v) = &s.model
        && ModelSpeed::parse(v).is_none()
    {
        notes.push(format!("The model speed \"{v}\" in your settings file is not one Jarvis knows, so it uses the default."));
        s.model = None;
    }
    if let Some(v) = &s.shortcut
        && Shortcut::parse(v).is_none()
    {
        notes.push(format!("The shortcut \"{v}\" in your settings file is not one Jarvis knows, so it uses Ctrl+Space."));
        s.shortcut = None;
    }
    if let Some(v) = &s.action_speed
        && ActionSpeed::parse(v).is_none()
    {
        notes.push(format!("The action speed \"{v}\" in your settings file is not one Jarvis knows, so it uses Balanced."));
        s.action_speed = None;
    }
    (s, notes)
}

pub fn parse(text: &str) -> Settings {
    check(text).0
}

/// Writes a state file whole or not at all: into a second file, then renamed over the old one, so a crash or a power
/// cut part way never leaves a broken file that would load as empty.
pub fn write_whole(path: &std::path::Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(contents.as_ref())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod write_tests {
    #[test]
    fn a_state_file_is_replaced_not_rewritten_in_place() {
        let dir = std::env::temp_dir().join(format!("jv-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, old) = (dir.join("schedule.json"), dir.join("old-copy"));
        super::write_whole(&path, "first").unwrap();
        std::fs::hard_link(&path, &old).unwrap();
        super::write_whole(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "first", "the old file was never truncated");
        assert!(!dir.join("schedule.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Write the settings file now. Returns a plain message if it cannot be written.
pub fn save(settings: &Settings) -> Result<(), String> {
    let path = path().ok_or_else(|| "Jarvis could not find a place to keep your settings.".to_string())?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = toml::to_string(settings).map_err(|e| e.to_string())?;
    write_whole(&path, text).map_err(|_| "Jarvis could not save your settings file.".to_string())
}

/// Is Follow me on? Read fresh each time so the toggle applies at once.
pub fn follow_me() -> bool {
    load().follow_me()
}

/// Flip Follow me and save. Returns the new value.
pub fn set_follow_me(on: bool) -> Result<bool, String> {
    let mut s = load();
    s.follow_me = Some(on);
    save(&s)?;
    Ok(on)
}

/// The pace for the next physical step. Read fresh each time so a change applies at once.
pub fn pace() -> Pace {
    load().action_speed().pace()
}

impl Settings {
    /// The Claude Code model name for the chosen speed. Unknown words fall back to the default.
    pub fn cli_model(&self) -> Option<&'static str> {
        ModelSpeed::parse(self.model.as_deref()?).map(ModelSpeed::cli_model)
    }

    pub fn model_speed(&self) -> ModelSpeed {
        self.model.as_deref().and_then(ModelSpeed::parse).unwrap_or(ModelSpeed::Default)
    }

    pub fn shortcut(&self) -> Shortcut {
        self.shortcut.as_deref().and_then(Shortcut::parse).unwrap_or(Shortcut::CtrlSpace)
    }

    pub fn action_speed(&self) -> ActionSpeed {
        self.action_speed.as_deref().and_then(ActionSpeed::parse).unwrap_or(ActionSpeed::Balanced)
    }

    pub fn follow_me(&self) -> bool {
        self.follow_me.unwrap_or(true)
    }

    /// Is the Haiku fast lane allowed? On unless the setting says false.
    pub fn fast_lane(&self) -> bool {
        self.fast_lane.unwrap_or(true)
    }

    /// Standing instructions, trimmed and capped so a huge file cannot swamp every turn.
    pub fn instructions(&self) -> Option<String> {
        let text = self.instructions.as_deref()?.trim();
        (!text.is_empty()).then(|| text.chars().take(2000).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_words_map_to_models_and_instructions_are_kept() {
        let s = parse("model = \"Fast\"\ninstructions = \"  Reply in British English. \"\n");
        assert_eq!(s.cli_model(), Some("sonnet"));
        assert_eq!(s.instructions().as_deref(), Some("Reply in British English."));
        assert_eq!(parse("model = \"smartest\"").cli_model(), Some("opus"));
        // Planted: junk or an unknown word changes nothing.
        assert_eq!(parse("model = \"gpt\"").cli_model(), None);
        assert_eq!(parse("not toml at all ===").cli_model(), None);
        assert_eq!(parse("instructions = \"   \"").instructions(), None);
    }

    #[test]
    fn shortcut_and_action_speed_round_trip_through_the_file() {
        let s = Settings {
            model: Some(ModelSpeed::Smartest.key().into()),
            instructions: Some("Be brief.".into()),
            shortcut: Some(Shortcut::CtrlAltJ.key().into()),
            action_speed: Some(ActionSpeed::Fast.key().into()),
            follow_me: Some(false),
            fast_lane: Some(false),
        };
        let text = toml::to_string(&s).unwrap();
        let (back, notes) = check(&text);
        assert_eq!(back, s);
        assert!(notes.is_empty());
        assert_eq!(back.shortcut(), Shortcut::CtrlAltJ);
        assert_eq!(back.action_speed(), ActionSpeed::Fast);
        assert_eq!(back.model_speed(), ModelSpeed::Smartest);
        assert!(!back.follow_me());
        assert!(!back.fast_lane());
        assert!(Settings::default().fast_lane());
        assert!(Settings::default().follow_me(), "Follow me is on unless the person turns it off");
        assert!(ActionSpeed::Fast.pace().glide < ActionSpeed::Deliberate.pace().glide);
        assert!(ActionSpeed::Fast.pace().per_char < ActionSpeed::Deliberate.pace().per_char);
    }

    #[test]
    fn planted_bad_values_fall_back_to_defaults_with_a_plain_note() {
        let (s, notes) = check("shortcut = \"ctrl+banana\"\naction_speed = \"warp\"\nmodel = \"gpt\"\ninstructions = \"Hi\"\n");
        assert_eq!(s.shortcut(), Shortcut::CtrlSpace);
        assert_eq!(s.action_speed(), ActionSpeed::Balanced);
        assert_eq!(s.model_speed(), ModelSpeed::Default);
        assert_eq!(s.instructions().as_deref(), Some("Hi"));
        assert_eq!(notes.len(), 3);
        assert!(notes.iter().all(|n| !n.contains('\u{2014}') && !n.contains('\u{2013}')));
        let (s, notes) = check("shortcut = 5 ===");
        assert_eq!(s, Settings::default());
        assert_eq!(notes.len(), 1);
        assert_eq!(Shortcut::parse("Ctrl + Alt + J"), Some(Shortcut::CtrlAltJ));
        assert_eq!(Shortcut::parse("win+space"), None);
    }
}
