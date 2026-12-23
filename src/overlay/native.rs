//! Single owner for native windows. Present/hide/restore acknowledgements are
//! sent only after the platform call completes, including server round trips.

use std::{sync::mpsc, thread, time::Duration};
use tiny_skia::Pixmap;
use tokio::sync::{broadcast, oneshot};

use crate::settings::{self, Settings, Shortcut};

use super::{
    boxmode,
    menu::{self, MenuItem, SettingsHit},
    render::Renderer,
    *,
};

#[cfg(test)]
mod tests;

type ResultOf<T> = Result<T, OverlayError>;

pub(super) trait Surfaces {
    fn capture_excluded(&self) -> ResultOf<bool> {
        Ok(false)
    }
    fn workspace(&self) -> ResultOf<Rect>;
    /// The physical display hosting the Pill. Defaults to the whole
    /// workspace; platforms with several displays report the primary one
    /// so docking never lands in dead space between displays.
    fn pill_dock(&self) -> ResultOf<Rect> {
        self.workspace()
    }
    /// Extra backing pixels reserved below display cutouts or the menu bar
    /// above `pill_dock()`.
    fn pill_top_inset(&self) -> ResultOf<u32> {
        Ok(0)
    }
    fn draw(
        &mut self,
        canvas: Option<&Pixmap>,
        pill: &Pixmap,
        workspace: Rect,
        pill_bounds: Rect,
    ) -> ResultOf<()>;
    fn set_visible(&mut self, visible: bool) -> ResultOf<()>;
    fn set_editing(&mut self, editing: bool) -> ResultOf<()>;
    fn poll(&mut self) -> ResultOf<Vec<UiInput>>;

    /// Mouse position and left button state in virtual-desktop pixels, for menu hover and for
    /// closing the menu on an outside click.
    fn pointer(&self) -> Option<Pointer> {
        None
    }
    /// Work area (display minus taskbar) of the display nearest a point.
    fn work_area_at(&self, _x: i32, _y: i32) -> ResultOf<Rect> {
        self.pill_dock()
    }
    fn show_menu(&mut self, _image: &Pixmap, _bounds: Rect) -> ResultOf<()> {
        Ok(())
    }
    fn hide_menu(&mut self) -> ResultOf<()> {
        Ok(())
    }
    fn show_settings(&mut self, _image: &Pixmap, _bounds: Rect) -> ResultOf<()> {
        Ok(())
    }
    fn hide_settings(&mut self) -> ResultOf<()> {
        Ok(())
    }
    /// Registers Ctrl+D while Jarvis's box is open and releases it when it closes, so no other app loses it.
    fn set_box_hotkey(&mut self, _on: bool) -> ResultOf<()> {
        Ok(())
    }
    /// 1.6.16: Escape as a global key, registered only while Jarvis is listening (so other apps keep it otherwise).
    fn set_esc_hotkey(&mut self, _on: bool) -> ResultOf<()> {
        Ok(())
    }
    /// The drawing layer: a workspace-sized image of every drawing, click-through. `None` hides it.
    fn draw_drawings(&mut self, _image: Option<&Pixmap>, _workspace: Rect) -> ResultOf<()> {
        Ok(())
    }
    /// The small X chip over a hovered drawing (the only part of the drawing layer that takes clicks).
    fn show_x(&mut self, _image: &Pixmap, _bounds: Rect) -> ResultOf<()> {
        Ok(())
    }
    /// Draw (or with None remove) the companion pointer picture at its desktop bounds.
    fn draw_pointer(&mut self, _image: Option<(&Pixmap, Rect)>) -> ResultOf<()> {
        Ok(())
    }
    /// 1.6.20: show the four edge-glow strips (empty hides them).
    fn edge_glow(&mut self, _strips: &[(Pixmap, Rect)]) -> ResultOf<()> {
        Ok(())
    }
    fn hide_x(&mut self) -> ResultOf<()> {
        Ok(())
    }
    /// Whether the open shortcut was registered as a global hotkey.
    fn hotkey_registered(&self) -> bool {
        false
    }
    /// Move the global hotkey to another shortcut at once. On failure the old one stays and the text says why.
    fn set_shortcut(&mut self, _shortcut: Shortcut) -> Result<(), String> {
        Ok(())
    }
    /// The shortcut actually registered (the saved one, or Ctrl+Space when that was refused).
    fn active_shortcut(&self, saved: Shortcut) -> Shortcut {
        saved
    }
    /// A plain sentence when the saved shortcut could not be used at start up.
    fn hotkey_note(&self) -> Option<String> {
        None
    }
    /// Give the settings window the keyboard (for typing the instructions), or let go of it.
    fn focus_settings(&mut self, _on: bool) -> ResultOf<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pointer {
    pub x: i32,
    pub y: i32,
    pub left_down: bool,
}

pub(super) enum UiInput {
    Click(i32, i32),
    Text(String),
    Backspace,
    Enter,
    Escape,
    FocusLost,
    Redraw,
    /// Right click on the pill, at this screen position.
    RightClick(i32, i32),
    /// The pill was dragged and dropped with its top-left corner here.
    Dragged(i32, i32),
    /// Ctrl+Space (WM_HOTKEY delivered to the overlay thread).
    Hotkey,
    /// Ctrl+D (only registered while the box is open).
    SwitchMode,
    /// 1.6.16: Ctrl+Shift+Space, always registered: wake Jarvis and listen.
    Summon,
    /// 1.6.16: Escape while listening (global key): same as saying "dismiss Jarvis".
    EscKey,
    /// Click inside the menu window, local pixels.
    MenuClick(i32, i32),
    /// Click inside the settings window, local pixels.
    SettingsClick(i32, i32),
    /// Click on the X chip of the hovered drawing.
    DrawingX,
    /// 1.6.19 tray menu: Wake Jarvis, Quit, or a recent task to run again.
    TrayWake,
    TrayQuit,
    TrayRun(String),
    /// 1.6.20: Ctrl+Shift+M, always registered: microphone off / on.
    MicMute,
}

/// Jarvis 1.2.0 (CI suite G, 18 Dec 2026): a shortcut press in the first ~2 s after launch, before Jarvis's
/// main loop subscribes, was broadcast to nobody and lost. A listen toggle sent with no subscriber is kept
/// (at most 4) and handed to the first stream, so a press right after launch still opens listening.
#[derive(Clone)]
pub(super) struct Events(
    broadcast::Sender<Result<OverlayEvent, String>>,
    std::sync::Arc<std::sync::Mutex<Vec<OverlayEvent>>>,
);

impl Default for Events {
    fn default() -> Self {
        Self(broadcast::channel(64).0, Default::default())
    }
}

impl Events {
    pub(super) fn send(&self, event: OverlayEvent) {
        let mut early = self.1.lock().unwrap();
        if self.0.receiver_count() == 0 && matches!(event, OverlayEvent::ToggleListen | OverlayEvent::Summon | OverlayEvent::ShortcutKey) {
            if early.len() < 4 {
                early.push(event);
            }
            return;
        }
        drop(early);
        let _ = self.0.send(Ok(event));
    }

