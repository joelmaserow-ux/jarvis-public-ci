use super::*;
use crate::overlay::layout::appkit_geometry;
use crate::ui_copy::*;
use futures::{FutureExt, StreamExt};

const SCREEN: Rect = Rect {
    x: -320,
    y: 0,
    width: 320,
    height: 480,
};

fn scene(pill: PillState) -> Scene {
    Scene {
        revision: 1,
        bounds: SCREEN,
        shapes: Vec::new(),
        pill,
    }
}

#[derive(Default)]
struct TestSurfaces {
    excluded: bool,
    visible: bool,
    editing: bool,
    lost_target: bool,
    inputs: Vec<UiInput>,
    canvas_updates: usize,
    dock: Option<Rect>,
    pill_top_inset: u32,
    canvas: Option<Pixmap>,
    pill_bounds: Option<Rect>,
    menu: Option<Rect>,
    settings: Option<Rect>,
    pointer: Option<Pointer>,
    box_hotkey: bool,
    box_hotkey_calls: Vec<bool>,
    layer: Option<Pixmap>,
    layer_paints: usize,
    x_chip: Option<Rect>,
    ring: bool,
}

impl Surfaces for TestSurfaces {
    fn capture_excluded(&self) -> ResultOf<bool> {
        Ok(self.excluded)
    }
    fn workspace(&self) -> ResultOf<Rect> {
        Ok(SCREEN)
    }
    fn pill_dock(&self) -> ResultOf<Rect> {
        Ok(self.dock.unwrap_or(SCREEN))
    }
    fn pill_top_inset(&self) -> ResultOf<u32> {
        Ok(self.pill_top_inset)
    }
    fn draw(&mut self, canvas: Option<&Pixmap>, pill: &Pixmap, _: Rect, b: Rect) -> ResultOf<()> {
        assert_eq!((pill.width(), pill.height()), (b.width, b.height));
        self.pill_bounds = Some(b);
        if let Some(canvas) = canvas {
            self.canvas_updates += 1;
            self.canvas = Some(canvas.clone());
        }
        Ok(())
    }
    fn set_visible(&mut self, visible: bool) -> ResultOf<()> {
        self.visible = visible;
        Ok(())
    }
    fn set_editing(&mut self, editing: bool) -> ResultOf<()> {
        assert!(!editing || self.visible);
        if !editing && self.lost_target {
            return Err(OverlayError::Backend("BadWindow".into()));
        }
        self.editing = editing;
        Ok(())
    }
    fn set_box_hotkey(&mut self, on: bool) -> ResultOf<()> {
        if on != self.box_hotkey {
            self.box_hotkey_calls.push(on);
        }
        self.box_hotkey = on;
        Ok(())
    }
    fn poll(&mut self) -> ResultOf<Vec<UiInput>> {
        Ok(std::mem::take(&mut self.inputs))
    }
    fn pointer(&self) -> Option<Pointer> {
        self.pointer
    }
    fn draw_pointer(&mut self, image: Option<(&Pixmap, Rect)>) -> ResultOf<()> {
        self.ring = image.is_some();
        Ok(())
    }
    fn draw_drawings(&mut self, image: Option<&Pixmap>, _: Rect) -> ResultOf<()> {
        self.layer = image.cloned();
        self.layer_paints += 1;
        Ok(())
    }
    fn show_x(&mut self, _: &Pixmap, bounds: Rect) -> ResultOf<()> {
        self.x_chip = Some(bounds);
        Ok(())
    }
    fn hide_x(&mut self) -> ResultOf<()> {
        self.x_chip = None;
        Ok(())
    }
    fn show_menu(&mut self, _: &Pixmap, bounds: Rect) -> ResultOf<()> {
        self.menu = Some(bounds);
        Ok(())
    }
    fn hide_menu(&mut self) -> ResultOf<()> {
        self.menu = None;
        Ok(())
    }
    fn show_settings(&mut self, _: &Pixmap, bounds: Rect) -> ResultOf<()> {
        self.settings = Some(bounds);
        Ok(())
    }
    fn hide_settings(&mut self) -> ResultOf<()> {
        self.settings = None;
        Ok(())
    }
}

fn click(region: Option<Rect>) -> UiInput {
    let b = region.unwrap();
    UiInput::Click(b.x + b.width as i32 / 2, b.y + b.height as i32 / 2)
}

#[test]
fn narrow_pill_preserves_status_and_review_controls() {
    for (state, status) in [
        (PillState::Ready, STATUS_READY),
        (PillState::Listening, STATUS_LISTENING),
        (PillState::Running, STATUS_RUNNING),
        (PillState::Editing, STATUS_EDITING),
        (PillState::Paused, STATUS_PAUSED),
        (
            PillState::Reviewing(ReviewPrompt {
                auto: false,
                review_id: 1,
                summary: String::new(),
                deadline: Instant::now(),
            }),
            STATUS_REVIEWING,
        ),
        (PillState::Terminated, STATUS_TERMINATED),
    ] {
        assert_eq!(state.status(), status);
        let s = scene(state);
        let layout = PillLayout::new(&s, SCREEN);
        assert!(layout.bounds.x >= SCREEN.x && layout.bounds.x + layout.bounds.width as i32 <= 0);
        for item in [
            layout.stop,
            layout.confirm,
            layout.cancel,
            layout.resume,
            layout.editor,
        ]
        .into_iter()
        .flatten()
        {
            assert!(item.x >= 0 && item.x + item.width as i32 <= layout.bounds.width as i32);
            assert!(item.y >= layout.status.height as i32);
        }
    }
}

