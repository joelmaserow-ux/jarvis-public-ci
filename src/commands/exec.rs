//! Runs a `Fast` command on the desktop. The guard checks the front window before every action.

use std::time::Duration;

use super::{Fast, FastAction, guard, guard::Verdict, launcher};
use tokio_util::sync::CancellationToken;

use crate::desktop::{CaptureRequest, DesktopBackend, NormPoint, Primitive};

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The guard stopped it; the text says why. Not handed to Claude.
    Blocked(String),
    /// A strict launch found no matching app: hand the sentence to Claude instead.
    NoSuchApp(String),
    Failed(String),
}

/// Key names the router uses that the desktop backends spell differently.
pub fn backend_key(name: &str) -> &str {
    match name {
        "plus" => "=",
        "minus" => "-",
        other => other,
    }
}

pub async fn run(desktop: &dyn DesktopBackend, fast: &Fast) -> Outcome {
    for action in &fast.actions {
        // One small observation per action: it names the front window for the guard and gives
        // `apply` the observation id it needs. The frame itself is not used.
        let observation = match desktop
            .observe(CaptureRequest { monitor_id: None, max_size: Some((64, 64)) })
            .await
        {
            Ok(o) => o,
            Err(e) => return Outcome::Failed(e.to_string()),
        };
        let title = observation
            .active_window
            .as_ref()
            .map(|w| w.title.clone())
            .unwrap_or_default();
        match guard::check(action, &title) {
            Verdict::Ok => {}
            Verdict::Refuse(why) | Verdict::Halt(why) => return Outcome::Blocked(why),
        }
        let result = match action {
            FastAction::Key { keys, repeat } => {
                let chord: Vec<String> = keys.split('+').map(|k| backend_key(k).to_string()).collect();
                let mut result = Ok(());
                for _ in 0..*repeat {
                    if let Err(e) = desktop
                        .apply(
                            observation.observation_id,
                            Primitive::Key { chord: chord.clone() },
                            CancellationToken::new(),
                        )
                        .await
                    {
                        result = Err(e.to_string());
                        break;
                    }
                    // FIX-CLASS fast-keys-outrun-focus (1.6.8, K9 1.6.2/1.6.7): Ctrl+F's find bar and a tab switch
                    // need time to take focus; typing 50 ms after Ctrl+F missed the find bar on one tab and the recipe
                    // stayed unscrolled. OWNER: commands/exec.rs TEST: cargo test --lib settle_after_
                    tokio::time::sleep(Duration::from_millis(settle_after(keys))).await;
                }
                result
            }
            FastAction::Scroll { up, amount } => desktop
                .apply(
                    observation.observation_id,
                    Primitive::Scroll {
                        target: NormPoint { x: 0.5, y: 0.5 },
                        delta: *amount as i32 * if *up { 1 } else { -1 },
                    },
                    CancellationToken::new(),
                )
                .await
                .map(drop)
                .map_err(|e| e.to_string()),
            FastAction::Type(text) => desktop
                .apply(
                    observation.observation_id,
                    Primitive::Text(text.clone()),
                    CancellationToken::new(),
                )
                .await
                .map(drop)
                .map_err(|e| e.to_string()),
            FastAction::Launch { name, strict } => {
                let name = name.clone();
                match tokio::task::spawn_blocking(move || launch(&name)).await {
                    Ok(Ok(_)) => Ok(()),
                    Ok(Err(e)) if *strict => return Outcome::NoSuchApp(e),
                    Ok(Err(e)) => Err(e),
                    Err(e) => Err(e.to_string()),
                }
            }
        };
        if let Err(e) = result {
            return Outcome::Failed(e);
        }
    }
    Outcome::Done
}

#[cfg(target_os = "windows")]
fn launch(name: &str) -> Result<String, String> {
    launcher::launch(name)
}

#[cfg(not(target_os = "windows"))]
fn launch(name: &str) -> Result<String, String> {
    let _ = launcher::best_match;
    Err(format!("launching '{name}' is Windows only"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keys_map_to_the_backend_spelling() {
        assert_eq!(backend_key("plus"), "=");
        assert_eq!(backend_key("minus"), "-");
        assert_eq!(backend_key("ctrl"), "ctrl");
    }
}

/// How long to wait after a key chord before the next action: focus-moving chords get time to land.
pub(crate) fn settle_after(keys: &str) -> u64 {
    match keys.to_ascii_lowercase().as_str() {
        "ctrl+f" | "ctrl+l" | "ctrl+t" => 250,
        "ctrl+tab" | "ctrl+shift+tab" | "ctrl+pageup" | "ctrl+pagedown" | "enter" => 200,
        _ => 30,
    }
}

#[cfg(test)]
mod settle_tests {
    use super::settle_after;
    #[test]
    fn settle_after_find_and_tab_switch_wait_for_focus() {
        assert!(settle_after("ctrl+f") >= 200);
        assert!(settle_after("ctrl+shift+tab") >= 150);
        assert_eq!(settle_after("ctrl+w"), 30);
    }
}