    pub(super) fn stream(&self) -> BoxStream<'static, ResultOf<OverlayEvent>> {
        // Subscribe and take the kept presses under the same lock, so none is lost or repeated.
        let (rx, early) = {
            let mut early = self.1.lock().unwrap();
            (self.0.subscribe(), std::mem::take(&mut *early))
        };
        let early = futures::stream::iter(early.into_iter().map(Ok::<_, OverlayError>));
        let live = futures::stream::unfold(rx, |mut rx| async move {
            let item = match rx.recv().await {
                Ok(value) => value.map_err(OverlayError::Backend),
                Err(broadcast::error::RecvError::Closed) => return None,
                Err(error) => Err(OverlayError::Backend(error.to_string())),
            };
            Some((item, rx))
        });
        Box::pin(futures::StreamExt::chain(early, live))
    }
}

enum Command {
    Present(Scene),
    Hide,
    Restore,
    Voice(VoiceView),
    Heard(String),
    Mode(bool),
    Info(SettingsInfo),
    Reply(String),
    Style(StyleChange),
    /// 1.6.5: parts of a drawing Claude is still writing, shown over the current scene until the owner presents again.
    Preview(Vec<OverlayShape>),
    /// 1.6.16: asleep (every window hidden) or awake.
    Sleep(bool),
}

/// 1.6.5 (Joel 20 Dec 2026: the rocket took ~4.7 s from his last word to appear; "shapes appear while Claude is still
/// writing"): the brain sends each finished part of a streaming SVG here. Fire and forget; the owner's next present
/// (the finished drawing, same names) replaces it.
/// OWNER: overlay/native.rs TEST: cargo test --lib preview_parts_
static PREVIEW: std::sync::Mutex<Option<mpsc::Sender<Request>>> = std::sync::Mutex::new(None);

pub fn preview(shapes: Vec<OverlayShape>) -> bool {
    let Ok(guard) = PREVIEW.lock() else { return false };
    let Some(tx) = guard.as_ref() else { return false };
    let (done, _ack) = oneshot::channel();
    tx.send((Command::Preview(shapes), done)).is_ok()
}

/// Put a line on the pill from another thread. Fire and forget.
fn say(text: String) {
    let Ok(guard) = PREVIEW.lock() else { return };
    let Some(tx) = guard.as_ref() else { return };
    let (done, _ack) = oneshot::channel();
    let _ = tx.send((Command::Heard(text), done));
}

/// A drawing keeps its animation clock while this stays the same: a new motion or new picture restarts it.
fn age_key(i: usize, s: &OverlayShape) -> String {
    match s {
        OverlayShape::Svg(o) => format!("svg:{}:{:?}:{}", o.id, o.motions, o.body.len()),
        _ => format!("#{i}"),
    }
}

/// The scene with preview parts laid over it: a part replaces an object of the same name.
/// 1.6.26 (FIX-CLASS drawing-stacks-on-old-drawing): a drawing being written is a new picture, so the preview hides
/// every older SVG object (the finished draw decides: add:true brings the old parts back).
/// OWNER: overlay/native.rs TEST: cargo test --lib preview_hides_old_drawing
pub(crate) fn with_preview(mut scene: Scene, shapes: Vec<OverlayShape>) -> Scene {
    if shapes.iter().any(|s| matches!(s, OverlayShape::Svg(_))) {
        scene.shapes.retain(|s| !matches!(s, OverlayShape::Svg(_)));
    }
    scene.shapes.extend(shapes);
    scene
}

type Request = (Command, oneshot::Sender<ResultOf<()>>);

pub struct NativeOverlay {
    requests: Option<mpsc::Sender<Request>>,
    events: Events,
    worker: Option<thread::JoinHandle<()>>,
}

fn closed() -> OverlayError {
    OverlayError::Unavailable("overlay thread".into())
}

impl NativeOverlay {
    pub fn new() -> ResultOf<Self> {
        Self::with_top_offset(DEFAULT_TOP_OFFSET)
    }

    pub fn with_top_offset(top_offset: u32) -> ResultOf<Self> {
        #[cfg(target_os = "windows")]
        {
            Self::start(win32::Windows::new, top_offset, true)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = top_offset;
            Err(OverlayError::Unavailable(
                "The Jarvis overlay is Windows only".into(),
            ))
        }
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    fn start<S: Surfaces + 'static>(
        create: fn() -> ResultOf<S>,
        top_offset: u32,
        voice_mode: bool,
    ) -> ResultOf<Self> {
        let (ready, started) = mpsc::sync_channel(1);
        let (tx, rx) = mpsc::channel::<Request>();
        let events = Events::default();
        let sink = events.clone();
        let worker = thread::Builder::new()
            .name("jarvis-overlay".into())
            .spawn(move || {
                let windows = match create() {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let mut hud = Hud::with_top_offset(windows, sink.clone(), top_offset);
                hud.voice_mode = voice_mode;
                hud.info.hotkey_ok = hud.windows.hotkey_registered();
                hud.start_settings();
                if ready.send(Ok(())).is_err() {
                    return;
                }
                loop {
                    let request = rx.recv_timeout(Duration::from_millis(8));
                    if matches!(request, Err(mpsc::RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    // Resolve pending clicks against the scene the person saw,
                    // before swapping review IDs or hiding the surfaces.
                    if let Err(e) = hud.poll() {
                        let _ = sink.0.send(Err(e.to_string()));
                        break;
                    }
                    if let Ok((command, done)) = request {
                        let _ = done.send(hud.request(command));
                    }
                }
                let _ = hud.windows.set_editing(false);
            })
            .map_err(|e| OverlayError::Unavailable(e.to_string()))?;
        started.recv().map_err(|_| closed())??;
        if let Ok(mut p) = PREVIEW.lock() {
            *p = Some(tx.clone());
        }
        Ok(Self {
            requests: Some(tx),
            events,
            worker: Some(worker),
        })
    }

    fn request(&self, command: Command) -> BoxFuture<'_, ResultOf<()>> {
        Box::pin(async move {
            let (done, ack) = oneshot::channel();
            self.requests
                .as_ref()
                .ok_or_else(closed)?
                .send((command, done))
                .map_err(|_| closed())?;
            ack.await.map_err(|_| closed())?
        })
    }
}

impl Drop for NativeOverlay {
    fn drop(&mut self) {
        self.requests.take();
        // 1.6.5: the preview sender would keep the overlay thread alive past drop.
        if let Ok(mut p) = PREVIEW.lock() {
            p.take();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Overlay for NativeOverlay {
    fn present(&self, scene: Scene) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Present(scene))
    }
    fn events(&self) -> BoxStream<'static, ResultOf<OverlayEvent>> {
        self.events.stream()
    }
    fn hide_for_capture(&self) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Hide)
    }
    fn restore_after_capture(&self) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Restore)
    }
    fn sleep(&self, asleep: bool) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Sleep(asleep))
    }
    fn voice(&self, view: VoiceView) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Voice(view))
    }
    fn input_mode(&self, typing: bool) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Mode(typing))
    }
    fn heard(&self, text: String) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Heard(text))
    }
    fn reply(&self, text: String) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Reply(text))
    }
    fn style(&self, change: StyleChange) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Style(change))
    }
    fn settings_info(&self, info: SettingsInfo) -> BoxFuture<'_, ResultOf<()>> {
        self.request(Command::Info(info))
    }
}

