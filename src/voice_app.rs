//! The Windows voice app loop: Ctrl+Space and pill taps toggle listening, whisper turns speech into
//! text, the local command router runs first, and anything it does not know goes to Claude.
//! Listening continues until "dismiss Jarvis" or "you are dismissed".

use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::{Duration, Instant}};

use futures::{StreamExt, stream::BoxStream};
use jarvis::{
    audio::{self, AudioBackend},
    commands::exec::{self, Outcome},
    control::{ControlError, ControlHandle, SessionEvent, SessionState},
    desktop::DesktopBackend,
    overlay::{Overlay, OverlayError, OverlayEvent, SettingsInfo},
    voice::{
        controller::{Controller, Effect, Input},
        VoiceEvent,
        engine::Engine,
        model,
    },
};
use tokio::sync::{broadcast::error::RecvError, mpsc};

use super::Error;

pub struct VoiceApp {
    overlay: Arc<dyn Overlay>,
    desktop: Arc<dyn DesktopBackend>,
    audio: Arc<dyn AudioBackend>,
}

impl VoiceApp {
    pub fn new(overlay: Arc<dyn Overlay>, desktop: Arc<dyn DesktopBackend>) -> Result<Self, Error> {
        Ok(Self { overlay, desktop, audio: audio::platform_audio()? })
    }
}

fn model_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let over = std::env::var_os("JARVIS_MODEL").map(PathBuf::from);
    model::find_model(exe.parent()?, over.as_deref(), |p| p.is_file())
}

/// "Stopped" is a terminal state upstream. For a voice assistant it only means the task stopped, so
/// go back to Ready shortly after.
/// 1.6.19 idea 3: about 2 minutes of silence puts Jarvis back to sleep.
const AUTO_SLEEP: Duration = Duration::from_secs(120);

fn resume_soon(control: &ControlHandle) {
    let control = control.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = control.resume().await;
    });
}

/// 1.6.16 (Joel 20 Dec 2026: "instead of me having to start it up everytime"): Jarvis starts with Windows, asleep.
/// HKCU Run value points at this exe with --background; rewritten on every start so it follows the install folder.
/// Never in tests (JARVIS_TEST_LOG) or with JARVIS_NO_AUTOSTART set.
fn ensure_autostart() {
    if jarvis::testhook::enabled() || std::env::var_os("JARVIS_NO_AUTOSTART").is_some() {
        return;
    }
    // 1.6.19: turned off from the tray menu stays off.
    if !jarvis::overlay::autostart_wanted() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let value = format!("\"{}\" --background", exe.display());
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let done = std::process::Command::new("reg")
        .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "Jarvis", "/t", "REG_SZ", "/d", &value, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    eprintln!("Jarvis: start with Windows: {}", if done.is_ok_and(|s| s.success()) { "on" } else { "could not set" });
}

