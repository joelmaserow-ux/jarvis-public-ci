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

/// Jarvis 1.5.1 item 10 (Joel 19 Dec 2026 "find any ways to speed this up"): `open_url` takes up to six links
/// separated by spaces, so research across several pages (two recipes) opens every tab at once in one step,
/// with one screenshot after, instead of one open, screenshot and Claude round trip per page.
pub(super) fn urls(target: &str) -> Vec<&str> {
    target.split_whitespace().take(MAX_URLS).collect()
}

const MAX_URLS: usize = 6;

pub(super) async fn launch(intent: &str, target: &str) -> Result<(), ControlError> {
    if intent == "open_url" && urls(target).len() > 1 {
        let links = urls(target);
        for link in &links {
            check(intent, link)?;
        }
        #[cfg(target_os = "windows")]
        if let Some(chrome) = chrome_path() {
            // One Chrome launch with every link: Chrome opens each as a new tab, in parallel.
            let mut command = Command::new(chrome);
            command.args(chrome_profile_args()).args(&links);
            return spawn_launcher(intent, command).await;
        }
        for link in links {
            Box::pin(launch(intent, link)).await?;
        }
        return Ok(());
    }
    spawn_launcher(intent, launcher(intent, target)?).await
}

async fn spawn_launcher(intent: &str, mut command: Command) -> Result<(), ControlError> {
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
    check(intent, target)?;
    #[cfg(target_os = "windows")]
    {
        build(intent, target)
    }
    #[cfg(not(target_os = "windows"))]
    Err(DesktopError::Unavailable(format!("Unsupported intent: {intent}")).into())
}

fn check(intent: &str, target: &str) -> Result<(), ControlError> {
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
    Ok(())
}

#[cfg(target_os = "windows")]
fn build(intent: &str, target: &str) -> Result<Command, ControlError> {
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
            command.args(chrome_profile_args()).arg(target);
        } else {
            command = Command::new("explorer.exe");
            if intent == "launch_app" {
                // Jarvis 1.5.32 (Joel 20 Dec 2026 11:29am: "open WhatsApp ... went to the website not the app"): a plain
                // name ("WhatsApp") is looked up in the installed apps; explorer's shell:AppsFolder\<name> needs an
                // AppID, so it failed silently and Claude fell back to the website. No installed app = a clear error.
                let Some((_, open)) = crate::commands::launcher::resolve(target, false, true) else {
                    return Err(ControlError::InvalidRequest(format!(
                        "No installed app called '{target}'; use open_url for its website"
                    )));
                };
                command.arg(open);
            } else {
                command.arg(target);
            }
        }
        Ok(command)
    }
}

/// Jarvis 1.5.1: links open in the Chrome the person is using. Chrome started with its own profile folder
/// (`--user-data-dir`, e.g. a second profile, or the Suite K test Chrome on C:\chrome-k) is a separate browser:
/// a plain `chrome.exe <url>` opened a different, default-profile Chrome the person (and the test) never saw.
/// `JARVIS_CHROME_USER_DATA_DIR` names that folder; unset = Chrome's default profile, as before.
#[cfg(target_os = "windows")]
fn chrome_profile_args() -> Vec<String> {
    std::env::var("JARVIS_CHROME_USER_DATA_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty() && !dir.contains(char::is_control))
        .map(|dir| vec![format!("--user-data-dir={dir}")])
        .unwrap_or_default()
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

    #[test]
    fn several_links_open_in_one_step_and_each_is_checked() {
        // 1.5.1 item 10: two recipes open as two tabs in one open_url.
        let both = "https://www.google.com/search?q=chocolate+cake+recipe https://www.google.com/search?q=cookie+recipe";
        assert_eq!(urls(both).len(), 2);
        assert_eq!(urls(&"https://a.com ".repeat(9)).len(), 6);
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        // One bad link in the list refuses the whole step before anything opens.
        assert!(matches!(
            rt.block_on(launch("open_url", "https://a.com file:///etc/passwd")),
            Err(ControlError::InvalidRequest(_))
        ));
    }
}