#[test]
fn focus_requires_ack_and_unfocused_keystrokes_are_ignored() {
    let mut hud = Hud::new(TestSurfaces::default(), Events::default());
    let mut events = hud.events.stream();
    hud.present(scene(PillState::Running)).unwrap();
    let edit = click(hud.layout.as_ref().unwrap().editor);
    hud.windows.inputs = vec![edit, UiInput::Text("x".into())];
    hud.poll().unwrap();
    assert_eq!(
        events.next().now_or_never().unwrap().unwrap().unwrap(),
        OverlayEvent::BeginEdit
    );
    assert!(!hud.windows.editing && hud.command.is_empty());
    hud.present(scene(PillState::Editing)).unwrap();
    assert!(hud.windows.editing);
    hud.windows.inputs = vec![
        UiInput::Text("界a".into()),
        UiInput::Backspace,
        UiInput::Enter,
    ];
    hud.poll().unwrap();
    assert!(!hud.windows.editing);
    assert_eq!(
        events.next().now_or_never().unwrap().unwrap().unwrap(),
        OverlayEvent::SubmitCommand("界".into())
    );
    assert_eq!(hud.windows.canvas_updates, 1);
}

#[test]
fn leaving_the_editor_notifies_control_without_submitting_a_draft() {
    for exit in [UiInput::FocusLost, UiInput::Escape] {
        let mut hud = Hud::new(TestSurfaces::default(), Events::default());
        let mut events = hud.events.stream();
        hud.present(scene(PillState::Editing)).unwrap();
        hud.windows.inputs = vec![UiInput::Text("draft".into()), exit, UiInput::Enter];
        hud.poll().unwrap();
        assert!(!hud.windows.editing);
        assert_eq!(
            events.next().now_or_never().unwrap().unwrap().unwrap(),
            OverlayEvent::CancelEdit
        );
        assert!(events.next().now_or_never().is_none());
    }
}

#[test]
fn capture_barrier_defers_mapping_until_the_outermost_restore() {
    let mut hud = Hud::new(TestSurfaces::default(), Events::default());
    hud.request(Command::Hide).unwrap();
    hud.request(Command::Hide).unwrap();
    hud.present(scene(PillState::Editing)).unwrap();
    hud.request(Command::Restore).unwrap();
    assert!(!hud.windows.visible && !hud.windows.editing);
    hud.request(Command::Restore).unwrap();
    assert!(hud.windows.visible && hud.windows.editing);
    hud.request(Command::Hide).unwrap();
    assert!(!hud.windows.visible && !hud.windows.editing);
    hud.present(scene(PillState::Running)).unwrap();
    hud.request(Command::Restore).unwrap();
    assert!(hud.windows.visible && !hud.windows.editing);
}

#[test]
fn native_capture_exclusion_keeps_stop_live() {
    let mut hud = Hud::new(
        TestSurfaces {
            excluded: true,
            ..Default::default()
        },
        Events::default(),
    );
    let mut events = hud.events.stream();
    hud.present(scene(PillState::Running)).unwrap();
    hud.request(Command::Hide).unwrap();
    assert!(hud.windows.visible);
    hud.windows
        .inputs
        .push(click(hud.layout.as_ref().unwrap().stop));
    hud.poll().unwrap();
    assert_eq!(
        events.next().now_or_never().unwrap().unwrap().unwrap(),
        OverlayEvent::StopClicked
    );
    hud.request(Command::Restore).unwrap();
    assert!(hud.windows.visible);
}

#[test]
fn stop_survives_a_capture_race_or_a_destroyed_focus_target() {
    for lost_target in [true, false] {
        let mut hud = Hud::new(
            TestSurfaces {
                lost_target,
                ..Default::default()
            },
            Events::default(),
        );
        let mut events = hud.events.stream();
        hud.present(scene(PillState::Editing)).unwrap();
        hud.windows
            .inputs
            .push(click(hud.layout.as_ref().unwrap().stop));
        if !lost_target {
            hud.request(Command::Hide).unwrap();
        }
        assert_eq!(hud.poll().is_err(), lost_target);
        assert_eq!(
            events.next().now_or_never().unwrap().unwrap().unwrap(),
            OverlayEvent::StopClicked
        );
    }
}

#[test]
fn scene_origin_is_independent_of_workspace_origin() {
    let mut s = scene(PillState::Ready);
    s.bounds = Rect {
        x: -200,
        y: 100,
        width: 100,
        height: 50,
    };
    s.shapes = vec![OverlayShape::Circle {
        center: NormPoint { x: 0.0, y: 0.0 },
        radius_px: 15.0,
    }];
    let mut renderer = Renderer::new();
    let image = renderer
        .render(&s, SCREEN, SCREEN, "", DEFAULT_TOP_OFFSET)
        .unwrap();
    assert!(image.canvas.pixel(135, 100).unwrap().alpha() > 0);
    assert_eq!(image.canvas.pixel(15, 0).unwrap().alpha(), 0);
    s.shapes.push(OverlayShape::Arrow {
        from: NormPoint { x: -1.0, y: 0.0 },
        to: NormPoint { x: 0.0, y: 0.0 },
    });
    assert!(
        renderer
            .render(&s, SCREEN, SCREEN, "", DEFAULT_TOP_OFFSET)
            .is_err()
    );
}

