//! 1.6.24-draw (A2279): show-me mode only draws, and the drawing fades. FIX-CLASS show-me-must-not-act.
#[path = "control_support.rs"]
pub mod support;

use std::{sync::Arc, time::Duration};

use jarvis::{control::*, desktop::Rect};
use support::*;

async fn submit(control: &ControlHandle, update: Update) -> Result<ResultMsg, ControlError> {
    control.submit(envelope(&control.status().await.unwrap()), update).await
}

#[tokio::test]
async fn show_me_draws_and_never_acts_then_fades() {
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
    // Not yet faded.
    assert!(!control.fade_drawings(Duration::from_secs(60)).await.unwrap());
    // Faded once old enough.
    assert!(control.fade_drawings(Duration::ZERO).await.unwrap());
    assert!(!control.fade_drawings(Duration::ZERO).await.unwrap(), "nothing left to fade");
    // A normal task acts again.
    jarvis::showme::end();
    let result = submit(&control, Update::Ready(Action::Text("typed".into()))).await.unwrap();
    assert!(!matches!(result, ResultMsg::Failed(_)), "{result:?}");
}
