use std::time::Duration;

use jarvis::{
    audio::{AudioBackend, MockAudio},
    desktop::*,
    overlay::*,
    ui_copy::*,
};
use futures::{StreamExt, poll};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

const LEFT: Rect = Rect {
    x: -150,
    y: -25,
    width: 150,
    height: 100,
};
const RIGHT: Rect = Rect {
    x: 0,
    y: 0,
    width: 200,
    height: 150,
};
const START: NormPoint = NormPoint { x: 0.0, y: 0.0 };
const END: NormPoint = NormPoint { x: 1.0, y: 1.0 };

fn displays() -> Vec<MonitorInfo> {
    vec![
        MonitorInfo {
            id: "left".into(),
            bounds: LEFT,
            scale_factor: 1.25,
            primary: false,
        },
        MonitorInfo {
            id: "right".into(),
            bounds: RIGHT,
            scale_factor: 2.0,
            primary: true,
        },
    ]
}

#[test]
fn mixed_dpi_offsets_round_trip_every_pixel() {
    let map = CoordinateMapper::new(displays()).unwrap();
    assert_eq!(
        map.bounds(None).unwrap(),
        Rect {
            x: -150,
            y: -25,
            width: 350,
            height: 175
        }
    );
    assert_eq!(map.to_physical(Some("left"), END).unwrap(), (-1, 74));
    assert_eq!(map.to_physical(Some("right"), END).unwrap(), (199, 149));
    assert_eq!(map.to_physical(None, START).unwrap(), (-150, -25));
    for monitor in displays() {
        let b = monitor.bounds;
        for y in b.y..b.y + b.height as i32 {
            for x in b.x..b.x + b.width as i32 {
                let point = map.to_normalized(None, x, y).unwrap();
                let logical = map.to_logical(None, point).unwrap();
                assert_eq!(logical.monitor_id, monitor.id);
                assert_eq!(logical.x, f64::from(x - b.x) / monitor.scale_factor);
                assert_eq!(logical.y, f64::from(y - b.y) / monitor.scale_factor);
                let normalized = map.from_logical(None, &logical).unwrap();
                assert_eq!(map.to_physical(None, normalized).unwrap(), (x, y));
            }
        }
    }
    assert!(map.to_logical(None, NormPoint { x: 0.1, y: 1.0 }).is_err());
    assert!(map.to_physical(Some("missing"), END).is_err());
    assert!(
        map.to_physical(
            None,
            NormPoint {
                x: f64::NAN,
                y: 0.2
            }
        )
        .is_err()
    );
    assert!(map.to_normalized(Some("left"), 0, 1).is_err());
}

async fn apply(
    d: &dyn DesktopBackend,
    id: u64,
    primitive: Primitive,
) -> Result<Receipt, DesktopError> {
    d.apply(id, primitive, CancellationToken::new()).await
}