#[test]
fn safe_area_inset_shifts_only_the_pill_while_preserving_top_offset_and_canvas() {
    let mut s = scene(PillState::Running);
    let start = NormPoint { x: 0., y: 0. };
    let end = NormPoint { x: 1., y: 1. };
    s.shapes = vec![
        OverlayShape::Circle {
            center: start,
            radius_px: 15.,
        },
        OverlayShape::Box {
            bounds: Rect {
                x: -260,
                y: 22,
                width: 80,
                height: 30,
            },
        },
        OverlayShape::Arrow {
            from: start,
            to: end,
        },
        OverlayShape::Label {
            at: end,
            text: "Corner".into(),
        },
    ];
    let dock = Rect {
        x: -280,
        width: 280,
        height: 360,
        ..SCREEN
    };
    let reference = Renderer::new()
        .render(&s, SCREEN, dock, "", DEFAULT_TOP_OFFSET)
        .unwrap();

    let mut default_hud = Hud::new(
        TestSurfaces {
            dock: Some(dock),
            pill_top_inset: 76,
            ..Default::default()
        },
        Events::default(),
    );
    default_hud.present(s.clone()).unwrap();
    let shifted = default_hud.windows.pill_bounds.unwrap();
    assert_eq!((shifted.x, shifted.width), (dock.x, dock.width));
    assert_eq!(shifted.y, dock.y + DEFAULT_TOP_OFFSET as i32 + 76);

    let mut zero_gap_hud = Hud::with_top_offset(
        TestSurfaces {
            dock: Some(dock),
            pill_top_inset: 76,
            ..Default::default()
        },
        Events::default(),
        0,
    );
    zero_gap_hud.present(s.clone()).unwrap();
    let pill = zero_gap_hud.windows.pill_bounds.unwrap();
    assert_eq!((pill.x, pill.width), (dock.x, dock.width));
    assert_eq!(pill.y, dock.y + 76);
    assert!(pill.y + pill.height as i32 <= dock.y + dock.height as i32);
    assert_eq!(zero_gap_hud.workspace, SCREEN);
    let canvas = zero_gap_hud.windows.canvas.as_ref().unwrap();
    assert_eq!(
        (canvas.width(), canvas.height()),
        (SCREEN.width, SCREEN.height)
    );
    assert!(canvas.pixel(15, 0).unwrap().alpha() > 0);
    assert!(canvas.data() == reference.canvas.data());

    s.pill = PillState::Editing;
    zero_gap_hud.present(s).unwrap();
    assert_eq!(zero_gap_hud.windows.pill_bounds, Some(pill));
    zero_gap_hud.windows.pill_top_inset = u32::MAX;
    zero_gap_hud.windows.inputs.push(UiInput::Redraw);
    zero_gap_hud.poll().unwrap();
    let clamped = zero_gap_hud.windows.pill_bounds.unwrap();
    assert_eq!(
        clamped.y + clamped.height as i32,
        dock.y + dock.height as i32
    );
    assert_eq!(zero_gap_hud.windows.canvas_updates, 1);
}

#[test]
fn appkit_top_inset_handles_retina_notch_and_non_notched_displays() {
    use appkit_geometry::top_inset;
    // AppKit measures upward. A Dock at the bottom must not count toward the top.
    assert_eq!(top_inset((480., 400.), (530., 312.), 32., 2.), 76);
    assert_eq!(top_inset((-400., 400.), (-400., 400.), 38., 2.), 76);
    assert_eq!(top_inset((0., 900.), (40., 836.), 0., 1.), 24);
    assert_eq!(top_inset((0., 900.), (0., 910.), -4., 2.), 0);
}

#[test]
fn appkit_clicks_stay_local_to_the_shifted_pill() {
    use appkit_geometry::{flip_y, local_pixel};
    let now = Instant::now();
    let review = PillState::Reviewing(ReviewPrompt {
        auto: false,
        review_id: 7,
        summary: String::new(),
        deadline: now + Duration::from_secs(5),
    });
    for state in [PillState::Running, review] {
        let s = scene(state);
        let layout = PillLayout::with_top_offset(&s, SCREEN, 94);
        for scale in [1., 2.] {
            let height = f64::from(layout.bounds.height) / scale;
            let top = f64::from(layout.bounds.y) / scale - 400.;
            let bottom = flip_y(900., top, height);
            assert_eq!(bottom + height, 900. - top);
            for (region, expected) in [
                (layout.stop, OverlayEvent::StopClicked),
                (layout.editor, OverlayEvent::BeginEdit),
                (layout.confirm, OverlayEvent::ConfirmClicked(7)),
                (layout.cancel, OverlayEvent::CancelClicked(7)),
            ] {
                let Some(r) = region else { continue };
                let x = (f64::from(r.x) + 0.5) / scale;
                let y = (f64::from(r.y) + 0.5) / scale;
                let (px, py) = local_pixel(x, 900. - top - y - bottom, height, scale);
                assert_eq!((px, py), (r.x, r.y));
                assert_eq!(layout.hit_test(&s.pill, px, py, now), Some(expected));
            }
        }
    }
}

fn voice_hud() -> (Hud<TestSurfaces>, futures::stream::BoxStream<'static, ResultOf<OverlayEvent>>) {
    let mut hud = Hud::new(TestSurfaces::default(), Events::default());
    hud.voice_mode = true;
    let events = hud.events.stream();
    (hud, events)
}

fn next(events: &mut futures::stream::BoxStream<'static, ResultOf<OverlayEvent>>) -> Option<OverlayEvent> {
    events.next().now_or_never().and_then(|e| e).map(Result::unwrap)
}

#[test]
fn voice_pill_is_compact_and_a_tap_or_the_hotkey_toggles_listening() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let bounds = hud.windows.pill_bounds.unwrap();
    assert_eq!(bounds.height, 40);
    hud.windows.inputs = vec![click(hud.layout.as_ref().unwrap().editor), UiInput::Hotkey];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::ToggleListen));
    // 1.6.29: the shortcut shows or hides Jarvis (the voice app decides which); a tap still toggles listening.
    assert_eq!(next(&mut events), Some(OverlayEvent::ShortcutKey));
    assert_eq!(next(&mut events), None, "a tap never starts a typing box");
    assert!(!hud.editing);
}

