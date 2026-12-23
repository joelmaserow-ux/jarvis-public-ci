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
    /// 1.5.7 item 8: what the dialogue knows about the reply being run; None means every step takes its own look.
    pub batch: Option<Arc<super::batch::Batch>>,
    /// 1.5.7 item 8: `last` still shows the screen from before some steps of a batch whose look was skipped.
    pub stale: bool,
    /// 1.6.0: the next look follows a step that opened a page or app, so wait for it to finish loading.
    pub loading: bool,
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
        self.stale = false;
        self.loading = false;
        Ok(observation)
    }

    /// 1.5.7 item 8: this step may skip its own look because another step of the same reply follows. Only when the window
    /// in front is still the one the step started in (then the frame is refreshed with the window alone); on any doubt
    /// the caller takes the normal look.
    pub async fn try_skip_look(&mut self, was: Option<&crate::desktop::WindowInfo>) -> bool {
        let (Some(batch), Some(was)) = (self.batch.clone(), was) else { return false };
        if self.last.is_none() || self.ctx.cancellation_token.is_cancelled() {
            return false;
        }
        let more = tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => false,
            more = batch.more_coming(super::batch::MORE_WAIT) => more,
        };
        if !more {
            return false;
        }
        let Ok(Some(now)) = self.wait(self.desktop.foreground()).await else { return false };
        if now.id != was.id {
            return false;
        }
        let Some(last) = self.last.as_mut() else { return false };
        last.active_window = Some(now);
        self.stale = true;
        crate::testhook::log_always("batch_look_skipped", "");
        true
    }

    pub async fn before(&mut self) -> Result<Observation, ControlError> {
        match &self.last {
            Some(value) => Ok(value.clone()),
            None => self.capture(self.capture_request.clone()).await,
        }
    }

    // A failed refresh after an input cannot leave its original frame current.
    // FIX-CLASS fixed-wait-instead-of-settle (1.5.6, Joel 19 Dec 2026 ~5:58pm stream spec: "act when N consecutive
    // frames hash-equal instead of fixed waits"): the look after an action is taken when two consecutive frames
    // match (about 40 ms apart, at most 5 looks), not at once and not after a fixed pause.
    // OWNER: control/work.rs TEST: cargo test --lib settle_
    pub async fn after(&mut self) -> Result<Observation, ResultMsg> {
        self.last = None;
        let request = self.capture_request.clone();
        let shot = if crate::desktop::stream::settle_enabled() {
            self.capture_settled(request).await
        } else {
            self.capture(request).await
        };
        shot
            .map_err(|err| ResultMsg::Failed(format!("Action executed. Capture failed: {err}")))
    }

    /// Capture with the overlay hidden once, looking again until the screen has stopped changing.
    async fn capture_settled(&mut self, request: CaptureRequest) -> Result<Observation, ControlError> {
        use crate::desktop::stream::{SETTLE_GAP, SETTLE_MAX_PROBES, Settler, settle_sig};
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        let started = Instant::now();
        let result = async {
            self.wait(self.overlay.hide_for_capture()).await?;
            let mut settler = Settler::default();
            let mut looks = 0usize;
            loop {
                let observation = self.wait(self.desktop.observe(request.clone())).await?;
                looks += 1;
                let mut settled = settler.push(settle_sig(&observation.frame));
                let (need, cap) = if self.loading {
                    (crate::desktop::stream::LOAD_EQUAL, crate::desktop::stream::LOAD_MAX_PROBES)
                } else {
                    (0, SETTLE_MAX_PROBES)
                };
                if need > 0 {
                    settled = settler.run() >= need;
                }
                if settled || looks > cap {
                    crate::testhook::log_always(
                        "settle",
                        format!("looks={looks} settled={settled} loading={} ms={}", self.loading, started.elapsed().as_millis()),
                    );
                    return Ok::<_, ControlError>(observation);
                }
                self.wait(async {
                    tokio::time::sleep(SETTLE_GAP).await;
                    Ok::<_, ModelError>(())
                })
                .await?;
            }
        }
        .await;
        let restored = self.overlay.restore_after_capture().await;
        let observation = result?;
        restored?;
        self.capture_request = request;
        self.last = Some(observation.clone());
        self.stale = false;
        Ok(observation)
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

    /// Jarvis 1.5.1 (Joel 19 Dec 2026: "When I move my mouse I don't want it to just stop working"): the person may
    /// switch tabs or apps while Jarvis works. Before any click, drag, scroll or typing, check that the window Claude
    /// looked at is still in front. If not, bring it back (Follow me ON) and carry on with the same coordinates, or
    /// hand Claude a fresh screenshot instead of ever applying coordinates to the person's own window. Never waits
    /// for the person to stop moving the mouse.
    async fn keep_target_in_front(&mut self, before: &Observation) -> Result<Option<ResultMsg>, ControlError> {
        let Some(want) = before.active_window.clone() else {
            return Ok(None);
        };
        let Some(now) = self.wait(self.desktop.foreground()).await? else {
            return Ok(None);
        };
        if now.id == want.id {
            return Ok(None);
        }
        crate::testhook::log_always("foreground_changed", format!("{} -> {}", want.title, now.title));
        let mut note = format!(
            "You switched to \"{}\" while Jarvis was working, so this step was not done. Here is a fresh screenshot of what is in front now. Look again, then carry on with the same task.",
            now.title
        );
        if crate::settings::follow_me() && !want.title.trim().is_empty() {
            if self.wait(native::launch("focus_window", &want.title)).await.is_ok() {
                self.wait(async {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Ok::<_, ModelError>(())
                })
                .await?;
                if let Some(front) = self.wait(self.desktop.foreground()).await?
                    && front.id == want.id
                {
                    return Ok(None);
                }
            }
            note = format!(
                "Jarvis tried to bring \"{}\" back to the front but \"{}\" is still in front, so this step was not done. Here is a fresh screenshot. Look again, then carry on with the same task.",
                want.title, now.title
            );
        }
        self.last = None;
        self.capture(self.capture_request.clone()).await?;
        Ok(Some(ResultMsg::Failed(note)))
    }

    /// A step that would close a window or tab when the person's words never asked for that is refused, with the reason.
    async fn unasked_close(&mut self, update: &Update, before: &Observation) -> Result<Option<ResultMsg>, ControlError> {
        let what = match update {
            Update::Ready(Action::Key { chord }) if super::pages::closes(chord) => chord.join("+"),
            Update::Ready(Action::Click { target: Target::Point(point), .. }) if !super::pages::close_wanted() => {
                let (x, y) = point.to_pixel(before.bounds)?;
                match self.wait(async { Ok::<_, ModelError>(self.desktop.close_button_at(x, y).await) }).await? {
                    Some(title) => format!("X of {title}"),
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        if super::pages::close_wanted() {
            return Ok(None);
        }
        crate::testhook::log_always("unasked_close_refused", what);
        Ok(Some(ResultMsg::Failed(super::pages::LEAVE_OPEN.into())))
    }

    /// True when a page Jarvis already has open now shows what `url` asks for, so no new tab is needed.
    async fn page_reused(&mut self, id: u64, before: &Observation, url: &str) -> Result<bool, ControlError> {
        use super::pages::Plan;
        let title = before.active_window.as_ref().map(|w| w.title.as_str());
        let plan = super::pages::plan(url, title);
        crate::testhook::log_always("page_plan", format!("{plan:?} {url}"));
        match plan {
            Plan::Open => Ok(false),
            Plan::InFront => Ok(true),
            Plan::BringBack(title) => {
                if self.wait(native::launch("focus_window", &title)).await.is_err() {
                    return Ok(false);
                }
                self.wait(async {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Ok::<_, ModelError>(())
                })
                .await?;
                Ok(self.wait(self.desktop.foreground()).await?.is_some_and(|w| w.title == title))
            }
            Plan::SameTab => {
                // The person may have switched windows since that look: never type an address into another app.
                let now = self.wait(self.desktop.foreground()).await?;
                if now.is_none_or(|w| Some(w.title.as_str()) != title || !crate::desktop::uia::is_browser(&w)) {
                    return Ok(false);
                }
                self.apply(id, Primitive::Key { chord: vec!["Ctrl".into(), "l".into()] }).await?;
                self.apply(id, Primitive::Text(url.to_owned())).await?;
                // Delete drops the ending the address bar may have filled in from history.
                self.apply(id, Primitive::Key { chord: vec!["Delete".into()] }).await?;
                self.apply(id, Primitive::Key { chord: vec!["Enter".into()] }).await?;
                self.loading = true;
                super::pages::opened(url, title, None);
                Ok(true)
            }
        }
    }

    /// One browser tool in Jarvis's own window. The screenshot it returns becomes the observation Claude sees next.
    async fn browser_tool(&mut self, tool: &str, target: &str) -> Result<ResultMsg, ControlError> {
        crate::learn::taint();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 62);
        let started_at = Instant::now();
        let args: serde_json::Value = serde_json::from_str(target).unwrap_or_default();
        let outcome = self
            .wait(async { Ok::<_, ModelError>(crate::browser::run(tool, &args).await) })
            .await?;
        // 1.6.24 idea 21: a small label on the pill says where Jarvis is working while he uses other windows.
        if outcome.is_ok() && crate::learn::background() {
            let label = format!("Working in {}", crate::browser::last_where());
            crate::testhook::log_always("working_in", &label);
            let _ = self.overlay.heard(label).await;
        }
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(message) => return Ok(ResultMsg::Failed(message)),
        };
        let observation_id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(png) = &outcome.png
            && let Ok(frame) = image::load_from_memory(png)
        {
            let frame = frame.to_rgba8();
            let bounds = crate::desktop::Rect { x: 0, y: 0, width: frame.width(), height: frame.height() };
            self.last = Some(Observation {
                observation_id,
                captured_at: Instant::now(),
                bounds,
                frame: Arc::new(frame),
                monitors: vec![crate::desktop::MonitorInfo { id: "jarvis-browser".into(), bounds, scale_factor: 1.0, primary: true }],
                active_window: None,
                pointer: None,
            });
        }
        Ok(ResultMsg::Verified(Evidence {
            observation_id,
            verdict: Verdict::Confirmed { reason: outcome.said },
            elapsed: started_at.elapsed(),
        }))
    }

    async fn files_tool(&mut self, target: String) -> Result<ResultMsg, ControlError> {
        crate::learn::taint();
        let started_at = Instant::now();
        let args: serde_json::Value = serde_json::from_str(&target).unwrap_or_default();
        crate::testhook::log_always("files", args["op"].as_str().unwrap_or_default());
        let done = self
            .wait(async {
                Ok::<_, ModelError>(tokio::task::spawn_blocking(move || crate::files::run(&args)).await.unwrap_or_else(|e| Err(e.to_string())))
            })
            .await?;
        Ok(match done {
            Ok(said) => ResultMsg::Verified(Evidence {
                observation_id: self.last.as_ref().map(|o| o.observation_id).unwrap_or_default(),
                verdict: Verdict::Confirmed { reason: said },
                elapsed: started_at.elapsed(),
            }),
            Err(why) => ResultMsg::Failed(why),
        })
    }

    pub async fn execute(&mut self, update: Update) -> Result<ResultMsg, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        // Jarvis 1.4.0: the real spoken test times "last word -> Claude's first action" from this line.
        if crate::testhook::recording() {
            crate::testhook::log_always("action", format!("{update:?}").chars().take(80).collect::<String>());
            // 1.6.31: the rig reads the whole typed message (the line above is cut at 80 characters, so K21 could not see the corrected time).
            if let Update::Ready(Action::Text(t)) = &update {
                crate::testhook::log_always("typed_text", t.replace('\n', " / "));
            }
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
        // Follow me OFF: Jarvis's own browser window, driven over DevTools. No screenshot of the person's screen,
        // no SendInput, no focus change.
        if let Update::SemanticAction { intent, target, .. } = &update
            && crate::browser::is_tool(intent)
        {
            let (intent, target) = (intent.clone(), target.clone());
            return self.browser_tool(&intent, &target).await;
        }
        // 1.6.49: file jobs touch no window and need no screenshot.
        if let Update::SemanticAction { intent, target, .. } = &update
            && intent == "files"
        {
            return self.files_tool(target.clone()).await;
        }
        let before = self.before().await?;
        let id = before.observation_id;
        let started_at = Instant::now();
        let mut predicate = None;
        let mut grounded = false;
        let mut effect = String::new();
        let window_may_change = super::batch::changes_window(&update);
        let physical = matches!(
            &update,
            Update::Ready(Action::Key { .. } | Action::Text(_) | Action::Click { .. } | Action::Drag { .. } | Action::Scroll { .. })
        ) || matches!(&update, Update::SemanticAction { intent, .. }
            if !matches!(intent.to_ascii_lowercase().as_str(), "open_url" | "launch_app" | "focus_window") && !crate::browser::is_tool(intent));
        if physical && let Some(message) = self.keep_target_in_front(&before).await? {
            return Ok(message);
        }
        if let Some(message) = self.unasked_close(&update, &before).await? {
            return Ok(message);
        }
        // 1.6.24 idea 18: the steps of a task are kept so the same words can replay them without Claude. Noted here,
        // after the refusals above: a step that was not done must not be done on replay.
        crate::learn::note(&update);
        let mut page = None;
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
                        let single = name == "open_url" && native::urls(&target).len() == 1;
                        if single && self.page_reused(id, &before, target.trim()).await? {
                            // The page was already open: Claude looks at it (or at the narrower search) next.
                            let after = match self.after().await {
                                Ok(observation) => observation,
                                Err(message) => return Ok(message),
                            };
                            return Ok(ResultMsg::Verified(Evidence {
                                observation_id: after.observation_id,
                                verdict: Verdict::Confirmed {
                                    reason: "The page is on screen in the tab already open; no second tab was opened. Read the answer from it (scroll if needed).".into(),
                                },
                                elapsed: started_at.elapsed(),
                            }));
                        }
                        self.wait(native::launch(name, &target)).await?;
                        if single {
                            page = Some(target.trim().to_owned());
                        } else if name == "open_url" {
                            // Several links: each is a page Jarvis now has open.
                            let title = before.active_window.as_ref().map(|w| w.title.as_str());
                            for url in native::urls(&target) {
                                super::pages::opened(url, title, None);
                            }
                        }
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
        // 1.5.7 item 8: another step of this reply follows, so no look and no check after this one.
        if !window_may_change && self.try_skip_look(before.active_window.as_ref()).await {
            let grounding =
                grounded.then(|| receipt.started_at.saturating_duration_since(started_at));
            return Ok(executed(receipt, grounding));
        }
        let after = match self.after().await {
            Ok(frame) => frame,
            Err(failure) => return Ok(failure),
        };
        if let Some(url) = &page {
            let title = |o: &Observation| o.active_window.as_ref().map(|w| w.title.clone());
            super::pages::opened(url, title(&before).as_deref(), title(&after).as_deref());
        }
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
