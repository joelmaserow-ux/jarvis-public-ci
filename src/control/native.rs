//! Fixed native launchers only. Never pass model text to a command interpreter
//! or let a child inherit the MCP transport.
use std::process::Stdio;

use tokio::process::Command;
use url::Url;

use super::*;

pub(super) fn focused(observation: &Observation, target: &str) -> bool {
    observation.active_window.as_ref().is_some_and(|window| {
        !target.is_empty()
            && (window.id == target
                || window.title.eq_ignore_ascii_case(target)
                || window
                    .app
                    .as_deref()
                    .is_some_and(|app| app.eq_ignore_ascii_case(target)))
    })
}

pub(super) async fn launch(intent: &str, target: &str) -> Result<(), ControlError> {
    let mut command = launcher(intent, target)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| DesktopError::Unavailable(err.to_string()))?;
    // Real-Claude CI test 18 Dec 2026 (run 50268439235): open_url started chrome.exe while no Chrome on that
    // profile was running, so the launcher BECAME the browser and never exited; waiting for its exit hung the
    // task until the model deadline (60 s) and Jarvis paused with nothing done. A launcher that is still running
    // after a moment has launched: only a quick failing exit is an error.
    match tokio::time::timeout(std::time::Duration::from_millis(1500), child.wait()).await {
        Ok(Ok(status)) if !status.success() && intent == "focus_window" => {
            Err(DesktopError::Backend(format!("{intent} failed: {status}")).into())
        }
        Ok(Ok(status)) if !status.success() && intent != "launch_app" && intent != "open_url" => {
            Err(DesktopError::Backend(format!("{intent} failed: {status}")).into())
        }
        Ok(Err(err)) => Err(DesktopError::Unavailable(err.to_string()).into()),
        _ => Ok(()),
    }
}

fn launcher(intent: &str, target: &str) -> Result<Command, ControlError> {
    if target.trim().is_empty() || target.starts_with('-') || target.contains(char::is_control) {
        return Err(ControlError::InvalidRequest("Invalid native target".into()));
    }
    if intent == "open_url"
        && !Url::parse(target)
            .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.has_host())
    {
        return Err(ControlError::InvalidRequest(
            "Expected an HTTP or HTTPS URL".into(),
        ));
    }
    if intent == "launch_app" && target.contains(['/', '\\']) {
        return Err(ControlError::InvalidRequest(
            "Expected an application name".into(),
        ));
    }
    #[cfg(target_os = "windows")]
    {
        let mut command;
        if intent == "focus_window" {
            command = Command::new("powershell.exe");
            command.env("JARVIS_FOCUS", target)
                .args(["-NoProfile", "-NonInteractive", "-Command",
                    "if (!(New-Object -ComObject WScript.Shell).AppActivate($env:JARVIS_FOCUS)) { exit 1 }"]);
        } else if let Some(chrome) = (intent == "open_url").then(chrome_path).flatten() {
            // Joel 18 Dec 2026: "go to Instagram" worked in Chrome, then Jarvis opened it again in Edge, his
            // Windows default. Links open in Chrome when it is installed, as a new tab of the Chrome he uses.
            command = Command::new(chrome);
            command.arg(target);
        } else {
            command = Command::new("explorer.exe");
            if intent == "launch_app" {
                command.arg(format!("shell:AppsFolder\\{target}"));
            } else {
                command.arg(target);
            }
        }
        Ok(command)
    }
    #[cfg(not(target_os = "windows"))]
    Err(DesktopError::Unavailable(format!("Unsupported intent: {intent}")).into())
}

#[cfg(target_os = "windows")]
fn chrome_path() -> Option<std::path::PathBuf> {
    let tail = r"Google\Chrome\Application\chrome.exe";
    ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|var| std::env::var_os(var))
        .map(|root| std::path::PathBuf::from(root).join(tail))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_targets_are_rejected_before_creating_a_native_command() {
        for (intent, target) in [
            ("open_url", "file:///tmp/document"),
            ("open_url", "text without a scheme"),
            ("launch_app", "/tmp/program"),
            ("launch_app", "-h"),
            ("focus_window", "  "),
            ("focus_window", "foo\nbar"),
        ] {
            assert!(matches!(
                launcher(intent, target),
                Err(ControlError::InvalidRequest(_))
            ));
        }
    }
}