#[test]
fn right_click_menu_opens_clear_of_the_pill_and_its_items_work() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let pill = hud.windows.pill_bounds.unwrap();
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 20, pill.y + 20)];
    hud.poll().unwrap();
    let menu = hud.windows.menu.expect("menu shown");
    assert!(!menu::intersects(menu, pill), "{menu:?} overlaps {pill:?}");
    assert!(menu.x >= SCREEN.x && menu.x + menu.width as i32 <= SCREEN.x + SCREEN.width as i32);
    assert!(menu.y >= pill.y + pill.height as i32);
    // Hide is the fifth row (Follow me and Send last test sit above it). 1.6.23: it hides (asleep), never quits.
    hud.windows.inputs = vec![UiInput::MenuClick(20, (menu::MENU_PAD + 4 * menu::ITEM_HEIGHT + 4) as i32)];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::DismissKey));
    assert!(hud.windows.menu.is_none(), "choosing an item closes the menu");
}

#[test]
fn menu_closes_on_an_outside_click_and_a_second_right_click() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let pill = hud.windows.pill_bounds.unwrap();
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 5, pill.y + 5)];
    hud.poll().unwrap();
    let menu = hud.windows.menu.unwrap();
    // A press away from the menu.
    hud.windows.pointer = Some(Pointer { x: menu.x + 300, y: menu.y + 300, left_down: true });
    hud.poll().unwrap();
    assert!(hud.windows.menu.is_none());
    hud.windows.pointer = None;
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 5, pill.y + 5)];
    hud.poll().unwrap();
    assert!(hud.windows.menu.is_some());
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 5, pill.y + 5)];
    hud.poll().unwrap();
    assert!(hud.windows.menu.is_none());
}

#[test]
fn settings_window_opens_from_the_menu_and_closes() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let pill = hud.windows.pill_bounds.unwrap();
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 5, pill.y + 5)];
    hud.poll().unwrap();
    hud.windows.inputs = vec![UiInput::MenuClick(20, (menu::MENU_PAD + menu::ITEM_HEIGHT + 4) as i32)];
    hud.poll().unwrap();
    assert!(hud.windows.settings.is_some());
    let (close, toggle) = menu::settings_buttons();
    hud.windows.inputs = vec![UiInput::SettingsClick(toggle.x + 5, toggle.y + 5)];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::ToggleListen));
    hud.windows.inputs = vec![UiInput::SettingsClick(close.x + 5, close.y + 5)];
    hud.poll().unwrap();
    assert!(hud.windows.settings.is_none());
}

#[test]
fn a_dragged_pill_stays_where_it_was_dropped_across_state_changes() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    hud.windows.inputs = vec![UiInput::Dragged(-320, 200)];
    hud.poll().unwrap();
    let dropped = hud.windows.pill_bounds.unwrap();
    assert_eq!((dropped.x, dropped.y), (-320, 200));
    hud.present(scene(PillState::Running)).unwrap();
    let running = hud.windows.pill_bounds.unwrap();
    assert_eq!((running.x, running.y), (-320, 200), "state change must not snap it back to the dock");
}

#[test]
fn heard_words_show_on_the_pill_and_expire() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    hud.request(Command::Voice(VoiceView { listening: true, ..Default::default() })).unwrap();
    assert_eq!(hud.renderer.view.status.as_deref(), Some("Listening"));
    hud.request(Command::Heard("open Claude Duet".into())).unwrap();
    let (text, bright) = hud.renderer.view.field.clone().unwrap();
    assert_eq!(text, "\u{201c}open Claude Duet\u{201d}");
    assert!(bright);
    hud.heard = Some(("open Claude Duet".into(), Instant::now() - Duration::from_secs(10)));
    hud.poll().unwrap();
    assert_eq!(hud.renderer.view.field.clone().unwrap().0, "Listening... Ctrl+D: type", "idle listening also teaches Ctrl+D");
    assert_eq!(hud.log, vec!["open Claude Duet".to_string()]);
}

// Skydive parity #8: at the deadline a click-only review is cancelled by the overlay, an auto step is not
// (the owner goes ahead with it). Windows CI E8 caught the overlay cancelling auto steps.
#[test]
fn an_auto_step_is_not_cancelled_by_the_overlay_at_its_deadline() {
    for (auto, cancelled) in [(false, true), (true, false)] {
        let (mut hud, mut events) = voice_hud();
        hud.present(scene(PillState::Reviewing(ReviewPrompt {
            auto,
            review_id: 3,
            summary: String::new(),
            deadline: Instant::now() - Duration::from_millis(1),
        })))
        .unwrap();
        hud.poll().unwrap();
        assert_eq!(next(&mut events) == Some(OverlayEvent::CancelClicked(3)), cancelled, "auto={auto}");
    }
}

// Skydive parity #2: one box for talk or type.
fn open_box(hud: &mut Hud<TestSurfaces>, typing: bool) {
    hud.request(Command::Voice(VoiceView { listening: true, ..Default::default() })).unwrap();
    hud.request(Command::Mode(typing)).unwrap();
}

fn type_text(hud: &mut Hud<TestSurfaces>, text: &str) {
    hud.windows.inputs.push(UiInput::Text(text.into()));
    hud.poll().unwrap();
}

#[test]
fn ctrl_d_is_only_taken_while_the_box_is_open() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    assert!(!hud.windows.box_hotkey, "closed box must leave Ctrl+D to other apps");
    open_box(&mut hud, false);
    assert!(hud.windows.box_hotkey);
    hud.request(Command::Voice(VoiceView::default())).unwrap();
    assert!(!hud.windows.box_hotkey);
    assert_eq!(hud.windows.box_hotkey_calls, vec![true, false]);
}

