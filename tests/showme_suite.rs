//! 1.6.24-draw (A2279): show-me mode only draws, and the drawing stays until a click / Escape (1.6.25, Joel 21 Dec: no timer). FIX-CLASS show-me-must-not-act.
#[path = "control_support.rs"]
pub mod support;

use std::{sync::Arc, time::Duration};

use jarvis::{control::*, desktop::{InputEvent, InputKind, InputSource, MouseButton, Rect}};
use support::*;

async fn submit(control: &ControlHandle, update: Update) -> Result<ResultMsg, ControlError> {
    control.submit(envelope(&control.status().await.unwrap()), update).await
}

#[tokio::test]
async fn show_me_draws_and_never_acts_then_stays_until_cleared() {
    let io = Arc::new(Harness::default());
    let control = io.start().await;
    jarvis::showme::begin();
    // Acting is refused, nothing reaches the desktop.
    for update in [Update::Ready(Action::Text("typed".into()))] {
        let result = submit(&control, update).await.unwrap();
        assert!(matches!(result, ResultMsg::Failed(_)), "{result:?}");
    }
    assert!(io.applied.lock().unwrap().is_empty(), "show-me mode must not act");
    // Drawing is allowed.
    let boxed = Update::Ready(Action::Box { bounds: Rect { x: 10, y: 10, width: 100, height: 40 } });
    let result = submit(&control, boxed).await.unwrap();
    assert!(!matches!(result, ResultMsg::Failed(_)), "{result:?}");
    // It stays: nothing takes it down on its own.
    assert!(jarvis::showme::drawn(), "show-me drawing is marked as up");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(jarvis::showme::drawn(), "no timer");
    // Jarvis's own (synthetic) click never counts.
    io.input.push(InputEvent { at: tokio::time::Instant::now(), source: InputSource::Synthetic, kind: InputKind::Button { button: MouseButton::Left, pressed: true, on_overlay: false } });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(jarvis::showme::drawn(), "Jarvis's own click must not clear it");
    // The person's click takes it down.
    io.physical(InputKind::Button { button: MouseButton::Left, pressed: true, on_overlay: false });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!jarvis::showme::drawn(), "a click clears it");
    // A second drawing: the person's Escape takes it down.
    let boxed = Update::Ready(Action::Box { bounds: Rect { x: 20, y: 20, width: 80, height: 30 } });
    let result = submit(&control, boxed).await.unwrap();
    assert!(!matches!(result, ResultMsg::Failed(_)), "{result:?}");
    assert!(jarvis::showme::drawn());
    io.physical(InputKind::Key { key: "Escape".into(), pressed: true });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!jarvis::showme::drawn(), "Escape clears it");
    assert!(!control.clear_showme("close").await.unwrap(), "nothing left to clear");
    // A normal task acts again.
    jarvis::showme::end();
    let result = submit(&control, Update::Ready(Action::Text("typed".into()))).await.unwrap();
    assert!(!matches!(result, ResultMsg::Failed(_)), "{result:?}");
}