#[tokio::test]
async fn cropped_observation_keeps_original_bounds_and_expires_on_dpi_change() {
    let d = FakeDesktop::with_monitors(displays()).unwrap();
    let mut frame = image::RgbaImage::new(350, 175);
    frame.put_pixel(150, 25, image::Rgba([40, 80, 120, 255]));
    d.set_frame(frame).unwrap();
    let mut req = CaptureRequest {
        monitor_id: Some("right".into()),
        max_size: None,
    };
    let full = d.observe(req.clone()).await.unwrap();
    assert_eq!(full.frame.get_pixel(0, 0).0, [40, 80, 120, 255]);
    assert!(full.pointer.is_none());
    req.max_size = Some((40, 40));
    let scaled = d.observe(req.clone()).await.unwrap();
    assert_eq!(scaled.frame.dimensions(), (40, 30));
    assert_eq!(scaled.bounds, RIGHT);
    let id = scaled.observation_id;
    apply(&d, id, Primitive::Move { point: END }).await.unwrap();
    let obs = d.observe(Default::default()).await.unwrap();
    assert_eq!(
        obs.pointer.unwrap().point.to_pixel(obs.bounds).unwrap(),
        (199, 149)
    );
    let mut changed = displays();
    changed[0].scale_factor = 1.5;
    d.set_monitors(changed).unwrap();
    assert!(
        matches!(apply(&d,id,Primitive::Move {point:START}).await,Err(DesktopError::StaleObservation(n)) if n == id)
    );
    req.max_size = Some((0, 32));
    assert!(matches!(
        d.observe(req).await,
        Err(DesktopError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn observation_ring_is_bounded_and_rejects_evicted_actions() {
    let d = FakeDesktop::with_monitors(displays()).unwrap();
    let first = d.observe(Default::default()).await.unwrap();
    for _ in 0..32 {
        d.observe(Default::default()).await.unwrap();
    }
    let ring = d.observations();
    assert_eq!(ring.len(), 16);
    assert!(
        ring.windows(2)
            .all(|pair| pair[0].observation_id + 1 == pair[1].observation_id
                && pair[0].captured_at <= pair[1].captured_at)
    );
    assert!(matches!(
        apply(
            &d,
            first.observation_id,
            Primitive::Press {
                button: MouseButton::Left
            }
        )
        .await,
        Err(DesktopError::StaleObservation(_))
    ));
    assert!(d.recorded().is_empty());
}

fn drag() -> Primitive {
    Primitive::Drag {
        from: START,
        to: END,
        button: MouseButton::Left,
    }
}

#[tokio::test(start_paused = true)]
async fn drag_has_ordered_intermediate_motion_and_a_receipt() {
    let d = FakeDesktop::with_monitors(displays()).unwrap();
    let obs = d.observe(Default::default()).await.unwrap();
    let mut events = d.events();
    let receipt = apply(&d, obs.observation_id, drag()).await.unwrap();
    assert!(receipt.started_at < receipt.completed_at);
    assert_eq!(receipt.observation_id, obs.observation_id);
    assert_eq!(d.recorded(), [drag()]);
    assert!(d.held_buttons().is_empty());
    let mut down = false;
    let mut path = vec![];
    loop {
        let event = events.next().await.unwrap().unwrap();
        assert_eq!(event.source, InputSource::Synthetic);
        match event.kind {
            InputKind::Button { pressed: true, .. } => down = true,
            InputKind::Motion { dx, dy } if down => path.push((dx, dy)),
            InputKind::Button { pressed: false, .. } => break,
            _ => {}
        }
    }
    assert!(path.len() > 1 && path.iter().all(|&(dx, dy)| dx > 0.0 && dy > 0.0));
    assert_eq!(path.iter().map(|p| p.0).sum::<f64>(), 349.0);
    assert_eq!(path.iter().map(|p| p.1).sum::<f64>(), 174.0);
}

#[tokio::test]
async fn cancellation_drop_and_failure_release_all_inputs() {
    let d = FakeDesktop::with_monitors(displays()).unwrap();
    let id = d.observe(Default::default()).await.unwrap().observation_id;
    let token = CancellationToken::new();
    let mut pending = d.apply(id, drag(), token.clone());
    assert!(poll!(&mut pending).is_pending());
    assert_eq!(d.held_buttons(), [MouseButton::Left]);
    token.cancel();
    assert!(matches!(pending.await, Err(DesktopError::Cancelled)));
    assert!(d.held_buttons().is_empty());
    let mut chord = d.apply(
        id,
        Primitive::Key {
            chord: vec!["Ctrl".into(), "a".into()],
        },
        CancellationToken::new(),
    );
    assert!(poll!(&mut chord).is_pending());
    assert_eq!(d.held_keys(), ["Ctrl"]);
    drop(chord);
    assert!(d.held_keys().is_empty());
    assert!(d.recorded().is_empty());
    apply(
        &d,
        id,
        Primitive::Press {
            button: MouseButton::Right,
        },
    )
    .await
    .unwrap();
    assert!(
        apply(
            &d,
            id,
            Primitive::Drag {
                from: START,
                to: NormPoint { x: 1.2, y: 0.5 },
                button: MouseButton::Left
            }
        )
        .await
        .is_err()
    );
    assert!(d.held_buttons().is_empty());
    let mut drag = d.apply(id, drag(), CancellationToken::new());
    assert!(poll!(&mut drag).is_pending());
    d.release_all_inputs().await.unwrap();
    assert!(d.held_buttons().is_empty());
    assert!(matches!(drag.await, Err(DesktopError::Cancelled)));
}

#[tokio::test]
async fn physical_and_synthetic_injection_do_not_share_held_state() {
    let d = FakeDesktop::new();
    let mut stream = d.events();
    let kind = InputKind::Button {
        button: MouseButton::Right,
        pressed: true,
        on_overlay: false,
    };
    d.inject_physical(kind.clone());
    d.inject_synthetic(kind.clone());
    for expected in [InputSource::Physical, InputSource::Synthetic] {
        let event = stream.next().await.unwrap().unwrap();
        assert_eq!(event.source, expected);
        assert_eq!(event.kind, kind);
    }
    assert!(d.held_buttons().is_empty());
}

#[tokio::test]
async fn pointer_reports_scroll_once_per_sample() {
    let d = FakeDesktop::with_monitors(displays()).unwrap();
    let id = d.observe(Default::default()).await.unwrap().observation_id;
    apply(
        &d,
        id,
        Primitive::Scroll {
            target: END,
            delta: -3,
        },
    )
    .await
    .unwrap();
    d.inject_physical(InputKind::Scroll { delta: 1 });
    let sample = d
        .observe(Default::default())
        .await
        .unwrap()
        .pointer
        .unwrap();
    assert_eq!(sample.point, END);
    assert_eq!(sample.scroll, -2);
    assert_eq!(
        d.observe(Default::default())
            .await
            .unwrap()
            .pointer
            .unwrap()
            .scroll,
        0
    );
}

#[tokio::test]
async fn mock_audio_flush_preserves_microphone_frames() {
    let audio = MockAudio::new();
    let mut input = audio.capture_16k();
    audio.push_capture(vec![i16::MIN, 7, i16::MAX]).unwrap();
    audio.play_24k(vec![11; 480]).await.unwrap();
    assert!(audio.is_playing());
    audio.flush_playback().await.unwrap();
    assert!(!audio.is_playing());
    assert!(audio.playback().is_empty());
    assert_eq!(
        input.next().await.unwrap().unwrap(),
        [i16::MIN, 7, i16::MAX]
    );
}

const WORKSPACE: Rect = Rect {
    x: 0,
    y: 0,
    width: 960,
    height: 540,
};

fn scene(pill: PillState) -> Scene {
    let at = |x, y| NormPoint::from_pixel(WORKSPACE, x, y).unwrap();
    Scene {
        revision: 9,
        bounds: WORKSPACE,
        pill,
        shapes: vec![
            OverlayShape::Circle {
                center: at(160, 210),
                radius_px: 42.0,
            },
            OverlayShape::Box {
                bounds: Rect {
                    x: 320,
                    y: 140,
                    width: 180,
                    height: 96,
                },
            },
            OverlayShape::Arrow {
                from: at(200, 350),
                to: at(430, 350),
            },
            OverlayShape::Label {
                at: at(550, 170),
                text: STATUS_LISTENING.into(),
            },
        ],
    }
}

fn center(r: Rect) -> (i32, i32) {
    (r.x + (r.width / 2) as i32, r.y + (r.height / 2) as i32)
}

fn review(id: u64, deadline: Instant) -> PillState {
    PillState::Reviewing(ReviewPrompt {
        auto: false,
        review_id: id,
        summary: STATUS_REVIEWING.into(),
        deadline,
    })
}

#[tokio::test]
async fn overlay_rasterizes_four_shapes_and_hides_nested_captures() {
    let overlay = FakeOverlay::new();
    let mut events = overlay.events();
    let mut s = scene(PillState::Running);
    overlay.present(s.clone()).await.unwrap();
    let frame = overlay.render().unwrap().unwrap();
    for (x, y) in [(202, 210), (400, 140), (300, 350), (555, 182)] {
        assert!(
            frame.canvas.pixel(x, y).unwrap().alpha() > 0,
            "missing pixels at ({x},{y})"
        );
    }
    assert_eq!(frame.canvas.pixel(160, 210).unwrap().alpha(), 0);
    assert_eq!(frame.pill.pixel(0, 0).unwrap().alpha(), 0);
    let orb = frame.pill.pixel(24, 28).unwrap();
    assert_eq!(
        [orb.red(), orb.green(), orb.blue(), orb.alpha()],
        [61, 180, 109, 255]
    );
    let outline = frame.canvas.pixel(300, 350).unwrap();
    assert_eq!(
        [outline.red(), outline.green(), outline.blue()],
        [217, 74, 92]
    );
    assert!(frame.layout.confirm.is_none());
    let (x, y) = center(frame.layout.editor.unwrap());
    overlay.click(x, y);
    assert_eq!(
        events.next().await.unwrap().unwrap(),
        OverlayEvent::BeginEdit
    );
    overlay.hide_for_capture().await.unwrap();
    overlay.hide_for_capture().await.unwrap();
    overlay.click(x, y);
    s.revision += 1;
    s.pill = PillState::Paused;
    overlay.present(s.clone()).await.unwrap();
    overlay.restore_after_capture().await.unwrap();
    assert!(overlay.is_hidden() && overlay.render().unwrap().is_none());
    overlay.restore_after_capture().await.unwrap();
    assert!(!overlay.is_hidden());
    assert_eq!(overlay.scene(), Some(s.clone()));
    let (x, y) = center(PillLayout::new(&s, WORKSPACE).resume.unwrap());
    overlay.click(x, y);
    assert_eq!(
        events.next().await.unwrap().unwrap(),
        OverlayEvent::ResumeClicked
    );
    let noop = NoopOverlay::new();
    noop.present(s).await.unwrap();
    assert!(
        timeout(Duration::from_millis(5), noop.events().next())
            .await
            .is_err()
    );
}

#[test]
fn review_countdown_and_buttons_never_confirm_a_timeout() {
    let now = Instant::now();
    let deadline = now + Duration::from_millis(2001);
    let s = scene(review(23, deadline));
    let layout = PillLayout::new(&s, WORKSPACE);
    assert!(layout.editor.is_none() && layout.resume.is_none());
    assert_eq!(
        s.pill.countdown(now),
        Some(FMT_AUTO_CANCEL.replace("{}", "3"))
    );
    assert_eq!(
        s.pill.countdown(deadline),
        Some(FMT_AUTO_CANCEL.replace("{}", "0"))
    );
    let hit = |rect: Rect, when| {
        let (x, y) = center(rect);
        layout.hit_test(&s.pill, x, y, when)
    };
    assert_eq!(
        hit(layout.confirm.unwrap(), now),
        Some(OverlayEvent::ConfirmClicked(23))
    );
    assert_eq!(
        hit(layout.cancel.unwrap(), now),
        Some(OverlayEvent::CancelClicked(23))
    );
    assert_eq!(
        hit(layout.confirm.unwrap(), deadline),
        Some(OverlayEvent::CancelClicked(23))
    );
    assert_eq!(
        hit(layout.stop.unwrap(), deadline),
        Some(OverlayEvent::StopClicked)
    );
    assert_eq!(layout.hit_test(&s.pill, -1, 30, now), None);
}