#[test]
fn ctrl_d_asks_the_app_to_switch_only_while_open() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    hud.windows.inputs.push(UiInput::SwitchMode);
    hud.poll().unwrap();
    assert!(events.next().now_or_never().is_none(), "closed box: nothing sent");
    open_box(&mut hud, false);
    hud.windows.inputs.push(UiInput::SwitchMode);
    hud.poll().unwrap();
    assert!(matches!(events.next().now_or_never(), Some(Some(Ok(OverlayEvent::SwitchMode)))));
}

#[test]
fn the_draft_survives_switching_to_voice_closing_and_reopening() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    open_box(&mut hud, true);
    assert!(hud.windows.editing, "typing takes keyboard focus");
    type_text(&mut hud, "half a thought");
    assert_eq!(hud.renderer.view.field.clone().unwrap().0, "half a thought|");
    hud.request(Command::Mode(false)).unwrap();
    assert!(!hud.windows.editing);
    assert_eq!(hud.draft, "half a thought");
    assert_eq!(hud.renderer.view.field.clone().unwrap().0, "Ctrl+D: type (draft kept)");
    hud.request(Command::Voice(VoiceView::default())).unwrap();
    hud.request(Command::Voice(VoiceView { listening: true, ..Default::default() })).unwrap();
    hud.request(Command::Mode(true)).unwrap();
    assert_eq!(hud.renderer.view.field.clone().unwrap().0, "half a thought|");
}

#[test]
fn enter_sends_the_draft_and_empties_it_planted_blank_enter_sends_nothing() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    open_box(&mut hud, true);
    hud.windows.inputs.push(UiInput::Enter);
    hud.poll().unwrap();
    assert!(events.next().now_or_never().is_none(), "empty draft: nothing sent");
    type_text(&mut hud, "make it bold");
    hud.windows.inputs.push(UiInput::Enter);
    hud.poll().unwrap();
    assert!(matches!(events.next().now_or_never(), Some(Some(Ok(OverlayEvent::SubmitCommand(t)))) if t == "make it bold"));
    assert!(hud.draft.is_empty() && !hud.windows.editing);
}

#[test]
fn escape_and_lost_focus_close_the_box_but_keep_the_draft() {
    for key in [UiInput::Escape, UiInput::FocusLost] {
        let (mut hud, mut events) = voice_hud();
        hud.present(scene(PillState::Ready)).unwrap();
        open_box(&mut hud, true);
        type_text(&mut hud, "keep me");
        hud.windows.inputs.push(key);
        hud.poll().unwrap();
        assert!(matches!(events.next().now_or_never(), Some(Some(Ok(OverlayEvent::CloseBox)))));
        assert_eq!(hud.draft, "keep me");
        assert!(!hud.windows.editing);
    }
}

#[test]
fn keys_typed_in_voice_mode_never_reach_the_draft() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    open_box(&mut hud, false);
    type_text(&mut hud, "nope");
    assert!(hud.draft.is_empty());
}

fn drawn_scene() -> Scene {
    let mut s = scene(PillState::Ready);
    s.shapes = vec![
        OverlayShape::Circle { center: NormPoint { x: 0.5, y: 0.5 }, radius_px: 30.0 },
        OverlayShape::Box { bounds: Rect { x: -300, y: 400, width: 80, height: 40 } },
    ];
    s
}

fn layer_has_ink(hud: &Hud<TestSurfaces>, r: Rect) -> bool {
    let layer = hud.windows.layer.as_ref().expect("drawing layer painted");
    (r.y..r.y + r.height as i32)
        .flat_map(|y| (r.x..r.x + r.width as i32).map(move |x| (x, y)))
        .any(|(x, y)| layer.pixel((x - SCREEN.x) as u32, y as u32).is_some_and(|p| p.alpha() > 0))
}

#[test]
fn drawings_are_painted_on_their_own_layer_never_on_the_pill() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    assert!(hud.windows.layer.is_none(), "no drawings, no layer");
    let pill_before = hud.windows.pill_bounds;
    hud.present(drawn_scene()).unwrap();
    assert_eq!(hud.windows.pill_bounds, pill_before);
    assert!(layer_has_ink(&hud, hud.items[0].bbox));
    assert!(layer_has_ink(&hud, hud.items[1].bbox));
    // planted: empty desktop stays clear
    assert!(!layer_has_ink(&hud, Rect { x: -310, y: 300, width: 20, height: 20 }));
    // an unchanged scene is not repainted
    let paints = hud.windows.layer_paints;
    hud.present(drawn_scene()).unwrap();
    assert_eq!(hud.windows.layer_paints, paints);
}

#[test]
fn hovering_a_drawing_shows_its_x_and_clicking_the_x_removes_only_that_one() {
    let (mut hud, mut events) = voice_hud();
    hud.present(drawn_scene()).unwrap();
    let circle = hud.items[0].bbox;
    hud.windows.pointer = Some(Pointer { x: circle.x + circle.width as i32 / 2, y: circle.y + circle.height as i32 / 2, left_down: false });
    hud.poll().unwrap();
    let chip = hud.windows.x_chip.expect("X shown on hover");
    assert_eq!(chip, drawing::x_rect(circle, SCREEN));
    // the pointer reaching the X keeps it there
    hud.windows.pointer = Some(Pointer { x: chip.x + 11, y: chip.y + 11, left_down: false });
    hud.poll().unwrap();
    assert!(hud.windows.x_chip.is_some());
    hud.windows.inputs = vec![UiInput::DrawingX];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::DismissShape(0)));
    assert_eq!(hud.scene.as_ref().unwrap().shapes.len(), 1);
    assert!(matches!(hud.scene.as_ref().unwrap().shapes[0], OverlayShape::Box { .. }));
    assert!(hud.windows.x_chip.is_none());
    assert_eq!(hud.items.len(), 1);
}