/// 1.6.16: set before the overlay starts when Jarvis starts asleep (at Windows login), so the pill never flashes up.
pub static START_ASLEEP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How long heard words stay on the pill.
const HEARD_FOR: Duration = Duration::from_secs(4);
const LOG_LINES: usize = 50;

#[derive(Clone, Copy)]
struct MenuState {
    bounds: Rect,
    hover: Option<usize>,
}

struct Hud<S> {
    windows: S,
    events: Events,
    renderer: Renderer,
    scene: Option<Scene>,
    workspace: Rect,
    layout: Option<PillLayout>,
    hidden: usize,
    /// 1.6.16: asleep until the shortcut wakes it (started at login, or dismissed): every window hidden.
    asleep: bool,
    /// 1.6.20: the edge glow now on screen (colour), so it is repainted only when it changes.
    edge: Option<(u8, u8, u8)>,
    editing: bool,
    command: String,
    countdown: Option<String>,
    answered: Option<u64>,
    top_offset: u32,
    /// Voice build: compact dark pill, taps toggle listening, no typing box.
    voice_mode: bool,
    voice: VoiceView,
    /// The box's mode as the controller last said it (typing or talking), and whether the typing box is live now.
    typing_mode: bool,
    typing: bool,
    /// What was typed and not sent. Survives switching to voice and closing the box.
    draft: String,
    heard: Option<(String, Instant)>,
    log: Vec<String>,
    info: SettingsInfo,
    /// Where the person put the pill (a top corner, top-centre, or a free spot). Remembered across restarts.
    user_pos: Option<menu::PillSpot>,
    menu: Option<MenuState>,
    settings: Option<Rect>,
    pointer_was_down: bool,
    /// Claude's reply, drawn as a text item on the drawing layer (not on the pill).
    reply: Option<String>,
    style: Style,
    /// Where each drawing sits right now (desktop pixels), and which one the pointer is over.
    items: Vec<drawing::Item>,
    hover: Option<usize>,
    x_shown: Option<Rect>,
    /// Jarvis's own pointer ring, trail and click pulse (own layer, not scene shapes).
    fx: super::pointerfx::Fxs,
    /// What the drawing layer was last painted from, so an unchanged scene is not repainted.
    drawn: Option<(Vec<OverlayShape>, Rect, Rect, Option<String>, Style)>,
    /// Jarvis 1.5.0: when each drawing appeared (so a flame flickers and a rocket slides from its own start),
    /// when the animated frame was last painted, and whether the last one was still moving.
    born: Vec<std::time::Instant>,
    born_keys: Vec<String>,
    last_art: std::time::Instant,
    /// Jarvis 1.6.12: the wait before the next animated repaint, grown when a repaint is slow (see tick_art).
    art_gap: std::time::Duration,
    art_live: bool,
    /// The saved choices shown in the settings window (read when it opens, written at each click or key).
    cfg: Settings,
    /// A plain sentence shown in the settings window (a refused shortcut, a bad value in the file).
    note: Option<String>,
    /// The instructions box has the keyboard.
    settings_typing: bool,
    /// Idle pill wording that names the chosen shortcut.
    hint: String,
}

impl<S: Surfaces> Hud<S> {
    #[cfg(test)]
    fn new(windows: S, events: Events) -> Self {
        Self::with_top_offset(windows, events, DEFAULT_TOP_OFFSET)
    }

    fn with_top_offset(windows: S, events: Events, top_offset: u32) -> Self {
        Self {
            windows,
            events,
            renderer: Renderer::new(),
            scene: None,
            workspace: Rect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            layout: None,
            hidden: 0,
            asleep: START_ASLEEP.load(std::sync::atomic::Ordering::Relaxed),
            edge: None,
            editing: false,
            command: String::new(),
            countdown: None,
            answered: None,
            top_offset,
            voice_mode: false,
            voice: VoiceView::default(),
            typing_mode: false,
            typing: false,
            draft: String::new(),
            heard: None,
            log: Vec::new(),
            info: SettingsInfo::default(),
            user_pos: load_spot(),
            menu: None,
            settings: None,
            pointer_was_down: false,
            reply: None,
            style: Style::default(),
            items: Vec::new(),
            hover: None,
            x_shown: None,
            fx: super::pointerfx::Fxs::new(),
            drawn: None,
            born: Vec::new(),
            born_keys: Vec::new(),
            last_art: std::time::Instant::now(),
            art_gap: ART_GAP_MIN,
            art_live: false,
            cfg: Settings::default(),
            note: None,
            settings_typing: false,
            hint: menu::HINT_IDLE.to_string(),
        }
    }

    fn request(&mut self, command: Command) -> ResultOf<()> {
        match command {
            Command::Present(scene) => self.present(scene),
            Command::Preview(shapes) => match self.scene.clone() {
                Some(scene) => {
                    crate::testhook::log_always("svg_preview_shown", shapes.len());
                    self.present(with_preview(scene, shapes))
                }
                None => Ok(()),
            },
            Command::Voice(view) => {
                self.voice = view;
                self.apply_box();
                self.refresh()
            }
            Command::Mode(typing) => {
                self.typing_mode = typing;
                self.apply_box();
                self.refresh()
            }
            Command::Heard(text) => {
                let text = text.trim().to_string();
                if !text.is_empty() {
                    self.log.push(text.clone());
                    if self.log.len() > LOG_LINES {
                        self.log.remove(0);
                    }
                    self.heard = Some((text, Instant::now()));
                }
                self.refresh()
            }
            Command::Reply(text) => {
                let text = text.trim().to_string();
                self.reply = (!text.is_empty()).then_some(text);
                self.hover = None;
                crate::testhook::log_always(
                    "reply",
                    format!("text={:?} color={:?} size={}", self.reply.as_deref().unwrap_or(""), self.style.color, self.style.size),
                );
                self.refresh()
            }
            Command::Style(change) => {
                self.style.apply(&change);
                crate::testhook::log_always("style", format!("color={:?} size={}", self.style.color, self.style.size));
                self.refresh()
            }
            Command::Info(info) => {
                // The hotkey result belongs to the overlay thread; only the model line comes from outside.
                self.info.model = info.model;
                self.refresh()
            }
            Command::Hide => {
                // Native exclusion keeps the HUD interactive during capture.
                if self.windows.capture_excluded()? {
                    return Ok(());
                }
                if self.hidden == 0 && self.scene.is_some() {
                    self.close_menu()?;
                    self.close_settings()?;
                    if self.editing || self.typing {
                        self.windows.set_editing(false)?;
                    }
                    self.windows.set_visible(false)?;
                    self.x_shown = None;
                }
                self.hidden += 1;
                Ok(())
            }
            Command::Sleep(asleep) => {
                if asleep == self.asleep {
                    return Ok(());
                }
                self.asleep = asleep;
                crate::testhook::log_always("sleep", if asleep { "on" } else { "off" });
                if self.hidden == 0 && self.scene.is_some() {
                    if asleep {
                        self.close_menu()?;
                        self.close_settings()?;
                        if self.editing || self.typing {
                            self.windows.set_editing(false)?;
                        }
                        self.windows.set_visible(false)?;
                        self.x_shown = None;
                    } else {
                        self.windows.set_visible(true)?;
                        if self.editing || self.typing {
                            self.windows.set_editing(true)?;
                        }
                    }
                }
                self.apply_box();
                if asleep {
                    self.sync_edge()
                } else {
                    self.refresh()
                }
            }
            Command::Restore => {
                if self.hidden == 1 && self.scene.is_some() && !self.asleep {
                    self.windows.set_visible(true)?;
                    if self.editing || self.typing {
                        self.windows.set_editing(true)?;
                    }
                }
                self.hidden = self.hidden.saturating_sub(1);
                Ok(())
            }
        }
    }