pub async fn run(
    control: &ControlHandle,
    app: VoiceApp,
    mut overlay_events: BoxStream<'static, Result<OverlayEvent, OverlayError>>,
    prompt: Option<String>,
    background: bool,
) -> Result<(), Error> {
    ensure_autostart();
    let mut asleep = background && prompt.is_none();
    if asleep {
        let _ = app.overlay.sleep(true).await;
    }
    // 1.5.32: read the installed apps in the background now, so "open WhatsApp" opens the app at once.
    jarvis::commands::launcher::warm();
    let model = model_path();
    let (voice_tx, mut voice_rx) = mpsc::unbounded_channel();
    let engine = Engine::start(model.clone(), app.audio.clone(), voice_tx);
    let _ = app
        .overlay
        .settings_info(SettingsInfo { hotkey_ok: false, model: model::describe(model.as_deref()) })
        .await;
    let mut session = control.events().await?;
    let mut controller = Controller::new();
    eprintln!("Jarvis is ready. Press Ctrl+Space or tap the pill to talk. Say \"dismiss Jarvis\" to stop listening.");
    if let Some(text) = prompt {
        control.command(text).await?;
    }
    // Test hook (CI only, needs JARVIS_TEST_LOG): "<ms>|<words>" adds words mid-task the way the voice path does.
    if jarvis::testhook::enabled()
        && let Ok(spec) = std::env::var("JARVIS_TEST_STEER")
        && let Some((ms, words)) = spec.split_once('|')
        && let Ok(ms) = ms.parse::<u64>()
    {
        let control = control.clone();
        let words = words.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            jarvis::testhook::log_always("steer", &words);
            let _ = control.command(words).await;
        });
    }
    // 1.6.44 (suite K29c): the sizes in use are logged at start-up, from the real constants, so a test can read them.
    jarvis::testhook::log_always(
        "text_size",
        format!("text_px={} label_px={}", jarvis::overlay::drawing::DEFAULT_SIZE, jarvis::overlay::drawing::LABEL_PX as u32),
    );
    let mut inputs: VecDeque<Input> = VecDeque::new();
    // Claude's reply, shown as a text item on the drawing layer (never on the pill, and the layer is kept out
    // of screenshots, so a changing reply cannot trip the Confirm drift check). Pieces that arrive close
    // together are one reply; a longer gap starts a new one.
    let mut reply = String::new();
    let mut reply_at: Option<Instant> = None;
    // Self-update (Joel 18 Dec 2026): a checked update installs only after Jarvis has sat unused for a while.
    let updates = crate::selfupdate::spawn_checker();
    let mut last_used = Instant::now();
    let mut task_busy = false;
    // 1.6.19 (Joel 20 Dec 2026, idea 3): awake with nothing said or done for AUTO_SLEEP goes back to sleep
    // (mic off, windows hidden; the drawing comes back on the next wake). Never while a task runs, never in tests.
    let mut last_spoke = Instant::now();
    // 1.6.20 (ideas 5, 30): Jarvis's own voice turns the mic off while it speaks (it must never hear itself);
    // Ctrl+Shift+M turns the mic properly off until pressed again.
    // 1.6.28 (FIX-CLASS mic-off-while-speaking): the mic stays on while Jarvis speaks; what it says is kept so its own
    // voice coming back through the speakers is dropped, and the person talking over it stops the voice.
    // 1.6.46: speech.rs remembers every line said by any path (speech::own_voice). Odd words heard while it speaks must come
    // twice before they stop it: one misheard scrap of its own voice used to cut it off mid-sentence.
    let mut over_voice = 0u32;
    // A reply that finished while the person seemed to be talking is said once they stop, not lost.
    let mut unsaid: Option<(String, Instant)> = None;
    // 1.6.50 (task battery 251 to 254): a command done on the laptop with no Claude reply gets a short spoken word,
    // said on the next quiet second so it never talks over the rest of his sentence.
    let mut confirm: Option<(&'static str, Instant)> = None;
    // 1.6.28 (FIX-CLASS early-fragment-answered): a task started on words heard at a pause; a "didn't catch that" reply
    // to it is held back (the rest of the sentence is still coming) and shown only if nothing more is said.
    let mut task_early = false;
    let mut held_reply: Option<String> = None;
    // FIX-CLASS early-task-answered-unclear-never-redone (osrk1, 21 Dec 2026, rounds 50767286008 and 50770858502 K2: "Draw today's weather" said right after a rocket: the pause-time start was told "if not clear, say …", answered "…", and the identical final sentence never started it again, so nothing was drawn). When an early start ends on an unclear reply and the speaker is done, the words are done again in full. OWNER: voice_app.rs TEST: scripts-151/test-early-unclear-redo-osrk1.sh (release scripts)
    let mut early_text: Option<String> = None;
    // Words whose early reply was dropped while the person still seemed to be talking; done again if nothing follows.
    let mut dropped = jarvis::voice::early::Dropped::default();
    let mut mic_muted = false;
    // 1.6.21 idea 6: while asleep the mic stays on (speech is read on the laptop, no cost) only to hear "Jarvis".
    let mut wake_listening = false;
    // 1.6.21 idea 24: the tasks done since Jarvis last woke, for "remember this as morning".
    let mut session_tasks: Vec<String> = Vec::new();
    // 1.6.44 ideas 34 to 38: draft a reply, copy the text on screen, pick up where I left off, corrections (assist.rs).
    let mut assist = jarvis::assist::State::default();
    if asleep && jarvis::speech::wake_wanted() {
        engine.set_listening(true);
        wake_listening = true;
    }
    // 1.6.24 ideas 18/20/21: the running Claude task (words, start, replayed, background) and whether it went wrong.
    let mut task_now: Option<(String, Instant, bool, bool)> = None;
    // 1.6.26 (FIX-CLASS showme-words-only-on-repeat, rounds 50701407824 and 50710167200 K19: after a click cleared the
    // drawing, a repeat "show me" got words only, Claude remembering its old box): a show-me task that ends with nothing
    // drawn is sent back ONCE, told the screen is empty. OWNER: voice_app.rs TEST: Suite K19 'a second drawing also stays'
    let mut showme_retry: Option<String> = None;
    let mut task_failed = false;
    // 1.6.24 idea 18: a replay that fails hands its words back here for Claude.
    let (replay_tx, mut replay_rx) = mpsc::unbounded_channel::<String>();
    // 1.6.24 idea 31: tasks from his phone, picked up every ~10 s (never in tests unless a test URL is set).
    let (phone_tx, mut phone_rx) = mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(10));
            for task in jarvis::learn::poll_phone() {
                if phone_tx.send(task).is_err() {
                    return;
                }
            }
        }
    });
    let mut update_tick = tokio::time::interval(Duration::from_secs(5));
    // 1.6.30: ticks the controller while a dictated message is open (the "send that" reminder after a quiet spell).
    let mut dict_tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => break,
            _ = dict_tick.tick() => {
                if confirm.is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(6)) {
                    confirm = None;
                }
                if !controller.hearing() && let Some((words, _)) = confirm.take() {
                    let _ = jarvis::speech::say(words.to_string());
                }
                if unsaid.as_ref().is_some_and(|(_, at)| task_busy || at.elapsed() > Duration::from_secs(6)) {
                    unsaid = None;
                }
                if !controller.hearing() && let Some((words, _)) = unsaid.take() {
                    let _ = jarvis::speech::say(words);
                }
                if let Some(again) = dropped.due(controller.hearing(), task_busy, Instant::now()) {
                    jarvis::testhook::log_always("held_unclear_redo", &again);
                    inputs.push_back(Input::FastMissed(again));
                }
                if controller.dictation_open() || controller.waiting_for_rest() {
                    inputs.push_back(Input::Tick);
                }
                // A tick with nothing to do is not "use"; anything queued above must still be handled below.
                if inputs.is_empty() {
                    continue;
                }
            }
            _ = update_tick.tick() => {
                // 1.6.21 ideas 12, 14: timed tasks wake Jarvis and run; reminders are spoken (even asleep).
                let due = jarvis::schedule::take_due(jarvis::schedule::now_unix());
                if !due.is_empty() {
                    for item in due {
                        jarvis::testhook::log_always("timed_due", &item.task);
                        if item.remind {
                            jarvis::chime::play(true);
                            let sir = if jarvis::speech::sir_wanted() { ", sir" } else { "" };
                            let words = format!("Reminder{sir}: {}", item.task);
                            let _ = app.overlay.heard(words.clone()).await;
                            let _ = jarvis::speech::say(words);
                        } else if let Some(words) = jarvis::schedule::missed_words(&item, jarvis::schedule::now_unix()) {
                            jarvis::testhook::log_always("timed_missed", &item.task);
                            let _ = app.overlay.heard(words.clone()).await;
                            let _ = jarvis::speech::say(words);
                        } else {
                            jarvis::models::brain::wake_claude();
                            inputs.push_back(Input::Summon);
                            inputs.push_back(Input::Fired(item.task));
                        }
                    }
                } else if !asleep
                    && !task_busy
                    && !jarvis::testhook::enabled()
                    && last_spoke.elapsed() >= AUTO_SLEEP
                    && controller.listening()
                {
                    jarvis::testhook::log_always("auto_sleep", "quiet");
                    last_spoke = Instant::now();
                    inputs.push_back(Input::Dismiss);
                } else {
                let staged = updates.borrow().clone();
                if let Some(staged) = staged
                    && !task_busy
                    && last_used.elapsed() >= crate::selfupdate::idle_needed()
                {
                    let _ = app.overlay.heard(format!("Updating Jarvis to {}...", staged.version)).await;
                    match crate::selfupdate::install_now(&staged, asleep) {
                        Ok(()) => break,
                        Err(e) => {
                            eprintln!("Jarvis: update {} not installed: {e}", staged.version);
                            jarvis::testhook::log_always("update_error", &e);
                            last_used = Instant::now() + Duration::from_secs(3600);
                        }
                    }
                }
                continue;
                }
            }
            event = overlay_events.next() => match event {
                Some(Ok(OverlayEvent::ToggleListen)) => {
                    jarvis::testhook::log_always("toggle", "overlay");
                    inputs.push_back(Input::Toggle)
                }
                Some(Ok(OverlayEvent::ShortcutKey)) => {
                    // 1.6.29: the shortcut shows Jarvis (wake + listen) when he is off screen, and takes him off the screen
                    // when he is on it. OWNER: voice_app.rs TEST: cargo test --lib dismiss_always_hides
                    // On screen but not listening (just started, or the pill was tapped off): the shortcut starts listening.
                    // Round 50744243601: the rig's first Ctrl+Space hid a freshly started Jarvis and 12 checks failed.
                    let listening = controller.listening();
                    jarvis::testhook::log_always("shortcut", if asleep { "show" } else if listening { "hide" } else { "listen" });
                    if asleep {
                        jarvis::models::brain::wake_claude();
                        inputs.push_back(Input::Summon)
                    } else if !listening {
                        jarvis::models::brain::wake_claude();
                        inputs.push_back(Input::Toggle)
                    } else {
                        if jarvis::showme::drawn() {
                            let _ = control.clear_showme("shortcut").await;
                        }
                        inputs.push_back(Input::Dismiss)
                    }
                }
                Some(Ok(OverlayEvent::SwitchMode)) => inputs.push_back(Input::SwitchMode),
                Some(Ok(OverlayEvent::CloseBox)) => {
                    if jarvis::showme::drawn() {
                        let _ = control.clear_showme("close").await;
                    }
                    inputs.push_back(Input::Close)
                }
                Some(Ok(OverlayEvent::Summon)) => {
                    jarvis::testhook::log_always("toggle", "summon");
                    // Speech is local and starts at once; Claude gets its warm-up in the same moment.
                    jarvis::models::brain::wake_claude();
                    inputs.push_back(Input::Summon)
                }
                Some(Ok(OverlayEvent::DismissKey)) => {
                    if jarvis::showme::drawn() {
                        let _ = control.clear_showme("escape").await;
                    }
                    inputs.push_back(Input::Dismiss)
                }
                Some(Ok(OverlayEvent::MicMute)) => {
                    mic_muted = !mic_muted;
                    jarvis::testhook::log_always("mic_mute", if mic_muted { "on" } else { "off" });
                    if mic_muted {
                        engine.set_listening(false);
                        let _ = app.overlay.heard("Microphone off. Ctrl+Shift+M turns it back on.".into()).await;
                    } else {
                        if controller.listening() && !controller.typing() {
                            engine.set_listening(true);
                        }
                        let _ = app.overlay.heard("Microphone on".into()).await;
                    }
                }
                Some(Ok(OverlayEvent::RunTask(task))) => {
                    jarvis::models::brain::wake_claude();
                    inputs.push_back(Input::Summon);
                    inputs.push_back(Input::Replay(task));
                }
                Some(Ok(OverlayEvent::SubmitCommand(text))) => {
                    jarvis::testhook::log_always("typed_sent", &text);
                    inputs.push_back(Input::Typed(text))
                }
                Some(Ok(OverlayEvent::Quit)) | None => break,
                Some(Ok(OverlayEvent::StopClicked)) => {
                    jarvis::testhook::log_always("stop_clicked", "pill");
                    resume_soon(control)
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => eprintln!("{error}"),
            },
            Some(task) = phone_rx.recv() => {
                jarvis::testhook::log_always("phone_task", &task);
                jarvis::learn::phone_started(&task);
                jarvis::models::brain::wake_claude();
                let _ = app.overlay.heard(format!("From your phone: {task}")).await;
                inputs.push_back(Input::Summon);
                inputs.push_back(Input::Replay(task));
            }
            Some(text) = replay_rx.recv() => {
                // A remembered replay did not work: forget it and let Claude do the task.
                jarvis::testhook::log_always("replay_failed", &text);
                jarvis::learn::forget(&text);
                task_now = None;
                jarvis::learn::set_background(false);
                jarvis::learn::begin(&text);
                task_now = Some((text.clone(), Instant::now(), false, false));
                let _ = control.command(text).await;
            }
            Some(event) = voice_rx.recv() => {
                jarvis::testhook::log_always("voice", format!("{event:?}"));
                // 1.6.28: Jarvis's own voice heard back is dropped; the person speaking over it stops the voice.
                if matches!(event, VoiceEvent::Hearing) {
                    over_voice = 0;
                }
                if let VoiceEvent::Partial(t) | VoiceEvent::Tail(t) | VoiceEvent::Heard(t) | VoiceEvent::Unsure(t) = &event {
                    if jarvis::speech::own_voice(t) {
                        jarvis::testhook::log_always("echo_dropped", t);
                        over_voice = 0;
                        if matches!(event, VoiceEvent::Heard(_) | VoiceEvent::Unsure(_)) {
                            let _ = controller.handle(Input::OwnVoice, Instant::now());
                        }
                        continue;
                    }
                    if jarvis::speech::speaking_now() {
                        // FIX-CLASS voice-cut-by-its-own-scrap (1.6.46, Joel 22 Dec 2026: "it'll be speaking to me and then it'll just
                        // cut off"). A stop word or the name cuts in at once; other quick readings must come twice, three words or more.
                        over_voice += 1;
                        use jarvis::voice::phrase::OverVoice;
                        let finished = matches!(event, VoiceEvent::Heard(_));
                        let unsure = matches!(event, VoiceEvent::Unsure(_));
                        match jarvis::voice::phrase::over_voice(t, finished, unsure, over_voice) {
                            OverVoice::Stop => jarvis::speech::stop(),
                            OverVoice::Wait => {
                                jarvis::testhook::log_always("over_voice_wait", t);
                                continue;
                            }
                            OverVoice::Pass => {}
                        }
                    }
                }
                if asleep {
                    // A microphone that could not be reopened: switch off, so the next wake tries it afresh.
                    if let VoiceEvent::Mic(why) = &event
                        && why != jarvis::voice::SILENT_MIC
                    {
                        engine.set_listening(false);
                        wake_listening = false;
                        continue;
                    }
                    // Asleep: only a sentence that starts with the name does anything.
                    if let VoiceEvent::Heard(text) = &event
                        && let Some(rest) = jarvis::voice::phrase::wake_call(text)
                    {
                        jarvis::testhook::log_always("wake_word", &rest);
                        jarvis::models::brain::wake_claude();
                        inputs.push_back(Input::Summon);
                        if !rest.is_empty() {
                            inputs.push_back(Input::Replay(rest));
                        }
                    } else {
                        continue;
                    }
                } else if jarvis::learn::watching()
                    && let VoiceEvent::Heard(text) | VoiceEvent::Tail(text) = &event
                    && jarvis::learn::watch_words(text) == Some(jarvis::learn::Watch::Done)
                {
                    // 1.6.24 idea 19 (Suite K17 try 1: a bare "That's it." was dropped as not meant for Jarvis): while
                    // watching, the end words are always for Jarvis.
                    let n = jarvis::learn::stop_watching();
                    jarvis::testhook::log_always("watch", format!("done {n}"));
                    let words = if n == 0 {
                        "I didn't see any clicks, so nothing was saved.".to_string()
                    } else {
                        format!("Got it, {n} steps. Say remember this as, then a name.")
                    };
                    let _ = app.overlay.heard(words.clone()).await;
                    let _ = jarvis::speech::say(words);
                } else {
                    inputs.push_back(Input::Voice(event))
                }
            }
            event = session.recv() => match event {
                Ok(SessionEvent::Text(delta)) => {
                    jarvis::testhook::log_always("brain_text", &delta);
                    // 1.6.29: Jarvis asked the person something: their answer is held whole, never started at a pause.
                    if jarvis::voice::vad::reply_asks(&delta) {
                        controller.careful_for(60, Instant::now());
                        jarvis::testhook::log_always("careful", "reply asks");
                    }
                    // 1.6.30: "What should I say to Alan?": the answer is the message, taken down until "send that".
                    if jarvis::voice::controller::asks_for_message(&delta) {
                        controller.expect_message(Instant::now());
                        jarvis::testhook::log_always("dictation", "expect message");
                    }
                    if task_early && jarvis::voice::phrase::unheard_reply(&delta) {
                        jarvis::testhook::log_always("held_unclear", &delta);
                        held_reply = Some(delta);
                        continue;
                    }
                    eprint!("{delta}");
                    if reply_at.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
                        reply.clear();
                    }
                    jarvis::assist::join_reply(&mut reply, &delta);
                    reply_at = Some(Instant::now());
                    let _ = app.overlay.reply(reply.clone()).await;
                }
                Ok(SessionEvent::Error(reason)) => {
                    jarvis::testhook::log_always("brain_error", &reason);
                    task_failed = true;
                    eprintln!("{reason}");
                    // Skydive parity #13: no failure is silent; the pill says why (a plan limit with its reset).
                    if reason.contains("Claude plan is out of usage") {
                        jarvis::testhook::log_always("usage_notice", &reason);
                    }
                    if let Some(why) = jarvis::assist::plain_reason(&reason) {
                        let _ = app.overlay.heard(why).await;
                    }
                }
                Ok(SessionEvent::State(SessionState::Terminated)) => {
                    task_busy = false;
                    // A stopped task is never remembered or timed, and never becomes a draft or a copy.
                    assist.cancel_pending();
                    jarvis::learn::finish(false);
                    jarvis::learn::set_background(false);
                    task_now = None;
                    jarvis::voice::interim::TASK_RUNNING.store(false, std::sync::atomic::Ordering::Relaxed);
                    jarvis::testhook::log_always("session", "Terminated");
                    resume_soon(control)
                }
                Ok(SessionEvent::State(state)) => {
                    let was_busy = task_busy;
                    jarvis::voice::interim::acted();
                    task_busy = !matches!(state, SessionState::Ready | SessionState::Terminated);
                    if was_busy && !task_busy {
                        task_early = false;
                        if let Some(held) = held_reply.take() {
                            if controller.hearing() {
                                // Still talking: the rest of the sentence is on its way and will be done in full.
                                jarvis::testhook::log_always("held_unclear_dropped", "still talking");
                                // FIX-CLASS held-reply-counted-as-finished-task. OWNER: voice_app.rs TEST: suite T jobs 204, 220, 226, 230
                                // 1.6.50 (task battery 204 to 230): that was not a task, so it is never timed or counted
                                // as finished while the rest of the sentence is still coming.
                                task_now = None;
                                jarvis::learn::finish(false);
                                // FIX-CLASS held-reply-counted-as-finished-task (1.6.51, task battery T246, T247, T250.1: "Send it to him."
                                // got no reply at all): the final sentence may add no words, so nothing would ever send it again.
                                if let Some(words) = early_text.take() {
                                    dropped.keep(words, Instant::now());
                                }
                            } else if let Some(again) = early_text.take() {
                                jarvis::testhook::log_always("held_unclear_redo", &again);
                                task_now = None;
                                jarvis::learn::finish(false);
                                inputs.push_back(Input::FastMissed(again));
                            } else {
                                jarvis::testhook::log_always("held_unclear_shown", &held);
                                reply = held;
                                reply_at = Some(Instant::now());
                                let _ = app.overlay.reply(reply.clone()).await;
                            }
                        }
                    }
                    // 1.6.44 ideas 34, 36: a draft reply or a copy task just ended: show and say the draft (it waits for "send"),
                    // or put the text on the clipboard and say "Copied."
                    let mut ours = false;
                    if was_busy && !task_busy && assist.pending() && reply_at.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
                        if let Some(f) = assist.task_finished(&reply, jarvis::schedule::now_unix()) {
                            ours = true;
                            let mut words = f.words;
                            if let Some(text) = &f.clipboard {
                                let ok = jarvis::clip::write_text(text);
                                jarvis::testhook::log_always("clipboard_set", if ok { "ok" } else { "failed" });
                                if !ok {
                                    words = "I couldn't copy it.".to_string();
                                }
                            }
                            if let Some((name, detail)) = &f.event {
                                jarvis::testhook::log_always(name, detail);
                            }
                            let _ = app.overlay.heard(words.clone()).await;
                            let _ = jarvis::speech::say(words);
                        }
                    }
                    // 1.6.20: the task just finished: say a one- or two-sentence summary of the reply.
                    if was_busy
                        && !task_busy
                        && !ours
                        && jarvis::speech::enabled()
                        && reply_at.is_some_and(|at| at.elapsed() < Duration::from_secs(20))
                        && let Some(words) = jarvis::speech::summary(&reply)
                    {
                        if controller.hearing() {
                            // The person is talking: never talk over them; it is said when they stop, unless they ask something new.
                            jarvis::testhook::log_always("speak_held", "person talking");
                            unsaid = Some((words, Instant::now()));
                        } else {
                            let _ = jarvis::speech::say(words);
                        }
                    }
                    if was_busy && !task_busy && let Some(asked) = showme_retry.take() && jarvis::showme::active() && !jarvis::showme::drawn() {
                        jarvis::testhook::log_always("showme_redraw", &asked);
                        let again = format!("[NOTHING IS DRAWN ON SCREEN RIGHT NOW: your earlier box was cleared. Draw it now with the annotate tool (box, arrow, label); words alone are wrong.]\n{}", jarvis::showme::instruction(&asked));
                        let _ = control.command(again).await;
                    }
                    // 1.6.24 ideas 18, 20: a task that just finished: keep its steps, time it, send it to Alan if slow.
                    if was_busy && !task_busy && let Some((words, at, replayed, bg)) = task_now.take() {
                        let secs = jarvis::learn::secs_since(at);
                        jarvis::learn::finish(!task_failed);
                        jarvis::learn::set_background(false);
                        jarvis::learn::note_time(&words, secs);
                        jarvis::testhook::log_always("task_secs", format!("{secs} replayed={replayed} background={bg}"));
                        jarvis::learn::send_speed(jarvis::learn::Speed {
                            task: words,
                            secs,
                            first_action_secs: None,
                            steps: 0,
                            replayed,
                            background: bg,
                        });
                    }
                    jarvis::voice::interim::TASK_RUNNING.store(task_busy, std::sync::atomic::Ordering::Relaxed);
                    jarvis::testhook::log_always("session", format!("{state:?}"))
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
        }
        // Every event except the update tick (which `continue`s) counts as Jarvis being in use.
        last_used = Instant::now();
        while let Some(input) = inputs.pop_front() {
            // Skydive parity #3: anything done from an interim reading is logged as early (the sentence is not over).
            let early = matches!(&input, Input::Voice(VoiceEvent::Partial(_) | VoiceEvent::Tail(_)));
            // 1.6.44: the words came from the microphone (not typed, replayed, timed or from the phone); a finished sentence is not early.
            let from_voice = matches!(&input, Input::Voice(_));
            let fired = matches!(&input, Input::Fired(_));
            for effect in controller.handle(input, Instant::now()) {
                match effect {
                    Effect::Listen(on) => {
                        jarvis::testhook::log_always("listen", if on { "on" } else { "off" });
                        last_spoke = Instant::now();
                        if on && asleep {
                            asleep = false;
                            session_tasks.clear();
                            jarvis::chime::play(true);
                            let _ = app.overlay.sleep(false).await;
                        }
                    }
                    Effect::Dismissed => {
                        dropped.cancel();
                        if !asleep {
                            jarvis::chime::play(false);
                        }
                        asleep = true;
                        let _ = app.overlay.sleep(true).await;
                    }
                    Effect::Again => match jarvis::history::last() {
                        // Rerun exactly as the words were first said: the same path a fresh sentence takes.
                        Some(task) => {
                            jarvis::testhook::log_always("again", &task);
                            let _ = app.overlay.heard(format!("Again: {task}")).await;
                            inputs.push_back(Input::Replay(task));
                        }
                        None => {
                            let _ = app.overlay.heard("Nothing to repeat yet".into()).await;
                        }
                    },
                    Effect::Mic(on) => {
                        jarvis::testhook::log_always("mic", if on { "on" } else { "off" });
                        engine.set_listening(on && !mic_muted)
                    }
                    Effect::Mode(typing) => {
                        let _ = app.overlay.input_mode(typing).await;
                    }
                    Effect::Note(note) => {
                        jarvis::testhook::log_always("ignored", &note);
                        let _ = app.overlay.heard(note).await;
                    }
                    Effect::View(view) => {
                        let _ = app.overlay.voice(view).await;
                    }
                    Effect::Heard(text) => {
                        last_spoke = Instant::now();
                        jarvis::testhook::log_always("heard", &text);
                        let _ = app.overlay.heard(text).await;
                    }
                    Effect::StopTask => {
                        dropped.cancel();
                        jarvis::testhook::log_always("stop_task", if early { "early" } else { "voice" });
                        // 1.6.44 gap a (suite K5, "Jarvis, stop" 1.02 to 1.11 s): silence Jarvis's own voice FIRST, directly, before the
                        // task is stopped (control.stop waits on the session). Never a Claude turn.
                        if jarvis::speech::speaking_now() {
                            jarvis::speech::stop();
                        }
                        let _ = control.stop().await;
                        resume_soon(control);
                    }
                    Effect::PauseTask => {
                        jarvis::testhook::log_always("pause_task", "voice");
                        let _ = control.pause().await;
                    }
                    Effect::ResumeTask => {
                        jarvis::testhook::log_always("resume_task", "voice");
                        let _ = control.resume().await;
                    }
                    Effect::Fast(fast, text) => match {
                        dropped.cancel();
                        jarvis::voice::interim::acted();
                        // Anything but scrolling can change which message is in front: a waiting draft is dropped.
                        if !fast.actions.iter().all(|a| matches!(a, jarvis::commands::FastAction::Scroll { .. })) {
                            assist.drop_draft();
                        }
                        jarvis::history::record(&text);
                        // 1.6.44 (K26: the last task was an instant command, which never reached the record): kept for "pick up where I left off".
                        {
                            let front = app.desktop.foreground().await.ok().flatten().map(|w| match w.app {
                                Some(a) => format!("{} ({a})", w.title),
                                None => w.title,
                            });
                            jarvis::resume::record(&text, front.as_deref(), jarvis::schedule::now_unix());
                        }
                        session_tasks.push(text.clone());
                        if early {
                            jarvis::testhook::log_always("early", format!("fast {fast:?}"));
                        }
                        jarvis::testhook::log_always("fast", format!("{fast:?}"));
                        // 1.5.1 (Suite K7): "undo that" after Jarvis drew removes the drawing, not Ctrl+Z in the app.
                        if fast.said == "undone" && control.undo_drawing().await.unwrap_or(false) {
                            jarvis::testhook::log_always("undo_drawing", "removed");
                            Outcome::Done
                        } else {
                            exec::run(&*app.desktop, &fast).await
                        }
                    } {
                        Outcome::Done => {
                            // Scrolling is seen, not announced.
                            if !fast.actions.iter().all(|a| matches!(a, jarvis::commands::FastAction::Scroll { .. })) {
                                confirm = Some(("Done.", Instant::now()));
                            }
                            inputs.push_back(Input::FastDone(fast))
                        }
                        Outcome::NoSuchApp(_) | Outcome::Failed(_) => {
                            // Claude looks at the screen for this one: remembered steps would be a second blind go.
                            jarvis::learn::forget(&text);
                            inputs.push_back(Input::FastMissed(text));
                        }
                        Outcome::Blocked(why) => {
                            eprintln!("Not done: {why}");
                            let _ = app.overlay.heard(format!("Not done: {why}")).await;
                        }
                    },
                    Effect::Claude(text) => match {
                        dropped.cancel();
                        if early {
                            jarvis::testhook::log_always("early", format!("task {text}"));
                        }
                        let early_task = early && jarvis::control::reflex_url(&text).is_none();
                        if early_task && !task_busy {
                            task_early = true;
                        } else if !early {
                            // The whole sentence has arrived: Claude's reply to it is shown as it is.
                            task_early = false;
                        }
                        if early_task { early_text = Some(text.clone()); } else if !early { early_text = None; }
                        // 1.6.21: timed tasks, reminders and routines are read here, on the laptop, before Claude.
                        let mut text = text;
                        // 1.6.24 idea 19: "watch me" ... "done".
                        match jarvis::learn::watch_words(&text) {
                            Some(jarvis::learn::Watch::Start) => {
                                jarvis::testhook::log_always("watch", "start");
                                jarvis::learn::start_watching();
                                watch_clicks(app.desktop.clone());
                                let words = "Watching. Do it your way, then say done.".to_string();
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            Some(jarvis::learn::Watch::Done) if jarvis::learn::watching() => {
                                let n = jarvis::learn::stop_watching();
                                jarvis::testhook::log_always("watch", format!("done {n}"));
                                let words = if n == 0 {
                                    "I didn't see any clicks, so nothing was saved.".to_string()
                                } else {
                                    format!("Got it, {n} steps. Say remember this as, then a name.")
                                };
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            _ => {}
                        }
                        match jarvis::schedule::read_unless_fired(&text, fired, jarvis::schedule::now_of_day()) {
                            Some(jarvis::schedule::Ask::Later { delay_secs, task, remind, when, by_clock }) => {
                                jarvis::testhook::log_always("timed_set", format!("{delay_secs}s {task}"));
                                let item = jarvis::schedule::Timed::once(jarvis::schedule::now_unix() + delay_secs, task.clone(), remind);
                                jarvis::schedule::add(item.kept_to_clock(by_clock, delay_secs, jarvis::schedule::now_of_day()));
                                let sir = if jarvis::speech::sir_wanted() { ", sir" } else { "" };
                                let words = if remind {
                                    format!("I'll remind you {when}{sir}.")
                                } else {
                                    format!("I'll do that {when}{sir}.")
                                };
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            Some(jarvis::schedule::Ask::SaveRoutine(name)) => {
                                let shown = jarvis::learn::take_watched();
                                let words = if let Some(task) = shown {
                                    jarvis::testhook::log_always("watch", format!("saved {name}"));
                                    jarvis::schedule::save_routine(&name, vec![task]);
                                    format!("Saved what you showed me as {name}. Say {name} to do it.")
                                } else if session_tasks.is_empty() {
                                    "Nothing to save yet: do the tasks first, then say remember this as a name.".to_string()
                                } else {
                                    jarvis::schedule::save_routine(&name, session_tasks.clone());
                                    format!("Saved {} tasks as {name}. Say {name} to run them.", session_tasks.len())
                                };
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            // 1.6.44 idea 39: complete reminders, all read here with no Claude turn.
                            Some(jarvis::schedule::Ask::Every { first_delay, repeat_secs, task, when }) => {
                                jarvis::testhook::log_always("timed_set", format!("{first_delay}s every {repeat_secs}s {task}"));
                                let item = jarvis::schedule::Timed {
                                    at: jarvis::schedule::now_unix() + first_delay,
                                    task,
                                    remind: true,
                                    repeat_secs,
                                    clock: None,
                                };
                                // Daily ones are a time of day.
                                jarvis::schedule::add(item.kept_to_clock(repeat_secs == 86_400, first_delay, jarvis::schedule::now_of_day()));
                                let sir = if jarvis::speech::sir_wanted() { ", sir" } else { "" };
                                let words = format!("I'll remind you {when}{sir}.");
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            Some(ask @ (jarvis::schedule::Ask::ListReminders
                            | jarvis::schedule::Ask::CancelReminder(_)
                            | jarvis::schedule::Ask::CancelAllReminders
                            | jarvis::schedule::Ask::Snooze(_))) => {
                                let now = jarvis::schedule::now_unix();
                                let words = match ask {
                                    jarvis::schedule::Ask::ListReminders => jarvis::schedule::reminders_spoken(now, jarvis::schedule::now_of_day()),
                                    jarvis::schedule::Ask::CancelReminder(topic) => jarvis::schedule::cancel_reminder(topic.as_deref(), now),
                                    jarvis::schedule::Ask::CancelAllReminders => jarvis::schedule::cancel_all_reminders(),
                                    jarvis::schedule::Ask::Snooze(secs) => jarvis::schedule::snooze(secs, now),
                                    _ => String::new(),
                                };
                                jarvis::testhook::log_always("reminder_manage", &words);
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            _ => {}
                        }
                        // 1.6.39 (FOUNDER-RULE Joel 21 Dec 2026: "I want it to be easily interchangeable so it's just one
                        // command and then it's done"): "change your voice" / "use the Ryan voice" swaps the voice at once.
                        if let Some(words) = jarvis::speech::voice_command(&text) {
                            jarvis::testhook::log_always("voice_switch", &words);
                            let _ = app.overlay.heard(format!("{words}\nVoices: {}", jarvis::speech::voice_names())).await;
                            let _ = jarvis::speech::say(words);
                            continue;
                        }
                        // 1.6.44 ideas 34 to 38: draft a reply (never sent without the spoken word "send"), copy the text on screen,
                        // pick up where I left off, learn from a correction. Read here on the laptop, before Claude.
                        let mut routed = false;
                        let last_task = jarvis::history::last();
                        let saved = if jarvis::resume::is_resume_ask(&text) { jarvis::resume::load() } else { jarvis::resume::Saved::default() };
                        match assist.route(&text, from_voice, from_voice && !early, last_task.as_deref(), &saved, jarvis::schedule::now_unix()) {
                            Some(jarvis::assist::Route::Say(words)) => {
                                jarvis::testhook::log_always("assist_say", &words);
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                continue;
                            }
                            Some(jarvis::assist::Route::Task(task)) => {
                                jarvis::testhook::log_always("assist_task", &text);
                                text = task;
                                routed = true;
                            }
                            Some(jarvis::assist::Route::CopyText(task)) => {
                                // 1.6.44 (K25): the SELECTION first: mark the clipboard, send Ctrl+C to the front window, and if the
                                // clipboard changed that is the answer. Only with nothing selected does Claude read the screen.
                                let before = jarvis::clip::read_clipboard();
                                let mut selected: Option<String> = None;
                                if let Some(fast) = jarvis::commands::match_text("copy", &jarvis::commands::Context::new(), Instant::now())
                                    && jarvis::clip::write_text(jarvis::assist::SELECTION_MARK)
                                {
                                    let _ = exec::run(&*app.desktop, &fast).await;
                                    tokio::time::sleep(Duration::from_millis(200)).await;
                                    selected = jarvis::assist::selection_result(jarvis::clip::read_clipboard().as_deref());
                                    if selected.is_none()
                                        && let Some(old) = before
                                    {
                                        let _ = jarvis::clip::write_text(&old);
                                    }
                                }
                                if let Some(text) = selected {
                                    assist.cancel_pending();
                                    let words = jarvis::assist::copied_line(&text);
                                    jarvis::testhook::log_always("copy_text", format!("selection {} chars", text.chars().count()));
                                    let _ = app.overlay.heard(words.clone()).await;
                                    let _ = jarvis::speech::say(words);
                                    continue;
                                }
                                jarvis::testhook::log_always("assist_task", &text);
                                text = task;
                                routed = true;
                            }
                            Some(jarvis::assist::Route::Send(task)) => {
                                jarvis::testhook::log_always("send_step", "spoken send, draft waiting");
                                text = task;
                                routed = true;
                            }
                            Some(jarvis::assist::Route::SayTask(words, task)) => {
                                if let Some(lesson) = assist.lesson_for(&text, last_task.as_deref()) {
                                    jarvis::models::brain::learn_line(&lesson);
                                }
                                jarvis::testhook::log_always("correction", &words);
                                let _ = app.overlay.heard(words.clone()).await;
                                let _ = jarvis::speech::say(words);
                                text = task;
                                routed = true;
                            }
                            None => {
                                // Any other sentence ends what a draft or a copy was waiting for.
                                if !text.starts_with('[') {
                                    assist.cancel_pending();
                                }
                            }
                        }
                        if routed {
                            // Jarvis's own instruction is never a task the person said: not remembered, not repeated, not a routine step.
                        } else if let Some(name) = jarvis::schedule::routine_called(&text)
                            && let Some(tasks) = jarvis::schedule::routines().get(&name)
                        {
                            jarvis::testhook::log_always("routine", &name);
                            text = jarvis::schedule::routine_task(tasks);
                        } else {
                            session_tasks.push(text.clone());
                        }
                        if !routed {
                            jarvis::history::record(&text);
                            // 1.6.44 idea 37: the last task and what was in front, kept for "pick up where I left off".
                            if !text.starts_with('[') {
                                let front = app.desktop.foreground().await.ok().flatten().map(|w| match w.app {
                                    Some(a) => format!("{} ({a})", w.title),
                                    None => w.title,
                                });
                                jarvis::resume::record(&text, front.as_deref(), jarvis::schedule::now_unix());
                            }
                        }
                        // 1.6.25 (A2279): "show me where to click ..." only draws. The drawing STAYS until the person clicks,
                        // presses Escape / closes Jarvis, or Jarvis clears it. FOUNDER-RULE Joel 21 Dec 2026: never on a timer.
                        let show_me = jarvis::showme::read(&text);
                        if show_me {
                            jarvis::testhook::log_always("showme", &text);
                            jarvis::showme::begin();
                            showme_retry = Some(text.clone());
                        } else {
                            jarvis::showme::end();
                            showme_retry = None;
                        }
                        // 1.6.24 idea 18: the same words as a task that went cleanly before replay its steps, no Claude.
                        if !task_busy
                            && !routed
                            && !show_me
                            && jarvis::control::reflex_url(&text).is_none()
                            && let Some(steps) = jarvis::learn::recall(&text)
                        {
                            jarvis::testhook::log_always("replay", format!("{} steps {text}", steps.len()));
                            task_now = Some((text.clone(), Instant::now(), true, false));
                            task_failed = false;
                            replay(control.clone(), steps, text.clone(), replay_tx.clone());
                            continue;
                        }
                        // 1.6.24 idea 21: a long web job runs in Jarvis's own browser window, behind his.
                        let bg = !show_me && !routed && jarvis::learn::wants_background(&text);
                        jarvis::learn::set_background(bg);
                        if bg {
                            jarvis::testhook::log_always("background", &text);
                        }
                        if !task_busy && !show_me && !routed {
                            jarvis::learn::begin(&text);
                            task_now = Some((text.clone(), Instant::now(), false, bg));
                            task_failed = false;
                        }
                        jarvis::control::pages::asked(&text);
                        confirm = (!show_me && jarvis::control::reflex_url(&text).is_some()).then(|| ("Opening it.", Instant::now()));
                        match jarvis::control::reflex_url(&text) {
                            Some(url) => jarvis::testhook::log_always("reflex", &url),
                            None => jarvis::testhook::log_always("claude", &text),
                        }
                        // 1.5.1: speaking while paused carries the held task on with the new words, never
                        // "Tap Resume" (Joel 19 Dec 2026: he had to say the task again).
                        // 1.6.20 idea 23: "what I copied" sends the copied text along with the task.
                        let send_only = jarvis::reply::is_send_word(&text);
                        let mut text = jarvis::clip::with_clipboard(text);
                        if show_me {
                            text = jarvis::showme::instruction(&text);
                        } else if let Some(note) = jarvis::showme::drawing_followup(&text, !jarvis::overlay::svgart::current_summary().is_empty()) {
                            jarvis::testhook::log_always("drawing_followup", &text);
                            text = note;
                        }
                        if early_task {
                            text.push_str("\n[Heard at a short pause: the person may still be talking. If these words are not yet a clear request, do nothing and send calls [] with say \"…\"; the rest of the sentence follows.]");
                        }
                        if send_only {
                            text.push_str(jarvis::reply::SEND_NOTE);
                        }
                        if !jarvis::speech::sir_wanted() {
                            text.push_str("\n[Do not call the person sir; plain short replies.]");
                        }
                        match control.command(text.clone()).await {
                            // Stopped too: said in the half second after a "stop", before resume_soon has run.
                            Err(refused) if jarvis::assist::resume_and_resend(&refused) => {
                                let _ = control.resume().await;
                                control.command(text).await
                            }
                            other => other,
                        }
                    } {
                        Ok(()) => {}
                        Err(ControlError::Blocked(_)) => {
                            let _ = app.overlay.heard("Paused. Tap Resume on the pill.".into()).await;
                        }
                        Err(error) => eprintln!("{error}"),
                    },
                }
            }
        }
        sync_wake(&engine, asleep, mic_muted, &mut wake_listening);
    }
    engine.set_listening(false);
    // 1.6.44 idea 37: keep what was in front when Jarvis closed, for "pick up where I left off".
    let front = app.desktop.foreground().await.ok().flatten().map(|w| match w.app {
        Some(a) => format!("{} ({a})", w.title),
        None => w.title,
    });
    jarvis::resume::on_exit(front.as_deref());
    Ok(())
}

/// 1.6.21: after a batch of inputs, keep the wake-word mic on while asleep (and off when muted or switched off).
fn sync_wake(engine: &Engine, asleep: bool, mic_muted: bool, wake_listening: &mut bool) {
    if !asleep {
        *wake_listening = false;
        return;
    }
    let want = !mic_muted && jarvis::speech::wake_wanted();
    if want != *wake_listening {
        engine.set_listening(want);
        *wake_listening = want;
    }
}

/// 1.6.24 idea 18: run remembered steps one after another through the same control path Claude's steps use.
/// Any step that is refused, cannot be confirmed or fails sends the words back for Claude.
fn replay(control: ControlHandle, steps: Vec<jarvis::control::Update>, text: String, back: mpsc::UnboundedSender<String>) {
    use jarvis::learn::Replayed;
    tokio::spawn(async move {
        jarvis::learn::set_replaying(true);
        let outcome = jarvis::learn::run_steps(&control, steps).await;
        jarvis::learn::set_replaying(false);
        // No brain turn ends a replay: say so, or the session stays Running for good.
        if outcome == Replayed::Done {
            let _ = control.replay_done().await;
        }
        jarvis::testhook::log_always("replay_done", match &outcome {
            Replayed::Done => "ok".to_string(),
            Replayed::Interrupted => "interrupted".to_string(),
            Replayed::Failed(why) => format!("failed: {why}"),
        });
        if matches!(outcome, Replayed::Failed(_)) {
            let _ = back.send(text);
        }
    });
}

/// 1.6.24 idea 19: while watching, each of the person's own clicks is noted with where it was and in which window.
/// Key presses only say "typed something" (the text itself is never kept).
fn watch_clicks(desktop: Arc<dyn DesktopBackend>) {
    tokio::spawn(async move {
        let mut events = desktop.events();
        while jarvis::learn::watching() {
            let next = tokio::time::timeout(Duration::from_secs(1), events.next()).await;
            let Ok(Some(Ok(event))) = next else { continue };
            if event.source != jarvis::desktop::InputSource::Physical {
                continue;
            }
            match event.kind {
                jarvis::desktop::InputKind::Button { button, pressed: true, on_overlay: false } => {
                    let (x, y) = cursor();
                    let window = desktop.foreground().await.ok().flatten().map(|w| w.title).unwrap_or_default();
                    let which = format!("{button:?}");
                    jarvis::learn::watched(jarvis::learn::click_words(&which, x, y, &window, None));
                }
                jarvis::desktop::InputKind::Key { pressed: true, .. } => {
                    jarvis::learn::watched("typed something (the same kind of text again)".into());
                }
                jarvis::desktop::InputKind::Scroll { delta } => {
                    jarvis::learn::watched(format!("scrolled {}", if delta < 0 { "down" } else { "up" }));
                }
                _ => {}
            }
        }
    });
}

fn cursor() -> (i32, i32) {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos writes the point it is given.
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}