#[test]
fn planted_no_x_when_the_pointer_is_elsewhere_and_a_stray_click_removes_nothing() {
    let (mut hud, mut events) = voice_hud();
    hud.present(drawn_scene()).unwrap();
    hud.windows.pointer = Some(Pointer { x: SCREEN.x + 5, y: 300, left_down: false });
    hud.poll().unwrap();
    assert!(hud.windows.x_chip.is_none());
    hud.windows.inputs = vec![UiInput::DrawingX];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), None);
    assert_eq!(hud.scene.as_ref().unwrap().shapes.len(), 2);
    // moving off a hovered drawing hides the X again
    let b = hud.items[1].bbox;
    hud.windows.pointer = Some(Pointer { x: b.x + 5, y: b.y + 5, left_down: false });
    hud.poll().unwrap();
    assert!(hud.windows.x_chip.is_some());
    hud.windows.pointer = Some(Pointer { x: SCREEN.x + 5, y: 300, left_down: false });
    hud.poll().unwrap();
    assert!(hud.windows.x_chip.is_none());
}

#[test]
fn reply_text_is_a_drawing_not_pill_text_and_can_be_restyled_and_dismissed() {
    let (mut hud, mut events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let pill_view_before = hud.renderer.view.clone();
    hud.request(Command::Reply("Yes, I can hear you".into())).unwrap();
    assert_eq!(hud.renderer.view, pill_view_before, "the pill says nothing of the reply");
    assert_eq!(hud.items.len(), 1);
    assert_eq!(hud.items[0].kind, drawing::ItemKind::Reply);
    let r = hud.items[0].bbox;
    let red_pixels = |hud: &Hud<TestSurfaces>| {
        let layer = hud.windows.layer.as_ref().unwrap();
        layer
            .pixels()
            .iter()
            .filter(|p| p.alpha() > 200 && p.red() > 200 && p.green() < 90 && p.blue() < 90)
            .count()
    };
    assert_eq!(red_pixels(&hud), 0);
    hud.request(Command::Style(StyleChange { color: Some([235, 40, 40]), size: Some(SizeChange::Bigger) })).unwrap();
    assert_eq!(hud.style.size, (drawing::DEFAULT_SIZE * 5).div_ceil(4));
    assert!(hud.items[0].bbox.width > r.width, "bigger makes the text box wider");
    // fonts may be missing on a bare box; when text rendered at all it is now red
    let ink = hud.windows.layer.as_ref().unwrap().pixels().iter().filter(|p| p.alpha() > 200 && p.red() > 150 && p.blue() > 150 && p.green() > 150).count();
    assert!(red_pixels(&hud) > 0 || ink == 0);
    // the X dismisses the reply and tells nobody else
    let b = hud.items[0].bbox;
    hud.windows.pointer = Some(Pointer { x: b.x + 4, y: b.y + 4, left_down: false });
    hud.poll().unwrap();
    hud.windows.inputs = vec![UiInput::DrawingX];
    hud.poll().unwrap();
    assert!(hud.items.is_empty() && hud.reply.is_none());
    assert_eq!(next(&mut events), None);
}

#[test]
fn clearing_the_scene_removes_every_drawing_and_the_layer() {
    let (mut hud, _events) = voice_hud();
    hud.present(drawn_scene()).unwrap();
    assert!(hud.windows.layer.is_some());
    hud.present(scene(PillState::Ready)).unwrap();
    assert!(hud.windows.layer.is_none());
    assert!(hud.items.is_empty());
}

// Jarvis 1.2.0 (CI suite G, 18 Dec 2026): a shortcut press before the main loop subscribes is kept and
// delivered once; other events with no subscriber are still dropped. Planted: without the early buffer the
// first assert fails (the press goes to nobody).
#[test]
fn a_shortcut_press_before_anyone_listens_is_kept_for_the_first_stream() {
    let events = Events::default();
    events.send(OverlayEvent::ToggleListen);
    events.send(OverlayEvent::StopClicked);
    let mut stream = events.stream();
    assert_eq!(stream.next().now_or_never().flatten().map(|e| e.ok()).flatten(), Some(OverlayEvent::ToggleListen));
    events.send(OverlayEvent::ToggleListen);
    assert_eq!(stream.next().now_or_never().flatten().map(|e| e.ok()).flatten(), Some(OverlayEvent::ToggleListen));
    assert!(stream.next().now_or_never().is_none());
    // a second stream does not get the early press again
    let mut second = events.stream();
    assert!(second.next().now_or_never().is_none());
}

#[test]
fn follow_me_toggle_is_on_the_settings_panel_and_the_pill_menu() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    let pill = hud.windows.pill_bounds.unwrap();
    // The settings panel has On and Off controls, On first.
    let on = menu::settings_controls().into_iter().find(|(h, _)| *h == menu::SettingsHit::FollowMe(true)).unwrap().1;
    let off = menu::settings_controls().into_iter().find(|(h, _)| *h == menu::SettingsHit::FollowMe(false)).unwrap().1;
    hud.windows.inputs = vec![UiInput::RightClick(pill.x + 5, pill.y + 5)];
    hud.poll().unwrap();
    hud.windows.inputs = vec![UiInput::MenuClick(20, (menu::MENU_PAD + menu::ITEM_HEIGHT + 4) as i32)];
    hud.poll().unwrap();
    assert!(hud.windows.settings.is_some());
    hud.windows.inputs = vec![UiInput::SettingsClick(off.x + 3, off.y + 3)];
    hud.poll().unwrap();
    assert_eq!(hud.cfg.follow_me, Some(false));
    hud.windows.inputs = vec![UiInput::SettingsClick(on.x + 3, on.y + 3)];
    hud.poll().unwrap();
    assert_eq!(hud.cfg.follow_me, Some(true));
    // The pill menu row (third) also flips it. With no settings file the saved value cannot be read back,
    // so only the in-memory choice is checked here.
    assert_eq!(menu::ITEMS[2].0, MenuItem::FollowMe);
}