    fn present(&mut self, scene: Scene) -> ResultOf<()> {
        let workspace = self.windows.workspace()?;
        let dock = self.windows.pill_dock()?;
        let top_offset = self
            .top_offset
            .saturating_add(self.windows.pill_top_inset()?);
        let editing = scene.pill == PillState::Editing;
        if !editing {
            self.command.clear();
        }
        let layout = if self.voice_mode {
            self.sync_view(&scene.pill);
            let layout = self.voice_layout(&scene, dock, top_offset, workspace);
            let pill = self.renderer.pill(&scene.pill, &layout, &self.command)?;
            self.windows.draw(None, &pill, workspace, layout.bounds)?;
            self.paint_drawings(&scene, workspace, dock, false)?;
            layout
        } else if workspace == self.workspace
            && self
                .scene
                .as_ref()
                .is_some_and(|old| old.bounds == scene.bounds && old.shapes == scene.shapes)
        {
            let layout = PillLayout::with_top_offset(&scene, dock, top_offset);
            let pill = self.renderer.pill(&scene.pill, &layout, &self.command)?;
            self.windows.draw(None, &pill, workspace, layout.bounds)?;
            layout
        } else {
            let frame = self
                .renderer
                .render(&scene, workspace, dock, &self.command, top_offset)?;
            self.windows.draw(
                Some(&frame.canvas),
                &frame.pill,
                workspace,
                frame.layout.bounds,
            )?;
            frame.layout
        };
        if self.hidden == 0 && !self.asleep {
            if self.scene.is_none() {
                self.windows.set_visible(true)?;
            }
            if editing != self.editing {
                // Only the controller's Editing scene acknowledges that automation
                // has paused. BeginEdit itself never takes keyboard focus.
                self.windows.set_editing(editing)?;
            }
        }
        if !matches!(scene.pill, PillState::Reviewing(_)) {
            self.answered = None;
        }
        self.countdown = scene.pill.countdown(Instant::now());
        self.editing = editing;
        self.workspace = workspace;
        if crate::testhook::enabled() {
            let b = layout.bounds;
            let global = |r: Option<Rect>| {
                r.map_or_else(
                    || "-".to_string(),
                    |r| format!("{},{},{},{}", b.x + r.x, b.y + r.y, r.width, r.height),
                )
            };
            crate::testhook::log(
                "pill",
                format!(
                    "state={} bounds={},{},{},{} stop={} confirm={} cancel={} countdown={}",
                    scene.pill.status(),
                    b.x, b.y, b.width, b.height,
                    global(layout.stop), global(layout.confirm), global(layout.cancel),
                    self.countdown.as_deref().unwrap_or("-"),
                ),
            );
        }
        self.layout = Some(layout);
        self.scene = Some(scene);
        let _ = self.sync_edge();
        Ok(())
    }

    /// Repaint the drawing layer when what it shows has changed.
    fn ages(&mut self, shapes: &[OverlayShape]) -> Vec<f32> {
        // 1.6.0: a named SVG object keeps its age across edits that move it, and restarts it when an edit gives it a new
        // animation (so "make it spin" starts now). Other drawings keep the age of their place in the list.
        let now = std::time::Instant::now();
        let old: std::collections::HashMap<String, std::time::Instant> =
            self.born_keys.drain(..).zip(self.born.drain(..)).collect();
        for (i, s) in shapes.iter().enumerate() {
            let k = age_key(i, s);
            self.born.push(old.get(&k).copied().unwrap_or(now));
            self.born_keys.push(k);
        }
        self.born.iter().map(|b| now.duration_since(*b).as_secs_f32()).collect()
    }

    /// A flame flickers and a rocket slides: repaint the drawing layer about 15 times a second while any
    /// drawing is still moving, and once more when it stops. Nothing animated, nothing repainted.
    fn tick_art(&mut self) -> ResultOf<()> {
        if self.hidden != 0 || self.last_art.elapsed() < self.art_gap {
            return Ok(());
        }
        let Some(scene) = self.scene.clone() else { return Ok(()) };
        if !scene.shapes.iter().any(OverlayShape::is_art) {
            self.art_live = false;
            return Ok(());
        }
        let ages = self.ages(&scene.shapes);
        let live = scene.shapes.iter().zip(&ages).any(|(s, a)| s.animating(*a));
        if !live && !self.art_live {
            return Ok(());
        }
        self.art_live = live;
        self.last_art = std::time::Instant::now();
        let workspace = self.windows.workspace()?;
        let dock = self.windows.pill_dock()?;
        let started = std::time::Instant::now();
        let out = self.paint_drawings(&scene, workspace, dock, true);
        self.art_gap = art_gap_after(started.elapsed());
        out
    }

