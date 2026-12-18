//! One in-flight operation. Only the owner polls this future, so cancellation
//! never leaves a detached task able to inject input into a later generation.
use std::future::Future;

use crate::{
    desktop::Primitive,
    models::{Check, Ctx, Motor, OsPredicate, Verify},
};

use super::*;

pub(super) struct Work {
    pub ctx: Ctx,
    pub desktop: Arc<dyn DesktopBackend>,
    pub verify: Arc<dyn Verify>,
    pub motor: Arc<dyn Motor>,
    pub continuous: bool,
    pub marker: Option<OverlayShape>,
    pub overlay: Arc<dyn Overlay>,
    pub capture_request: CaptureRequest,
    pub last: Option<Observation>,
}

impl Work {
    pub async fn wait<T, E: Into<ControlError>>(
        &self,
        future: impl Future<Output = Result<T, E>>,
    ) -> Result<T, ControlError> {
        tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => Err(ModelError::Cancelled.into()),
            _ = tokio::time::sleep_until(self.ctx.deadline) => {
                self.ctx.cancellation_token.cancel();
                Err(ModelError::DeadlineExceeded.into())
            }
            result = future => result.map_err(Into::into),
        }
    }

    pub async fn capture(&mut self, request: CaptureRequest) -> Result<Observation, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        let result = async {
            self.wait(self.overlay.hide_for_capture()).await?;
            self.wait(self.desktop.observe(request.clone())).await
        }
        .await;
        // Restoration must run even if the generation was cancelled during capture.
        let restored = self.overlay.restore_after_capture().await;
        let observation = result?;
        restored?;
        self.capture_request = request;
        self.last = Some(observation.clone());
        Ok(observation)
    }

    pub async fn before(&mut self) -> Result<Observation, ControlError> {
        match &self.last {
            Some(value) => Ok(value.clone()),
            None => self.capture(self.capture_request.clone()).await,
        }
    }

    // A failed refresh after an input cannot leave its original frame current.
    pub async fn after(&mut self) -> Result<Observation, ResultMsg> {
        self.last = None;
        self.capture(self.capture_request.clone())
            .await
            .map_err(|err| ResultMsg::Failed(format!("Action executed. Capture failed: {err}")))
    }

    pub async fn apply(&self, id: u64, primitive: Primitive) -> Result<Receipt, ControlError> {
        // Even a backend returning immediately must give pending takeover events
        // a chance to preempt the next primitive in a burst.
        tokio::task::yield_now().await;
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(DesktopError::Cancelled.into());
        }
        self.wait(
            self.desktop
                .apply(id, primitive, self.ctx.cancellation_token.clone()),
        )
        .await
    }

    pub async fn execute(&mut self, update: Update) -> Result<ResultMsg, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        // Jarvis 1.4.0: the real spoken test times "last word -> Claude's first action" from this line.
        if crate::testhook::enabled() {
            crate::testhook::log_always("action", format!("{update:?}").chars().take(80).collect::<String>());
        }
        if let Update::Ready(Action::Wait(delay)) = update {
            let started_at = Instant::now();
            let until = started_at
                .checked_add(delay)
                .ok_or_else(|| ControlError::InvalidRequest("Invalid wait".into()))?;
            tokio::select! {
                _ = self.ctx.cancellation_token.cancelled() => return Err(ModelError::Cancelled.into()),
                _ = tokio::time::sleep_until(until) => {}
            }
            let observation_id = self
                .last
                .as_ref()
                .map(|o| o.observation_id)
                .unwrap_or_default();
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if matches!(update, Update::Ready(Action::Inspect { target: None })) {
            let started_at = Instant::now();
            let observation_id = self
                .capture(self.capture_request.clone())
                .await?
                .observation_id;
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        let before = self.before().await?;
        let id = before.observation_id;
        let started_at = Instant::now();
        let mut predicate = None;
        let mut grounded = false;
        let mut effect = String::new();
        let receipt = match update {
            Update::SemanticAction {
                intent,
                target,
                expected_effect,
            } => {
                effect = expected_effect;
                match intent.to_ascii_lowercase().as_str() {
                    "clipboard_paste" => {
                        let primitive = if target.is_empty() {
                            let modifier = if cfg!(target_os = "macos") {
                                "Meta"
                            } else {
                                "Ctrl"
                            };
                            Primitive::Key {
                                chord: vec![modifier.into(), "v".into()],
                            }
                        } else {
                            Primitive::Text(target)
                        };
                        self.apply(id, primitive).await?
                    }
                    "focus_window" if native::focused(&before, &target) => {
                        return Ok(ResultMsg::Verified(Evidence {
                            observation_id: id,
                            verdict: Verdict::Confirmed {
                                reason: "Window already focused".into(),
                            },
                            elapsed: started_at.elapsed(),
                        }));
                    }
                    "open_help" => {
                        // Skydive parity #12: press F1, then say which window came up, so Claude can learn the app.
                        self.apply(id, Primitive::Key { chord: vec!["F1".into()] }).await?;
                        self.wait(async {
                            tokio::time::sleep(Duration::from_millis(1200)).await;
                            Ok::<_, ModelError>(())
                        })
                        .await?;
                        let after = match self.after().await {
                            Ok(observation) => observation,
                            Err(message) => return Ok(message),
                        };
                        let verdict = help_verdict(before.active_window.as_ref(), after.active_window.as_ref());
                        crate::testhook::log_always("open_help", format!("{verdict:?}"));
                        return Ok(ResultMsg::Verified(Evidence {
                            observation_id: after.observation_id,
                            verdict,
                            elapsed: started_at.elapsed(),
                        }));
                    }
                    name @ ("open_url" | "launch_app" | "focus_window") => {
                        self.wait(native::launch(name, &target)).await?;
                        if name == "focus_window" {
                            predicate = Some(OsPredicate::WindowTitleContains(target));
                        }
                        Receipt {
                            observation_id: id,
                            started_at,
                            completed_at: Instant::now(),
                        }
                    }
                    name if name == "click" || gate::destructive(name) => {
                        let query = if target.trim().is_empty() {
                            intent
                        } else {
                            target
                        };
                        let goal = motion::goal(Action::Click {
                            target: Target::Query(query),
                            button: MouseButton::Left,
                            count: 1,
                        })?;
                        grounded = true;
                        self.drive(&before, goal).await?
                    }
                    _ => return Ok(ResultMsg::Failed("Unsupported semantic action".into())),
                }
            }
            Update::Ready(Action::Key { chord }) => {
                self.apply(id, Primitive::Key { chord }).await?
            }
            Update::Ready(Action::Text(text)) => self.apply(id, Primitive::Text(text)).await?,
            Update::Ready(action) => {
                effect = match &action {
                    Action::Click { .. } => "The requested target was clicked.",
                    Action::Drag { .. } => "The item moved to its destination.",
                    Action::Scroll { .. } => "The target scrolled.",
                    _ => "",
                }
                .into();
                grounded = true;
                self.drive(&before, motion::goal(action)?).await?
            }
            _ => return Ok(ResultMsg::Failed("Unsupported action".into())),
        };
        if effect.is_empty() {
            let grounding =
                grounded.then(|| receipt.started_at.saturating_duration_since(started_at));
            return Ok(executed(receipt, grounding));
        }
        let after = match self.after().await {
            Ok(frame) => frame,
            Err(failure) => return Ok(failure),
        };
        let observation_id = after.observation_id;
        let check = Check {
            before,
            after,
            expected_effect: effect,
            predicate,
            stop_condition: None,
        };
        let verdict = self
            .wait(self.verify.assess(self.ctx.clone(), check))
            .await?;
        Ok(ResultMsg::Verified(Evidence {
            observation_id,
            verdict,
            elapsed: started_at.elapsed(),
        }))
    }
}