/// 1.6.0: an SVG go-kart is really drawn, in its own colours, and an edit by name moves, recolours and turns only it.
#[test]
fn svgart_kart_is_drawn_and_edits_change_only_it() {
    use super::svgart::{self, SvgEdit};
    let screen = Rect { x: 0, y: 0, width: 800, height: 450 };
    let svg = r##"<svg viewBox="0 0 1600 900"><g id="kart"><rect x="200" y="400" width="400" height="120" rx="30" fill="#e02020" stroke="#111" stroke-width="4"/></g><g id="sun"><circle cx="1400" cy="150" r="80" fill="#ffd700"/></g></svg>"##;
    let shapes = crate::models::brain::svg_draw_for_tests(svg);
    assert_eq!(shapes.len(), 2);
    let mut scene = Scene { revision: 1, bounds: screen, shapes, pill: PillState::Ready };
    let mut renderer = Renderer::new();
    let draw = |r: &mut Renderer, s: &Scene| {
        let items = drawing::layout(&s.shapes, s.bounds, screen, Rect { x: 0, y: 0, width: 1, height: 1 }, None, drawing::Style::default());
        r.drawings(s, &items, screen, drawing::Style::default(), &vec![0.0; s.shapes.len()]).unwrap()
    };
    let img = draw(&mut renderer, &scene);
    let kart = img.pixel(200, 230).unwrap(); // centre of the kart body (400,460 in viewBox / 2)
    assert!(kart.alpha() > 200 && kart.red() > 150 && kart.green() < 80, "kart drawn red: {kart:?}");
    let sun = img.pixel(700, 75).unwrap();
    assert!(sun.red() > 200 && sun.green() > 150, "sun drawn gold");
    assert_eq!(img.pixel(400, 400).unwrap().alpha(), 0, "the rest of the screen stays clear");
    let t0 = std::time::Instant::now();
    let edits = vec![SvgEdit { id: "kart".into(), tint: Some([40, 90, 255]), dx: Some(0.25), ..Default::default() }];
    let missing = svgart::apply_edits(&mut scene.shapes, &edits, |s| if let OverlayShape::Svg(o) = s { Some(o.as_mut()) } else { None });
    assert!(missing.is_empty());
    let img = draw(&mut renderer, &scene);
    assert_eq!(img.pixel(200, 230).unwrap().alpha(), 0, "the kart left its old place");
    let moved = img.pixel(400, 230).unwrap();
    assert!(moved.blue() > 150 && moved.red() < 120, "the kart is blue where it moved to: {moved:?}");
    let sun = img.pixel(700, 75).unwrap();
    assert!(sun.red() > 200 && sun.green() > 150, "the sun did not change");
    assert!(t0.elapsed().as_millis() < 2000, "an edit repaints fast");
    // Turned 90 degrees: the wide body becomes tall.
    let edits = vec![SvgEdit { id: "kart".into(), rotate: Some(90.0), ..Default::default() }];
    svgart::apply_edits(&mut scene.shapes, &edits, |s| if let OverlayShape::Svg(o) = s { Some(o.as_mut()) } else { None });
    let img = draw(&mut renderer, &scene);
    assert!(img.pixel(400, 160).unwrap().alpha() > 0 && img.pixel(330, 230).unwrap().alpha() == 0, "turned upright");
}

/// 1.6.0 K2 (Windows round 50565631467): a rocket whose colours come from gradients in a top-level <defs> drew nothing
/// visible. Gradients referenced from a named group must resolve.
#[test]
fn svgart_gradient_from_top_level_defs_is_painted() {
    let screen = Rect { x: 0, y: 0, width: 800, height: 450 };
    let svg = r##"<svg viewBox="0 0 1600 900"><defs><linearGradient id="bodyG" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#ff6b6b"/><stop offset="0.5" stop-color="#e32222"/><stop offset="1" stop-color="#9e1111"/></linearGradient></defs><g id="rocket"><rect x="700" y="300" width="200" height="300" fill="url(#bodyG)"/></g></svg>"##;
    let shapes = crate::models::brain::svg_draw_for_tests(svg);
    let scene = Scene { revision: 1, bounds: screen, shapes, pill: PillState::Ready };
    let mut renderer = Renderer::new();
    let items = drawing::layout(&scene.shapes, scene.bounds, screen, Rect { x: 0, y: 0, width: 1, height: 1 }, None, drawing::Style::default());
    let img = renderer.drawings(&scene, &items, screen, drawing::Style::default(), &[0.0]).unwrap();
    let p = img.pixel(400, 225).unwrap();
    assert!(p.alpha() > 200 && p.red() > 150, "gradient body painted: {p:?}");
}

