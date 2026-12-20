//! A2188 (Joel 19 Dec 2026, Jarvis 1.5.23): Windows' own list of on-screen items (UI Automation), sent to Claude as
//! words next to the screenshot, so a button is clicked from its real name and position instead of being guessed
//! from pixels. Windows only; on any trouble (slow, empty, error) nothing is added and the screenshot works as before.
//! FIX-CLASS uia-items-block-the-turn: reading runs beside the picture encode and gives up after UIA_BUDGET_MS, so a
//! slow or empty reading never delays or breaks a turn. OWNER: desktop/uia.rs TEST: cargo test --lib uia_

use super::{Rect, WindowInfo};

/// Longest a reading may add to a turn.
pub const UIA_BUDGET_MS: u64 = 900;
const MAX_ITEMS: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct UiaItem {
    pub kind: String,
    pub name: String,
    /// Centre of the item as a fraction of the window it sits in.
    pub fx: f64,
    pub fy: f64,
}

/// Parse the helper's tab-separated lines: kind, name, centre x fraction, centre y fraction (within the window).
pub fn parse(out: &str) -> Vec<UiaItem> {
    let mut items = Vec::new();
    for line in out.lines() {
        let mut p = line.trim_end_matches('\r').split('\t');
        let (Some(kind), Some(name), Some(fx), Some(fy)) = (p.next(), p.next(), p.next(), p.next()) else { continue };
        let (Ok(fx), Ok(fy)) = (fx.trim().parse::<f64>(), fy.trim().parse::<f64>()) else { continue };
        let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        if name.trim().is_empty() || !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
            continue;
        }
        items.push(UiaItem { kind: kind.trim().to_string(), name: name.trim().to_string(), fx, fy });
        if items.len() >= MAX_ITEMS {
            break;
        }
    }
    items
}

/// Words for Claude: each item with its click point as a fraction of the SCREEN (the same units the tools take).
pub fn note(items: &[UiaItem], window: &Rect, screen: &Rect) -> Option<String> {
    if items.is_empty() || screen.width == 0 || screen.height == 0 {
        return None;
    }
    let mut lines = Vec::new();
    for i in items {
        let x = (window.x as f64 + i.fx * window.width as f64 - screen.x as f64) / screen.width as f64;
        let y = (window.y as f64 + i.fy * window.height as f64 - screen.y as f64) / screen.height as f64;
        if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
            lines.push(format!("- {} \"{}\" at x={:.3}, y={:.3}", i.kind, i.name, x, y));
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "On-screen items listed by Windows itself (name, kind, click point as screen fractions). Click these by their point; the screenshot is the check, and use it for anything not listed:\n{}",
        lines.join("\n")
    ))
}

/// FIX-CLASS uia-reader-breaks-browser-tasks (1.5.25 rollback, K1/K2/K9 all in Chrome): a UI Automation client that stays
/// connected keeps Chrome/Edge in full accessibility mode, which stalled page scroll and drawing in the Windows round.
/// So a browser in front is never read (the screenshot already shows a page well), and the warm helper is dropped after
/// UIA_IDLE_SECS without a turn so no browser stays in that mode. OWNER: desktop/uia.rs TEST: cargo test --lib uia_
pub const UIA_IDLE_SECS: u64 = 12;

pub fn is_browser(window: &WindowInfo) -> bool {
    let hay = format!("{} {}", window.app.as_deref().unwrap_or(""), window.title).to_lowercase();
    ["chrome", "msedge", "edge", "firefox", "brave", "opera", "vivaldi", "chromium", "arc.exe"].iter().any(|b| hay.contains(b))
}

/// One PowerShell kept running with the UI Automation library already loaded (cold start alone is over a second on a
/// busy PC, so starting one per turn would cost more than it saves). It reads one window handle per line and answers
/// with the item lines, then END.
#[cfg(target_os = "windows")]
struct Helper {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    out: tokio::io::BufReader<tokio::process::ChildStdout>,
    ready: bool,
    last_used: std::time::Instant,
}

