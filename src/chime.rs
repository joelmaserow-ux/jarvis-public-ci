//! 1.6.19 (Joel 20 Dec 2026, idea 2): a power-up sound when Jarvis wakes and a power-down when it is
//! dismissed or falls asleep. Our own sounds in the film's style (never the film's audio).
//! Three sets are built in (A sweep, B chime, C hum); ~/.config/jarvis/sound.txt holds "a", "b", "c" or "off".
//! Never plays in tests.

static A_UP: &[u8] = include_bytes!("../assets/sounds/a_up.wav");
static A_DN: &[u8] = include_bytes!("../assets/sounds/a_dn.wav");
static B_UP: &[u8] = include_bytes!("../assets/sounds/b_up.wav");
static B_DN: &[u8] = include_bytes!("../assets/sounds/b_dn.wav");
static C_UP: &[u8] = include_bytes!("../assets/sounds/c_up.wav");
static C_DN: &[u8] = include_bytes!("../assets/sounds/c_dn.wav");

pub const DEFAULT_SET: char = 'b'; // Joel 20 Dec 2026 9:26pm: "I think B is best"

fn chosen() -> Option<char> {
    let home = std::env::var_os("USERPROFILE");
    let pick = home
        .map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("sound.txt"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.trim().to_ascii_lowercase());
    pick_set(pick.as_deref())
}

fn pick_set(text: Option<&str>) -> Option<char> {
    match text {
        Some("off") | Some("none") => None,
        Some("a") => Some('a'),
        Some("b") => Some('b'),
        Some("c") => Some('c'),
        _ => Some(DEFAULT_SET),
    }
}

fn clip(set: char, up: bool) -> &'static [u8] {
    match (set, up) {
        ('b', true) => B_UP,
        ('b', false) => B_DN,
        ('c', true) => C_UP,
        ('c', false) => C_DN,
        (_, true) => A_UP,
        (_, false) => A_DN,
    }
}

/// Wake (true) or dismiss (false). Returns at once; the sound plays on its own.
pub fn play(up: bool) {
    if crate::testhook::enabled() {
        crate::testhook::log_always("chime", if up { "up" } else { "down" });
        return;
    }
    let Some(set) = chosen() else { return };
    play_bytes(clip(set, up));
}

#[cfg(target_os = "windows")]
fn play_bytes(bytes: &'static [u8]) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    // SAFETY: the bytes are a whole WAV file that lives for the program's life; SND_MEMORY reads it in place.
    unsafe {
        PlaySoundW(bytes.as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

#[cfg(not(target_os = "windows"))]
fn play_bytes(_bytes: &'static [u8]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_clip_is_a_wav_and_off_means_silent() {
        for set in ['a', 'b', 'c'] {
            for up in [true, false] {
                assert_eq!(&clip(set, up)[..4], b"RIFF");
            }
        }
        assert_eq!(pick_set(Some("off")), None);
        assert_eq!(pick_set(None), Some(DEFAULT_SET));
        assert_eq!(pick_set(Some("c")), Some('c'));
    }
}