/// 1.6.16 (Joel 20 Dec 2026): asleep, the pill stays hidden even when a scene is presented; waking shows it; the
/// summon key emits Summon; Escape only dismisses while listening.
#[test]
fn asleep_hides_until_woken_and_summon_and_escape_keys_emit() {
    let (mut hud, mut events) = voice_hud();
    hud.request(Command::Sleep(true)).unwrap();
    hud.present(scene(PillState::Ready)).unwrap();
    assert!(!hud.windows.visible, "asleep: never shown by a present");
    hud.request(Command::Sleep(false)).unwrap();
    assert!(hud.windows.visible, "woken: shown");
    hud.request(Command::Sleep(true)).unwrap();
    assert!(!hud.windows.visible, "dismissed: hidden again");
    hud.windows.inputs = vec![UiInput::Summon, UiInput::EscKey];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::Summon));
    assert_eq!(next(&mut events), None, "Escape while not listening does nothing");
    hud.request(Command::Voice(VoiceView { listening: true, ..VoiceView::default() })).unwrap();
    hud.windows.inputs = vec![UiInput::EscKey];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::DismissKey));
}

#[test]
fn a_shortcut_pressed_before_the_first_scene_is_handed_on() {
    let (mut hud, mut events) = voice_hud();
    hud.windows.inputs = vec![UiInput::Hotkey, UiInput::Summon];
    hud.poll().unwrap();
    assert_eq!(next(&mut events), Some(OverlayEvent::ShortcutKey));
    assert_eq!(next(&mut events), Some(OverlayEvent::Summon));
}

#[test]
fn asleep_shows_no_x_over_a_hidden_drawing() {
    let (mut hud, _events) = voice_hud();
    hud.present(drawn_scene()).unwrap();
    let circle = hud.items[0].bbox;
    hud.request(Command::Sleep(true)).unwrap();
    hud.windows.pointer = Some(Pointer { x: circle.x + circle.width as i32 / 2, y: circle.y + circle.height as i32 / 2, left_down: false });
    hud.poll().unwrap();
    assert!(hud.windows.x_chip.is_none());
}

#[test]
fn a_redrawn_picture_with_the_same_motion_count_restarts_its_animation() {
    let draw = |fill: &str| {
        crate::models::brain::svg_draw_for_tests(&format!(
            r#"<svg viewBox="0 0 100 100"><g id="rocket"><rect width="10" height="10" fill="{fill}"/></g></svg>"#
        ))
    };
    let object = |shapes: Vec<OverlayShape>| shapes.into_iter().find(|s| matches!(s, OverlayShape::Svg(_))).unwrap();
    let (red, blue) = (object(draw("red")), object(draw("#0000ff")));
    assert_eq!(age_key(0, &red), age_key(3, &red), "a named object keeps its clock wherever it sits");
    assert_ne!(age_key(0, &red), age_key(0, &blue));
}

#[test]
fn the_pointer_ring_hides_while_asleep_and_returns_on_wake() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    hud.fx.feed(Instant::now(), crate::overlay::pointerfx::Fx::Move(SCREEN.x + 100, 100));
    hud.poll().unwrap();
    assert!(hud.windows.ring);
    hud.request(Command::Sleep(true)).unwrap();
    hud.poll().unwrap();
    assert!(!hud.windows.ring, "asleep: no ring");
    hud.request(Command::Sleep(false)).unwrap();
    hud.poll().unwrap();
    assert!(hud.windows.ring, "woken: the ring is painted again");
}

#[test]
fn send_last_test_says_so_on_the_pill() {
    let (mut hud, _events) = voice_hud();
    hud.present(scene(PillState::Ready)).unwrap();
    hud.windows.inputs = vec![UiInput::RightClick(SCREEN.x + 100, 100)];
    hud.poll().unwrap();
    let row = menu::ITEMS.iter().position(|(item, _)| *item == MenuItem::SendTest).unwrap() as u32;
    let y = menu::MENU_PAD + menu::ITEM_HEIGHT * row + menu::ITEM_HEIGHT / 2;
    hud.windows.inputs = vec![UiInput::MenuClick(40, y as i32)];
    hud.poll().unwrap();
    assert!(hud.heard.as_ref().is_some_and(|(text, _)| text.starts_with("Sending")));
}

#[test]
fn the_menu_names_the_shortcut_it_was_given() {
    let mut renderer = Renderer::new();
    let taken = renderer.menu(None, false, crate::settings::Shortcut::CtrlSpace).unwrap();
    let used = renderer.menu(None, false, crate::settings::Shortcut::CtrlAltJ).unwrap();
    assert_ne!(taken.data(), used.data());
}

// 22 Dec 2026: the Windows check could not tell a moving drawing from a still one, so the frames themselves are compared here.
#[test]
fn a_flickering_flame_changes_from_frame_to_frame() {
    let (mut hud, _events) = voice_hud();
    let mut s = scene(PillState::Ready);
    s.shapes = crate::models::brain::svg_draw_for_tests(
        r##"<svg viewBox="0 0 1600 900"><g id="flame"><ellipse cx="800" cy="600" rx="60" ry="120" fill="#ff9800" stroke="#111" stroke-width="6"/></g></svg>"##,
    );
    let flame = s.shapes.iter_mut().find_map(|o| if let OverlayShape::Svg(o) = o { Some(o) } else { None }).unwrap();
    flame.motions = vec![super::svgart::Motion::Flicker];
    s.shapes.retain(|o| matches!(o, OverlayShape::Svg(_)));
    hud.present(s).unwrap();
    let mut frames = vec![hud.windows.layer.clone().unwrap()];
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        hud.poll().unwrap();
        frames.push(hud.windows.layer.clone().unwrap());
    }
    let moved: Vec<usize> = frames.windows(2).map(|w| w[0].data().chunks(4).zip(w[1].data().chunks(4)).filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 40)).count()).collect();
    assert!(moved.iter().any(|n| *n > 150), "pixels changed between frames: {moved:?}");
}