    /// Repaint the drawing layer when what it shows has changed.
    fn paint_drawings(&mut self, scene: &Scene, workspace: Rect, dock: Rect, force: bool) -> ResultOf<()> {
        let key = (scene.shapes.clone(), scene.bounds, workspace, self.reply.clone(), self.style);
        if !force && self.drawn.as_ref() == Some(&key) {
            return Ok(());
        }
        let ages = self.ages(&scene.shapes);
        self.art_live = scene.shapes.iter().zip(&ages).any(|(s, a)| s.animating(*a));
        self.items = drawing::layout(&scene.shapes, scene.bounds, workspace, dock, self.reply.as_deref(), self.style);
        if self.items.is_empty() {
            self.windows.draw_drawings(None, workspace)?;
        } else {
            let image = self.renderer.drawings(scene, &self.items, workspace, self.style, &ages)?;
            self.windows.draw_drawings(Some(&image), workspace)?;
        }
        if crate::testhook::enabled() && !force {
            let list = self
                .items
                .iter()
                .map(|i| format!("{}@{},{},{},{}", match i.kind {
                    drawing::ItemKind::Shape(n) => match scene.shapes[n] {
                        OverlayShape::Circle { .. } => "circle",
                        OverlayShape::Box { .. } => "rect",
                        OverlayShape::Arrow { .. } => "arrow",
                        OverlayShape::Label { .. } => "label",
                        OverlayShape::Point { .. } => "point",
                        OverlayShape::Text { .. } => "text",
                        OverlayShape::Art { .. } => "art",
                        OverlayShape::Svg(_) => "svg",
                        OverlayShape::Edit(_) => "edit",
                    },
                    drawing::ItemKind::Reply => "reply",
                }, i.bbox.x, i.bbox.y, i.bbox.width, i.bbox.height))
                .collect::<Vec<_>>()
                .join(" ");
            crate::testhook::log_always("drawings", format!("count={} items={}", self.items.len(), list));
        }
        if self.hover.is_some_and(|h| h >= self.items.len()) {
            self.hover = None;
        }
        self.drawn = Some(key);
        Ok(())
    }

    /// Hover over a drawing shows its X; moving away hides it.
    fn poll_drawings(&mut self) -> ResultOf<()> {
        if self.items.is_empty() || self.hidden != 0 || self.asleep {
            if self.x_shown.take().is_some() {
                self.hover = None;
                self.windows.hide_x()?;
            }
            return Ok(());
        }
        let Some(pointer) = self.windows.pointer() else {
            return Ok(());
        };
        let hover = drawing::hover_at(&self.items, self.hover, self.workspace, pointer.x, pointer.y);
        self.hover = hover;
        match hover {
            Some(i) => {
                let at = drawing::x_rect(self.items[i].bbox, self.workspace);
                if self.x_shown != Some(at) {
                    let chip = self.renderer.x_chip()?;
                    self.windows.show_x(&chip, at)?;
                    self.x_shown = Some(at);
                    crate::testhook::log_always("drawing_x", format!("i={} bounds={},{},{},{}", i, at.x, at.y, at.width, at.height));
                }
            }
            None => {
                if self.x_shown.take().is_some() {
                    self.windows.hide_x()?;
                }
            }
        }
        Ok(())
    }

    /// The person clicked the X: remove just that drawing.
    fn dismiss_hovered(&mut self) -> ResultOf<()> {
        let Some(i) = self.hover.take() else {
            return Ok(());
        };
        self.x_shown = None;
        self.windows.hide_x()?;
        let Some(item) = self.items.get(i) else {
            return Ok(());
        };
        match item.kind {
            drawing::ItemKind::Reply => {
                self.reply = None;
                crate::testhook::log_always("drawing_removed", "reply");
            }
            drawing::ItemKind::Shape(n) => {
                if let Some(scene) = &mut self.scene
                    && n < scene.shapes.len()
                {
                    scene.shapes.remove(n);
                    if n < self.born.len() {
                        self.born.remove(n);
                        if n < self.born_keys.len() {
                            self.born_keys.remove(n);
                        }
                    }
                }
                crate::testhook::log_always("drawing_removed", format!("shape={n}"));
                self.events.send(OverlayEvent::DismissShape(n));
            }
        }
        self.refresh()
    }

    /// Redraw everything voice-related after a state change.
    fn sync_edge(&mut self) -> ResultOf<()> {
        let want = super::edge::wanted(self.asleep, self.voice.listening, self.scene.as_ref().map(|s| &s.pill));
        if want == self.edge {
            return Ok(());
        }
        self.edge = want;
        crate::testhook::log_always("edge_glow", format!("{want:?}"));
        let strips = match want {
            Some(rgb) => super::edge::strips(self.windows.pill_dock()?, rgb),
            None => Vec::new(),
        };
        self.windows.edge_glow(&strips)
    }

    fn refresh(&mut self) -> ResultOf<()> {
        let _ = self.sync_edge();
        if let Some(scene) = self.scene.clone() {
            self.present(scene)?;
        }
        self.redraw_settings()
    }

    fn fresh_heard(&self) -> Option<&str> {
        self.heard
            .as_ref()
            .filter(|(_, at)| at.elapsed() < HEARD_FOR)
            .map(|(text, _)| text.as_str())
    }

    /// Opens or closes what the box needs from Windows: Ctrl+D while it is open, keyboard focus while typing.
    fn apply_box(&mut self) {
        if !self.voice_mode {
            return;
        }
        let open = self.voice.listening;
        let typing = open && self.typing_mode;
        if let Err(error) = self.windows.set_box_hotkey(open) {
            tracing::warn!(target: "jarvis::overlay", "Ctrl+D: {error}");
        }
        if let Err(error) = self.windows.set_esc_hotkey(open && !typing && !self.asleep) {
            tracing::warn!(target: "jarvis::overlay", "Escape key: {error}");
        }
        if typing != self.typing {
            self.typing = typing;
            if self.hidden == 0
                && let Err(error) = self.windows.set_editing(typing)
            {
                tracing::warn!(target: "jarvis::overlay", "typing box focus: {error}");
            }
            crate::testhook::log_always("box", if typing { "typing" } else if open { "voice" } else { "closed" });
        }
    }

    /// Leaves typing for good reason (sent, Escape, focus lost): hands focus back and keeps the draft.
    fn end_typing(&mut self) {
        if self.typing {
            self.typing = false;
            if self.hidden == 0
                && let Err(error) = self.windows.set_editing(false)
            {
                tracing::warn!(target: "jarvis::overlay", "typing box focus: {error}");
            }
        }
    }

    fn note_draft(&self) {
        crate::testhook::log("draft", &self.draft);
    }

    fn sync_view(&mut self, state: &PillState) -> bool {
        let mut view = menu::pill_view_with_hint(state, &self.voice, self.fresh_heard(), &self.hint);
        boxmode::adjust(&mut view, self.voice.listening, self.typing_mode, &self.draft, self.voice.hearing);
        let changed = view != self.renderer.view;
        if changed {
            crate::testhook::log("view", format!("status={:?} field={:?}", view.status, view.field));
        }
        self.renderer.view = view;
        changed
    }

    fn voice_layout(&self, scene: &Scene, dock: Rect, top_offset: u32, workspace: Rect) -> PillLayout {
        let mut layout = if scene.pill.is_compact() {
            PillLayout::compact(scene, dock, top_offset)
        } else {
            PillLayout::with_top_offset(scene, dock, top_offset)
        };
        if let Some(spot) = self.user_pos {
            layout.bounds = menu::place_spot(spot, layout.bounds, dock, workspace, top_offset);
        }
        layout
    }