pub(super) fn executed(receipt: Receipt, grounding: Option<Duration>) -> ResultMsg {
    ResultMsg::Executed {
        timings: Timings {
            queued: Duration::ZERO,
            grounding,
            execution: receipt.completed_at.duration_since(receipt.started_at),
        },
        receipt,
    }
}

/// What pressing F1 did, in plain words for Claude. A window that changed, or whose title says help or manual,
/// counts as help opening; if nothing changed the app has no help to open and Claude is told so, not given an error.
pub(super) fn help_verdict(before: Option<&crate::desktop::WindowInfo>, after: Option<&crate::desktop::WindowInfo>) -> Verdict {
    let Some(after) = after else {
        return Verdict::Uncertain { reason: "No help found: there is no window in front to ask.".into() };
    };
    let title = after.title.to_ascii_lowercase();
    let wording = ["help", "manual", "guide", "documentation", "docs"].iter().any(|w| title.contains(w));
    let changed = before.is_none_or(|b| b.id != after.id || b.title != after.title);
    if changed || wording {
        Verdict::Confirmed {
            reason: format!("Help is open. Window in front now: {}. Read it on the screenshot.", after.title),
        }
    } else {
        Verdict::Uncertain {
            reason: "No help found: pressing F1 opened nothing in this app. Try its Help menu with a click, or open its online manual with open_url.".into(),
        }
    }
}

#[cfg(test)]
mod help_tests {
    use super::*;
    use crate::desktop::WindowInfo;

    fn window(id: &str, title: &str) -> WindowInfo {
        WindowInfo { id: id.into(), title: title.into(), app: None, bounds: None }
    }

    #[test]
    fn a_new_help_window_is_reported_by_title_and_no_help_is_said_plainly() {
        let app = window("1", "Notes");
        let help = window("2", "Notes Help");
        match help_verdict(Some(&app), Some(&help)) {
            Verdict::Confirmed { reason } => assert!(reason.contains("Notes Help")),
            other => panic!("{other:?}"),
        }
        // Planted: F1 changed nothing, so it is "no help found", not a failure or a false confirmation.
        match help_verdict(Some(&app), Some(&app)) {
            Verdict::Uncertain { reason } => assert!(reason.starts_with("No help found")),
            other => panic!("{other:?}"),
        }
        assert!(matches!(help_verdict(Some(&app), None), Verdict::Uncertain { .. }));
        assert!(matches!(help_verdict(None, Some(&app)), Verdict::Confirmed { .. }));
    }
}
