// A Windows user double-clicks jarvis.exe: no console window behind the pill. `--version`, `doctor` and the
// CI self-tests still print, because `attach_parent_console` connects to the console that started us.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use jarvis::{
    audio,
    control::{self, ControlHandle},
    desktop::{self, DesktopBackend},
    models::{
        ModelBundle,
        routing::{self, RoutingConfig},
    },
    overlay::{self, Overlay},
};
use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};

mod doctor;
mod interactive;
mod selfupdate;
#[cfg(target_os = "windows")]
mod voice_app;

type Error = Box<dyn std::error::Error + Send + Sync>;

#[derive(Parser)]
#[command(version, about = "Control your Windows desktop with text or voice.")]
struct Cli {
    /// Load model routes and profiles from a TOML file.
    #[arg(long, global = true, value_name = "TOML")]
    config: Option<PathBuf>,

    /// Distance in pixels from the top of the display to the HUD pill.
    #[arg(long, global = true, value_name = "PX", default_value_t = overlay::DEFAULT_TOP_OFFSET)]
    hud_top_offset: u32,

    /// 1.6.16: start asleep (hidden) until Ctrl+Shift+Space; what the Windows login start uses.
    #[arg(long, global = true, hide = true)]
    background: bool,

    /// Without a subcommand, Jarvis starts the voice pill (what a double-click does).
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start an interactive session. Type quit or press Escape twice to stop.
    ///
    /// Needs Claude Code installed and signed in (your own Claude subscription, no API key).
    /// Claude receives your commands and screen captures.
    Run {
        /// Start with this command.
        #[arg(long, value_name = "TEXT")]
        prompt: Option<String>,
        /// Disable microphone input and audio playback.
        #[arg(long)]
        text_only: bool,
        /// Hide the HUD.
        #[arg(long)]
        headless: bool,
    },
    /// Transcribe a WAV file with the local speech model and print the text (CI self-test).
    #[command(hide = true)]
    Transcribe {
        wav: PathBuf,
        /// ggml model file. Defaults to the one next to the exe.
        #[arg(long)]
        model: Option<PathBuf>,
        /// 1.6.46: read it with the quick reader (Parakeet) instead of the accurate model.
        #[arg(long)]
        quick: bool,
        /// Fail unless the transcript contains this text (case and punctuation ignored).
        #[arg(long)]
        expect: Option<String>,
        /// Fail unless the transcript is a dismiss phrase.
        #[arg(long)]
        expect_dismiss: bool,
    },
    /// Check the desktop, audio and model configuration.
    Doctor {
        /// Print one JSON report with checks and suggested fixes.
        #[arg(long)]
        json: bool,
    },
    /// Check the update feed once now and print what it finds (downloads and stages, never installs).
    CheckUpdate,
    /// Run by the old exe after an update: start the new Jarvis, roll back if it does not stay up.
    #[command(hide = true)]
    UpdateWatch {
        #[arg(long)]
        pid: u32,
        #[arg(long)]
        version: String,
        #[arg(long)]
        dir: PathBuf,
    },
}

impl Cli {
    fn routes(&self) -> Result<RoutingConfig, Error> {
        let text_only = matches!(
            self.command,
            Some(Command::Run {
                text_only: true,
                ..
            })
        );
        let mut config = match &self.config {
            Some(file) => RoutingConfig::from_file(file)?,
            None => RoutingConfig::interactive(text_only),
        };
        if text_only {
            config.routing.speech = "disabled".into();
        }
        Ok(config)
    }
}

struct Session {
    control: ControlHandle,
    overlay: Arc<dyn Overlay>,
    /// Taken before the control owner subscribes, so shortcut presses made during start-up reach the voice app.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    overlay_events: OverlayEvents,
}

type OverlayEvents = futures::stream::BoxStream<'static, Result<overlay::OverlayEvent, overlay::OverlayError>>;

async fn session(
    desktop: Arc<dyn DesktopBackend>,
    models: ModelBundle,
    headless: bool,
    sound: bool,
    hud_top_offset: u32,
) -> Result<Session, Error> {
    let overlay: Arc<dyn Overlay> = if headless {
        Arc::new(overlay::NoopOverlay)
    } else {
        overlay::platform_overlay_with_top_offset(hud_top_offset)?
    };
    let audio =
        if sound && (models.capabilities.speech_input || models.capabilities.brain_audio_output) {
            Some(audio::platform_audio()?)
        } else {
            None
        };
    // The first subscriber gets the presses kept from before anyone listened.
    let overlay_events = overlay.events();
    let control =
        control::start_control(Default::default(), desktop, overlay.clone(), audio, models).await?;
    Ok(Session { control, overlay, overlay_events })
}