    fn open_menu(&mut self, x: i32, y: i32) -> ResultOf<()> {
        let Some(layout) = &self.layout else {
            return Ok(());
        };
        let work = self.windows.work_area_at(x, y)?;
        let bounds = menu::place_menu(layout.bounds, (x, y), menu::menu_size(), work);
        let shortcut = self.windows.active_shortcut(self.cfg.shortcut());
        let image = self.renderer.menu(None, self.voice.listening, shortcut)?;
        self.windows.show_menu(&image, bounds)?;
        crate::testhook::log_always("menu", format!("{},{},{},{}", bounds.x, bounds.y, bounds.width, bounds.height));
        self.pointer_was_down = self.windows.pointer().is_some_and(|p| p.left_down);
        self.menu = Some(MenuState { bounds, hover: None });
        Ok(())
    }

    fn close_menu(&mut self) -> ResultOf<()> {
        if self.menu.take().is_some() {
            self.windows.hide_menu()?;
        }
        Ok(())
    }

    /// At start up: read the file, tell the person plainly about anything that fell back, name the shortcut.
    fn start_settings(&mut self) {
        let (cfg, mut notes) = settings::load_checked();
        notes.extend(self.windows.hotkey_note());
        self.hint = menu::hint_for(self.windows.active_shortcut(cfg.shortcut()));
        for note in &notes {
            crate::testhook::log_always("settings_note", note);
        }
        self.cfg = cfg;
        self.note = (!notes.is_empty()).then(|| notes.join(" "));
    }

    fn open_settings(&mut self) -> ResultOf<()> {
        let bounds = menu::settings_bounds(self.windows.pill_dock()?);
        crate::testhook::log_always("settings", format!("{},{},{},{}", bounds.x, bounds.y, bounds.width, bounds.height));
        // What the file says now (the person may have edited it by hand).
        let (cfg, notes) = settings::load_checked();
        self.cfg = cfg;
        if !notes.is_empty() {
            self.note = Some(notes.join(" "));
        }
        self.settings_typing = false;
        self.settings = Some(bounds);
        if crate::testhook::enabled() {
            let at = |r: Rect| format!("{},{},{},{}", bounds.x + r.x, bounds.y + r.y, r.width, r.height);
            for (hit, r) in menu::settings_controls() {
                let name = match hit {
                    SettingsHit::Shortcut(s) => format!("shortcut:{}", s.key()),
                    SettingsHit::Speed(s) => format!("speed:{}", s.key()),
                    SettingsHit::Model(m) => format!("model:{}", m.key()),
                    SettingsHit::FollowMe(on) => format!("follow_me:{}", if on { "on" } else { "off" }),
                    SettingsHit::Instructions => "instructions".to_string(),
                    SettingsHit::Close => "close".to_string(),
                    SettingsHit::ToggleListen => "toggle".to_string(),
                };
                crate::testhook::log_always("settings_ctl", format!("{name}={}", at(r)));
            }
        }
        self.redraw_settings()
    }

    fn redraw_settings(&mut self) -> ResultOf<()> {
        let Some(bounds) = self.settings else {
            return Ok(());
        };
        let active = self.windows.active_shortcut(self.cfg.shortcut());
        let view = menu::SettingsView { settings: self.cfg.clone(), active, note: self.note.clone(), typing: self.settings_typing };
        let image = self.renderer.settings(&self.info, self.voice.listening, &self.log, &view)?;
        self.windows.show_settings(&image, bounds)
    }

    /// Save now. A change made in the window applies to the next task (the brain and the pace read the file).
    fn save_settings(&mut self, what: &str, value: &str) {
        match settings::save(&self.cfg) {
            Ok(()) => crate::testhook::log_always("settings_saved", format!("{what}={value}")),
            Err(message) => self.note = Some(message),
        }
    }

    fn settings_click(&mut self, hit: SettingsHit) -> ResultOf<()> {
        if hit != SettingsHit::Instructions && self.settings_typing {
            self.settings_typing = false;
            self.windows.focus_settings(false)?;
        }
        match hit {
            SettingsHit::Close => return self.close_settings(),
            SettingsHit::ToggleListen => self.emit(OverlayEvent::ToggleListen)?,
            SettingsHit::Shortcut(shortcut) => match self.windows.set_shortcut(shortcut) {
                Ok(()) => {
                    self.cfg.shortcut = Some(shortcut.key().into());
                    self.hint = menu::hint_for(shortcut);
                    self.info.hotkey_ok = self.windows.hotkey_registered();
                    self.note = Some(format!("Jarvis now opens with {}.", shortcut.label()));
                    self.save_settings("shortcut", shortcut.key());
                    self.refresh()?;
                }
                Err(message) => self.note = Some(message),
            },
            SettingsHit::Speed(speed) => {
                self.cfg.action_speed = Some(speed.key().into());
                self.note = None;
                self.save_settings("action_speed", speed.key());
            }
            SettingsHit::Model(model) => {
                self.cfg.model = Some(model.key().into());
                self.note = None;
                self.save_settings("model", model.key());
            }
            SettingsHit::FollowMe(on) => {
                self.cfg.follow_me = Some(on);
                self.note = Some(if on { crate::ui_copy::FOLLOW_ME_NOTE_ON } else { crate::ui_copy::FOLLOW_ME_NOTE_OFF }.into());
                self.save_settings("follow_me", if on { "on" } else { "off" });
            }
            SettingsHit::Instructions => {
                self.settings_typing = true;
                self.windows.focus_settings(true)?;
            }
        }
        self.redraw_settings()
    }

    /// A key typed while the instructions box has the keyboard. Returns true if it was used.
    fn settings_key(&mut self, input: &UiInput) -> ResultOf<bool> {
        if !self.settings_typing || self.settings.is_none() {
            return Ok(false);
        }
        let mut text = self.cfg.instructions.clone().unwrap_or_default();
        match input {
            UiInput::Text(s) => text.extend(s.chars().filter(|c| !c.is_control())),
            UiInput::Enter => text.push('\n'),
            UiInput::Backspace => {
                text.pop();
            }
            UiInput::Escape => {
                self.settings_typing = false;
                self.windows.focus_settings(false)?;
                self.redraw_settings()?;
                return Ok(true);
            }
            _ => return Ok(false),
        }
        text = text.chars().take(2000).collect();
        self.cfg.instructions = (!text.is_empty()).then_some(text);
        let shown = self.cfg.instructions.clone().unwrap_or_default();
        self.save_settings("instructions", &shown);
        self.redraw_settings()?;
        Ok(true)
    }

    fn close_settings(&mut self) -> ResultOf<()> {
        if self.settings_typing {
            self.settings_typing = false;
            self.windows.focus_settings(false)?;
        }
        if self.settings.take().is_some() {
            self.windows.hide_settings()?;
        }
        Ok(())
    }

