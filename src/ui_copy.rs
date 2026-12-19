pub const STATUS_READY: &str = "Ready";
pub const STATUS_LISTENING: &str = "Listening";
pub const STATUS_RUNNING: &str = "Working";
pub const STATUS_PAUSED: &str = "Paused. You have control";
pub const STATUS_EDITING: &str = "Type a command...";
pub const STATUS_REVIEWING: &str = "Confirm action?";
pub const STATUS_TERMINATED: &str = "Stopped";
pub const BTN_STOP: &str = "Stop";
pub const BTN_RESUME: &str = "Resume";
pub const BTN_CONFIRM: &str = "Confirm";
pub const BTN_CANCEL: &str = "Cancel";
pub const PLACEHOLDER_INPUT: &str = "Ask Jarvis to do something...";
pub const HINT_DOUBLE_ESC: &str = "Double-Esc to stop";
pub const FMT_AUTO_CANCEL: &str = "Auto-cancels in {}s";
/// Skydive parity #8: send, delete and purchase steps go ahead after a short visible pause unless Stop is tapped.
pub const FMT_AUTO_PROCEED: &str = "Doing it in {}s";
pub const ERR_MISSING_ENV: &str = "Missing environment variable {} for profile '{}'. Set it in your shell or %USERPROFILE%\\.config\\jarvis\\env.";
pub const ERR_DRIFT_CANCELLED: &str = "Screen changed before confirmation. Action cancelled for safety.";
pub const ERR_MCP_BLOCKED: &str = "Action rejected: session is currently {}.";

/// Follow me (Jarvis 1.5.1): on, Jarvis brings its windows to the front and the screen follows it.
/// Off, it works in its own window in the background and leaves the screen to the person.
pub const FOLLOW_ME_LABEL: &str = "Follow me: Jarvis brings its windows to the front";
pub const FOLLOW_ME_ON: &str = "On";
pub const FOLLOW_ME_OFF: &str = "Off";
pub const FOLLOW_ME_MENU_ON: &str = "Follow me: on";
pub const FOLLOW_ME_MENU_OFF: &str = "Follow me: off";
pub const FOLLOW_ME_NOTE_ON: &str = "Follow me is on. Jarvis brings its windows to the front.";
pub const FOLLOW_ME_NOTE_OFF: &str = "Follow me is off. Jarvis works in its own window and leaves your screen alone.";