#[cfg(target_os = "windows")]
static HELPER: tokio::sync::Mutex<Option<Helper>> = tokio::sync::Mutex::const_new(None);

#[cfg(target_os = "windows")]
fn start_helper() -> Option<Helper> {
    use std::process::Stdio;
    let units: Vec<u8> = SCRIPT.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, units);
    let mut command = tokio::process::Command::new("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    let mut child = command.spawn().ok()?;
    let stdin = child.stdin.take()?;
    let out = tokio::io::BufReader::new(child.stdout.take()?);
    tokio::spawn(async {
        // Reaper: no turn for UIA_IDLE_SECS closes the helper (and with it any browser accessibility mode).
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            let mut g = HELPER.lock().await;
            match g.as_ref() {
                None => return,
                Some(h) if h.last_used.elapsed() >= std::time::Duration::from_secs(UIA_IDLE_SECS) => {
                    *g = None; // kill_on_drop
                    return;
                }
                _ => {}
            }
        }
    });
    Some(Helper { child, stdin, out, ready: false, last_used: std::time::Instant::now() })
}

/// Read the front window's items. None when Windows gives nothing in time (the first turns while the helper warms up,
/// a slow window, any error): the screenshot then works exactly as before.
#[cfg(target_os = "windows")]
pub async fn read(window: &WindowInfo, screen: &Rect) -> Option<String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    if std::env::var("JARVIS_NO_UIA").map(|v| v.trim() == "1").unwrap_or(false) {
        return None;
    }
    if is_browser(window) {
        return None;
    }
    let (win, hwnd) = (window.bounds?, window.id.trim_start_matches("0x").to_string());
    if hwnd.is_empty() || !hwnd.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    // A reading already running (a second turn right behind) is not queued: skip.
    let mut guard = HELPER.try_lock().ok()?;
    let started = std::time::Instant::now();
    if guard.is_none() {
        *guard = start_helper();
    }
    let budget = std::time::Duration::from_millis(UIA_BUDGET_MS);
    let helper = guard.as_mut()?;
    helper.last_used = std::time::Instant::now();
    let mut text = String::new();
    // Warm-up: wait for READY inside the budget, but never kill a helper that is merely still loading.
    if !helper.ready {
        let mut line = String::new();
        match tokio::time::timeout(budget, helper.out.read_line(&mut line)).await {
            Ok(Ok(n)) if n > 0 && line.trim() == "READY" => helper.ready = true,
            Ok(_) => {
                *guard = None;
                return None;
            }
            Err(_) => {
                crate::testhook::log_always("uia_items", "helper still warming up, no list this turn");
                return None;
            }
        }
    }
    let remaining = budget.saturating_sub(started.elapsed()).max(std::time::Duration::from_millis(400));
    let asked = helper.stdin.write_all(format!("{hwnd}\n").as_bytes()).await.is_ok() && helper.stdin.flush().await.is_ok();
    let done = asked
        && tokio::time::timeout(remaining, async {
            loop {
                let mut line = String::new();
                match helper.out.read_line(&mut line).await {
                    Ok(n) if n > 0 => {
                        if line.trim_end() == "END" {
                            return true;
                        }
                        text.push_str(&line);
                    }
                    _ => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
    let ms = started.elapsed().as_millis();
    if !done {
        // Out of step with the helper (slow or dead): drop it; the next turn starts a fresh one.
        let _ = helper.child.start_kill();
        *guard = None;
        crate::testhook::log_always("uia_items", format!("none in {ms} ms (timeout or error)"));
        return None;
    }
    let items = parse(&text);
    crate::testhook::log_always("uia_items", format!("{} items in {ms} ms", items.len()));
    note(&items, &win, screen)
}

#[cfg(not(target_os = "windows"))]
pub async fn read(_window: &WindowInfo, _screen: &Rect) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
const SCRIPT: &str = r#"
[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
$ae=[System.Windows.Automation.AutomationElement]
$ct=[System.Windows.Automation.ControlType]
$kinds=@($ct::Button,$ct::Edit,$ct::Hyperlink,$ct::MenuItem,$ct::TabItem,$ct::CheckBox,$ct::RadioButton,$ct::ComboBox,$ct::ListItem,$ct::SplitButton)
$any=New-Object 'System.Windows.Automation.Condition[]' $kinds.Count
for($i=0;$i -lt $kinds.Count;$i++){$any[$i]=New-Object System.Windows.Automation.PropertyCondition($ae::ControlTypeProperty,$kinds[$i])}
$cond=New-Object System.Windows.Automation.AndCondition((New-Object System.Windows.Automation.OrCondition($any)),(New-Object System.Windows.Automation.PropertyCondition($ae::IsOffscreenProperty,$false)))
$inv=[Globalization.CultureInfo]::InvariantCulture
"READY"
while(($h=[Console]::In.ReadLine()) -ne $null){
  try{
    $w=$ae::FromHandle([IntPtr][Convert]::ToInt64($h.Trim(),16))
    $wr=$w.Current.BoundingRectangle
    if($wr.Width -gt 0 -and $wr.Height -gt 0){
      $n=0
      foreach($e in $w.FindAll([System.Windows.Automation.TreeScope]::Descendants,$cond)){
        $name=$e.Current.Name; if([string]::IsNullOrWhiteSpace($name)){continue}
        $r=$e.Current.BoundingRectangle; if($r.Width -le 0 -or $r.Height -le 0){continue}
        $fx=(($r.X+$r.Width/2)-$wr.X)/$wr.Width; $fy=(($r.Y+$r.Height/2)-$wr.Y)/$wr.Height
        $k=$e.Current.ControlType.ProgrammaticName -replace '^ControlType\.',''
        $name=($name -replace '[\t\r\n]',' ')
        "{0}`t{1}`t{2}`t{3}" -f $k,$name,$fx.ToString('F4',$inv),$fy.ToString('F4',$inv)
        $n++; if($n -ge 60){break}
      }
    }
  }catch{}
  "END"
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, width: w, height: h }
    }

    #[test]
    fn uia_parse_keeps_good_lines_and_drops_bad_ones() {
        let out = "Button\tSave\t0.5000\t0.2500\r\nEdit\t\t0.1\t0.1\nBad line\nLink\tOut\t1.5\t0.1\nHyperlink\tCake recipe\t0.2\t0.9\n";
        let items = parse(out);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "Save");
        assert_eq!(items[1].kind, "Hyperlink");
    }

    #[test]
    fn uia_note_maps_window_fractions_to_screen_fractions() {
        let items = vec![UiaItem { kind: "Button".into(), name: "Save".into(), fx: 0.5, fy: 0.5 }];
        // Window is the right half of a 2000x1000 screen: its centre is x=0.75, y=0.5 of the screen.
        let text = note(&items, &r(1000, 0, 1000, 1000), &r(0, 0, 2000, 1000)).unwrap();
        assert!(text.contains("Button \"Save\" at x=0.750, y=0.500"), "{text}");
    }

    #[test]
    fn uia_note_is_none_when_nothing_to_say_or_item_is_off_screen() {
        assert!(note(&[], &r(0, 0, 10, 10), &r(0, 0, 10, 10)).is_none());
        let items = vec![UiaItem { kind: "Button".into(), name: "Far".into(), fx: 0.9, fy: 0.5 }];
        assert!(note(&items, &r(1900, 0, 1000, 100), &r(0, 0, 2000, 1000)).is_none());
    }

    #[test]
    fn uia_browsers_are_never_read() {
        let w = |app: &str, title: &str| WindowInfo { id: "0x1".into(), title: title.into(), app: Some(app.into()), bounds: None };
        assert!(is_browser(&w("chrome.exe", "Cake - Google Chrome")));
        assert!(is_browser(&w("", "Recipe - Microsoft Edge")));
        assert!(!is_browser(&w("notepad.exe", "Untitled - Notepad")));
    }

    #[test]
    fn uia_parse_caps_the_list() {
        let out: String = (0..200).map(|i| format!("Button\tB{i}\t0.5\t0.5\n")).collect();
        assert_eq!(parse(&out).len(), MAX_ITEMS);
    }
}