    /// Menu hover, and closing the menu when the person clicks anywhere else.
    fn poll_menu(&mut self) -> ResultOf<()> {
        let Some(menu) = self.menu else {
            return Ok(());
        };
        let Some(pointer) = self.windows.pointer() else {
            return Ok(());
        };
        let hover = menu::item_at(menu.bounds, pointer.x, pointer.y);
        if hover != menu.hover {
            let shortcut = self.windows.active_shortcut(self.cfg.shortcut());
            let image = self.renderer.menu(hover, self.voice.listening, shortcut)?;
            self.windows.show_menu(&image, menu.bounds)?;
            self.menu = Some(MenuState { hover, ..menu });
        }
        let pressed = pointer.left_down && !self.pointer_was_down;
        self.pointer_was_down = pointer.left_down;
        if pressed && !menu::contains(menu.bounds, pointer.x, pointer.y) {
            self.close_menu()?;
        }
        Ok(())
    }

    fn finish_edit(&mut self) -> ResultOf<String> {
        if self.editing {
            if self.hidden == 0 {
                self.windows.set_editing(false)?;
            }
            self.editing = false;
        }
        Ok(std::mem::take(&mut self.command))
    }

    fn emit(&mut self, event: OverlayEvent) -> ResultOf<()> {
        match event {
            OverlayEvent::ConfirmClicked(id) | OverlayEvent::CancelClicked(id) => {
                if self.answered == Some(id) {
                    return Ok(());
                }
                self.answered = Some(id);
            }
            OverlayEvent::StopClicked => {
                // A disappearing focus target must never swallow Stop.
                let result = self.finish_edit();
                self.events.send(event);
                return result.map(drop);
            }
            OverlayEvent::BeginEdit if self.editing => return Ok(()),
            _ => {}
        }
        self.events.send(event);
        Ok(())
    }