/// `jarvis transcribe`: one WAV file through the same whisper engine the pill uses.
#[cfg(target_os = "windows")]
fn transcribe(
    wav: PathBuf,
    model: Option<PathBuf>,
    quick: bool,
    expect: Option<String>,
    expect_dismiss: bool,
) -> Result<(), Error> {
    use jarvis::voice::{model, phrase, wav as wavfile};
    let exe = std::env::current_exe()?;
    let model = model
        .or_else(|| model::find_model(exe.parent()?, None, |p| p.is_file()))
        .ok_or("no speech model found next to jarvis.exe")?;
    let samples = wavfile::parse_16k_mono(&std::fs::read(&wav)?)?;
    let text = if quick { jarvis::voice::engine::quick_samples(&model, &samples)? } else { jarvis::voice::engine::transcribe_samples(&model, &samples)? };
    println!("{text}");
    if let Some(expect) = expect
        && !phrase::norm(&text).contains(&phrase::norm(&expect))
    {
        return Err(format!("expected the transcript to contain {expect:?}").into());
    }
    if expect_dismiss && !phrase::is_dismiss(&text) {
        return Err("expected a dismiss phrase".into());
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn transcribe(_: PathBuf, _: Option<PathBuf>, _: bool, _: Option<String>, _: bool) -> Result<(), Error> {
    Err("Local speech is Windows only".into())
}

async fn execute(mut cli: Cli) -> Result<(), Error> {
    let command = cli.command.take().unwrap_or(Command::Run { prompt: None, text_only: false, headless: false });
    if let Command::Doctor { json } = command {
        return doctor::run(cli.routes(), json, cli.hud_top_offset).await;
    }
    if let Command::Transcribe { wav, model, quick, expect, expect_dismiss } = command {
        return transcribe(wav, model, quick, expect, expect_dismiss);
    }
    if let Command::UpdateWatch { pid, version, dir } = command {
        return Ok(selfupdate::watch(pid, &version, &dir)?);
    }
    if let Command::CheckUpdate = command {
        let dir = selfupdate::install_dir().ok_or("no install folder")?;
        match selfupdate::check_once(&dir).await? {
            Some(s) => println!("update {} downloaded and checked in {}", s.version, s.dir.display()),
            None => println!("Jarvis {} is up to date", selfupdate::current_version()),
        }
        return Ok(());
    }
    cli.command = Some(command);
    let config = cli.routes()?;
    let models = routing::build_models(&config)?;
    let desktop = desktop::platform_desktop()?;
    let hud_top_offset = cli.hud_top_offset;
    // 1.6.16: a login start (--background), or an update while asleep, starts hidden; the pill never flashes up.
    let background = cli.background || std::env::var_os(selfupdate::START_ASLEEP_ENV).is_some();
    #[cfg(target_os = "windows")]
    if background {
        jarvis::overlay::START_ASLEEP.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    match cli.command.take().unwrap() {
        Command::Run {
            prompt,
            text_only,
            headless,
        } => {
            if config.routing.brain == "disabled" {
                eprintln!("Claude Code was not found. Install it, run `claude` once and sign in. Instant commands still work.");
            }
            #[cfg(target_os = "windows")]
            let voice_desktop = desktop.clone();
            let Session { control, overlay, overlay_events } =
                session(desktop, models, headless, !text_only, hud_top_offset).await?;
            #[cfg(target_os = "windows")]
            let result = if !text_only && !headless {
                voice_app::run(&control, voice_app::VoiceApp::new(overlay, voice_desktop)?, overlay_events, prompt, background).await
            } else {
                drop(overlay_events);
                interactive::run(&control, prompt).await
            };
            #[cfg(not(target_os = "windows"))]
            let result = {
                let _ = (overlay, overlay_events, background);
                interactive::run(&control, prompt).await
            };
            control.stop().await?;
            result?;
        }
        Command::Doctor { .. } | Command::Transcribe { .. } | Command::UpdateWatch { .. } | Command::CheckUpdate => {
            unreachable!()
        }
    }
    Ok(())
}

fn dispatch(cli: Cli) -> Result<(), Error> {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .without_time()
                .with_filter(tracing_subscriber::filter::filter_fn(|meta| {
                    meta.target().starts_with("jarvis")
                })),
        )
        .init();
    tokio::runtime::Runtime::new()?.block_on(execute(cli))
}

/// A windows-subsystem exe has no console of its own. When started from a terminal (or CI), print there.
#[cfg(target_os = "windows")]
fn attach_parent_console() {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            Storage::FileSystem::CreateFileW,
            System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle},
        },
        core::w,
    };
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            // Started by a double-click or the launcher: no console, so every warning used to vanish. Write
            // them to jarvis.log next to the exe instead (Joel 18 Dec 2026: it failed and said nothing).
            log_to_file();
            return;
        }
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let current = GetStdHandle(which);
            if current.is_null() || current == INVALID_HANDLE_VALUE {
                // GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_EXISTING
                let console = CreateFileW(w!("CONOUT$"), 0xC000_0000, 3, null(), 3, 0, null_mut());
                if console != INVALID_HANDLE_VALUE {
                    SetStdHandle(which, console);
                }
            }
        }
    }
}