    /// Paint Jarvis's companion pointer from what the input layer reported since the last poll.
    fn poll_fx(&mut self) -> ResultOf<()> {
        let now = Instant::now();
        for fx in super::pointerfx::drain() {
            self.fx.feed(now, fx);
        }
        if self.hidden > 0 || self.asleep || !self.fx.active(now) {
            if self.fx.shown {
                self.windows.draw_pointer(None)?;
                self.fx.hidden();
            }
            return Ok(());
        }
        if !self.fx.due(now) {
            return Ok(());
        }
        let workspace = self.windows.workspace()?;
        match self.fx.render(now, workspace) {
            Some((image, bounds)) => {
                self.windows.draw_pointer(Some((&image, bounds)))?;
                self.fx.painted(now);
                crate::testhook::log("fx", format!("ring bounds={},{},{},{}", bounds.x, bounds.y, bounds.width, bounds.height));
            }
            None => {
                self.windows.draw_pointer(None)?;
                self.fx.hidden();
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> ResultOf<()> {
        let inputs = self.windows.poll()?;
        self.poll_menu()?;
        self.poll_drawings()?;
        self.tick_art()?;
        self.poll_fx()?;
        // A shortcut pressed before the first scene is still a press: hand it on.
        if self.scene.is_none() {
            for input in inputs {
                match input {
                    UiInput::Hotkey => self.emit(OverlayEvent::ShortcutKey)?,
                    UiInput::Summon => self.emit(OverlayEvent::Summon)?,
                    UiInput::MicMute => self.emit(OverlayEvent::MicMute)?,
                    _ => {}
                }
            }
            return Ok(());
        }
        let Some(scene) = &self.scene else {
            return Ok(());
        };
        let state = scene.pill.clone();
        let now = Instant::now();
        let countdown = state.countdown(now);
        let mut repaint = self.countdown != countdown;
        if self.voice_mode && self.sync_view(&state) {
            repaint = true; // heard words expired, or the wording changed
        }
        // An auto step (send, delete, purchase) is NOT cancelled at its deadline: the owner goes ahead then.
        if let PillState::Reviewing(prompt) = &state
            && now >= prompt.deadline
            && !prompt.auto
        {
            self.emit(OverlayEvent::CancelClicked(prompt.review_id))?;
        }
        for input in inputs {
            match input {
                UiInput::Redraw => {
                    let scene = self.scene.clone().unwrap();
                    self.present(scene)?;
                }
                UiInput::Click(x, y) => {
                    if let Some(event) = self
                        .layout
                        .as_ref()
                        .and_then(|layout| layout.hit_test(&state, x, y, Instant::now()))
                        && (self.hidden == 0 || event == OverlayEvent::StopClicked)
                    {
                        // A tap on the voice pill starts or stops listening; there is no typing box.
                        let event = if self.voice_mode && event == OverlayEvent::BeginEdit {
                            OverlayEvent::ToggleListen
                        } else {
                            event
                        };
                        self.emit(event)?;
                    }
                }
                UiInput::Hotkey => self.emit(OverlayEvent::ShortcutKey)?,
                UiInput::Summon => {
                    crate::testhook::log_always("summon", "ctrl+shift+space");
                    self.emit(OverlayEvent::Summon)?
                }
                UiInput::EscKey if self.voice.listening || !self.asleep => {
                    crate::testhook::log_always("esc_dismiss", "escape");
                    self.emit(OverlayEvent::DismissKey)?
                }
                UiInput::EscKey => {}
                UiInput::TrayWake => self.emit(OverlayEvent::Summon)?,
                UiInput::MicMute => {
                    crate::testhook::log_always("mic_mute_key", "ctrl+shift+m");
                    self.emit(OverlayEvent::MicMute)?
                }
                UiInput::TrayQuit => self.emit(OverlayEvent::Quit)?,
                UiInput::TrayRun(task) => {
                    crate::testhook::log_always("tray_run", &task);
                    self.emit(OverlayEvent::RunTask(task))?
                }
                UiInput::SwitchMode if self.voice.listening => {
                    crate::testhook::log_always("switch_mode", "ctrl+d");
                    self.emit(OverlayEvent::SwitchMode)?
                }
                UiInput::SwitchMode => {}
                UiInput::Dragged(x, y) => {
                    let size = self.layout.as_ref().map(|l| l.bounds).unwrap_or(Rect { x, y, width: 1, height: 1 });
                    let pill = Rect { x, y, ..size };
                    let monitor = self.windows.work_area_at(x + size.width as i32 / 2, y + size.height as i32 / 2)?;
                    let spot = menu::drop_spot(pill, monitor, self.windows.pill_dock()?);
                    self.user_pos = Some(spot);
                    save_spot(spot);
                    let scene = self.scene.clone().unwrap();
                    self.present(scene)?;
                }
                UiInput::RightClick(x, y) if self.hidden == 0 => {
                    if self.menu.is_some() {
                        self.close_menu()?;
                    } else {
                        self.open_menu(x, y)?;
                    }
                }
                UiInput::MenuClick(x, y) => {
                    if let Some(menu) = self.menu {
                        let item = menu::item_at(menu.bounds, menu.bounds.x + x, menu.bounds.y + y);
                        self.close_menu()?;
                        match item.map(|i| menu::ITEMS[i].0) {
                            Some(MenuItem::ToggleListen) => self.emit(OverlayEvent::ToggleListen)?,
                            Some(MenuItem::Settings) => self.open_settings()?,
                            Some(MenuItem::FollowMe) => {
                                self.cfg = settings::load();
                                let on = !self.cfg.follow_me();
                                self.cfg.follow_me = Some(on);
                                self.save_settings("follow_me", if on { "on" } else { "off" });
                                self.note = Some(if on { crate::ui_copy::FOLLOW_ME_NOTE_ON } else { crate::ui_copy::FOLLOW_ME_NOTE_OFF }.into());
                                if self.settings.is_some() {
                                    self.redraw_settings()?;
                                }
                            }
                            Some(MenuItem::SendTest) => {
                                // 1.5.3 (Joel 19 Dec 2026): uploads only on this click; Alan's server confirms in Discord.
                                crate::testhook::log_always("send_test", "clicked");
                                self.request(Command::Heard("Sending your last hour of Jarvis to Alan...".into()))?;
                                std::thread::spawn(|| match crate::testhook::send_last_test() {
                                    Ok(m) => say(m),
                                    Err(e) => {
                                        eprintln!("Jarvis: send last test failed: {e}");
                                        say("Could not send to Alan. Use Jarvis once, check the internet, then try again.".into());
                                    }
                                });
                            }
                            // 1.6.23 (Joel 20 Dec 2026 9:38pm: "I did Control + Shift + Space and Jarvis never popped up"):
                            // the pill's menu hides Jarvis (asleep, shortcut and "Jarvis" still wake it); only the tray's
                            // Quit ends the program.
                            Some(MenuItem::Quit) => {
                                crate::testhook::log_always("menu_hide", "asleep, Ctrl+Shift+Space wakes");
                                self.emit(OverlayEvent::DismissKey)?
                            }
                            None => {}
                        }
                    }
                }
                UiInput::DrawingX => self.dismiss_hovered()?,
                UiInput::SettingsClick(x, y) => {
                    if let Some(hit) = menu::settings_hit(x, y) {
                        self.settings_click(hit)?;
                    } else if self.settings_typing {
                        self.settings_typing = false;
                        self.windows.focus_settings(false)?;
                        self.redraw_settings()?;
                    }
                }
                _ if self.hidden != 0 => {}
                ref key if self.settings_typing && self.settings_key(key)? => {}
                UiInput::Text(s) if self.typing => {
                    boxmode::push_text(&mut self.draft, &s);
                    self.note_draft();
                    self.sync_view(&state);
                    repaint = true;
                }
                UiInput::Backspace if self.typing => {
                    self.draft.pop();
                    self.note_draft();
                    self.sync_view(&state);
                    repaint = true;
                }
                UiInput::Enter if self.typing && !self.draft.trim().is_empty() => {
                    let text = std::mem::take(&mut self.draft);
                    self.end_typing();
                    crate::testhook::log_always("typed", &text);
                    self.emit(OverlayEvent::SubmitCommand(text))?;
                    self.sync_view(&state);
                    repaint = true;
                }
                UiInput::Escape | UiInput::FocusLost if self.typing => {
                    self.end_typing();
                    self.emit(OverlayEvent::CloseBox)?;
                    self.sync_view(&state);
                    repaint = true;
                }
                UiInput::Text(s) if self.editing => {
                    self.command.extend(s.chars().filter(|c| !c.is_control()));
                    repaint = true;
                }
                UiInput::Backspace if self.editing => {
                    self.command.pop();
                    repaint = true;
                }
                UiInput::Enter if self.editing && !self.command.trim().is_empty() => {
                    let command = self.finish_edit()?;
                    self.emit(OverlayEvent::SubmitCommand(command))?;
                    repaint = true;
                }
                UiInput::Escape | UiInput::FocusLost if self.editing => {
                    self.finish_edit()?;
                    self.emit(OverlayEvent::CancelEdit)?;
                    repaint = true;
                }
                UiInput::Escape => {
                    if let PillState::Reviewing(p) = &state {
                        self.emit(OverlayEvent::CancelClicked(p.review_id))?;
                    }
                }
                _ => {}
            }
        }
        if repaint && let Some(layout) = &self.layout {
            let pill = self.renderer.pill(&state, layout, &self.command)?;
            self.windows
                .draw(None, &pill, self.workspace, layout.bounds)?;
            self.countdown = countdown;
        }
        Ok(())
    }
}

/// Where the pill position is remembered: %USERPROFILE%\.config\jarvis\pill.txt. Under the CI test hook it is
/// only kept when JARVIS_TEST_PILL_STORE names a file, so one test's drag never moves another test's pill.
fn spot_file() -> Option<std::path::PathBuf> {
    if crate::testhook::enabled() {
        return std::env::var_os("JARVIS_TEST_PILL_STORE").map(Into::into);
    }
    let home = std::env::var_os("USERPROFILE")?;
    Some(std::path::PathBuf::from(home).join(".config").join("jarvis").join("pill.txt"))
}

fn load_spot() -> Option<menu::PillSpot> {
    let text = std::fs::read_to_string(spot_file()?).ok()?;
    menu::parse_spot(&text)
}

fn save_spot(spot: menu::PillSpot) {
    if let Some(path) = spot_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, menu::spot_text(spot));
        crate::testhook::log_always("pill_spot", menu::spot_text(spot));
    }
}

/// Jarvis 1.6.12 (A2273, Joel 20 Dec 2026: "My laptop got super hot"; FOUNDER-RULE Joel 20 Dec 2026: "make it run a little bit
/// easier, better, and more efficiently"): the animated repaint paints the whole workspace, so on a big or slow screen it can
/// eat a core at 15 frames a second. After each repaint the next waits three times as long as that repaint took (never under
/// 66 ms, never over 250 ms): the animation uses at most a quarter of one core and still moves at 15 fps when painting is cheap.
/// OWNER: overlay/native.rs TEST: cargo test --lib art_gap_
const ART_GAP_MIN: std::time::Duration = std::time::Duration::from_millis(66);
const ART_GAP_MAX: std::time::Duration = std::time::Duration::from_millis(250);

fn art_gap_after(paint: std::time::Duration) -> std::time::Duration {
    (paint * 3).clamp(ART_GAP_MIN, ART_GAP_MAX)
}

#[cfg(test)]
mod art_gap_tests {
    use super::*;
    use std::time::Duration as D;

    #[test]
    fn art_gap_keeps_15fps_when_cheap_and_backs_off_when_slow() {
        assert_eq!(art_gap_after(D::from_millis(5)), D::from_millis(66));
        assert_eq!(art_gap_after(D::from_millis(40)), D::from_millis(120));
        assert_eq!(art_gap_after(D::from_millis(400)), D::from_millis(250));
    }
}