fn main() -> ExitCode {
    #[cfg(target_os = "windows")]
    attach_parent_console();
    let cli = Cli::parse();
    // 1.5.6: the real program waits for the screen to settle after an action; library tests keep the plain capture.
    jarvis::desktop::stream::enable_settle();
    jarvis::desktop::stream::enable_batch();
    jarvis::desktop::capture_thread::enable();
    // Joel 18 Dec 2026: a second copy (run.cmd started again) could not get Ctrl+Space and sat on top of the
    // first. One pill only: the newest start closes every other copy and takes over.
    #[cfg(target_os = "windows")]
    if cli.command.is_none() {
        single_instance::take_over();
    }
    match dispatch(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Jarvis: {e}");
            // No console on a double-click start: leave the reason where a person can find it.
            #[cfg(target_os = "windows")]
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::fs::write(exe.with_file_name("jarvis-error.txt"), format!("Jarvis: {e}\n"));
            }
            ExitCode::FAILURE
        }
    }
}

/// Points stdout and stderr at jarvis.log next to the exe (started over fresh when it passes 2 MB).
#[cfg(target_os = "windows")]
fn log_to_file() {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    let Ok(exe) = std::env::current_exe() else { return };
    let path = exe.with_file_name("jarvis.log");
    if std::fs::metadata(&path).map(|m| m.len() > 2 * 1024 * 1024).unwrap_or(false) {
        let _ = std::fs::rename(&path, exe.with_file_name("jarvis.old.log"));
    }
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
    use std::io::Write;
    let _ = writeln!(file, "--- Jarvis {} started (pid {}) ---", env!("CARGO_PKG_VERSION"), std::process::id());
    let handle = file.into_raw_handle();
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, handle as _);
        SetStdHandle(STD_ERROR_HANDLE, handle as _);
    }
}

#[cfg(target_os = "windows")]
mod single_instance {
    use windows_sys::{
        Win32::{
            Foundation::{CloseHandle, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
            System::{
                Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
                Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject},
            },
        },
    };

    /// Closes every other running jarvis.exe (any version, any folder) so this copy alone holds the shortcut
    /// and the microphone: starting Jarvis again always means "this one". JARVIS_ALLOW_SECOND=1 skips it (tests).
    pub fn take_over() {
        if std::env::var_os("JARVIS_ALLOW_SECOND").is_some() {
            return;
        }
        let mut closed = 0;
        for pid in others(std::process::id()) {
            unsafe {
                let process = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
                if process.is_null() {
                    continue;
                }
                if TerminateProcess(process, 0) != 0 && WaitForSingleObject(process, 3000) == WAIT_OBJECT_0 {
                    closed += 1;
                }
                CloseHandle(process);
            }
        }
        if closed > 0 {
            eprintln!("Jarvis: closed {closed} other running copy(ies) so this one has the shortcut and the microphone.");
        }
    }

    fn others(me: u32) -> Vec<u32> {
        let mut found = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut entry) != 0;
            while ok {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                if name.eq_ignore_ascii_case("jarvis.exe") && entry.th32ProcessID != me {
                    found.push(entry.th32ProcessID);
                }
                ok = Process32NextW(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
        }
        found
    }
}

#[cfg(test)]
mod start_up_tests {
    /// The overlay keeps early shortcut presses for its first subscriber only, so the app's stream is taken first.
    #[test]
    fn the_app_subscribes_to_the_overlay_before_the_control_owner() {
        let source = include_str!("main.rs");
        let app = source.find("overlay.events()").expect("the app's subscription");
        assert!(app < source.find("control::start_control").expect("the owner"));
    }
}
