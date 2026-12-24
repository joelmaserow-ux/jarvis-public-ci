use crate::overlay::ReviewPrompt;

use super::*;

pub(super) struct Pending {
    pub prompt: ReviewPrompt,
    pub update: Update,
    tool_id: Option<String>,
    withdrawn: bool,
    /// The auto-proceed countdown already fired once (a second expiry cancels as before).
    pub auto_fired: bool,
}

impl Pending {
    pub(super) fn withdraw(&mut self, id: Option<&str>) {
        // A model may withdraw its own proposal. The prompt belongs to the user.
        if let Some(tool) = &self.tool_id
            && id.is_none_or(|id| id == tool)
        {
            self.withdrawn = true;
        }
    }
}

impl Owner {
    pub(super) fn propose(
        &mut self,
        update: Update,
        mut reply: Destination,
        review_id: u64,
        deadline: Instant,
    ) {
        self.status.state = Reviewing;
        self.status.review_id = Some(review_id);
        let auto = gate::auto_proceeds(&update);
        let deadline = if auto {
            deadline.min(Instant::now() + gate::AUTO_PROCEED)
        } else {
            deadline
        };
        self.pending = Some(Pending {
            prompt: ReviewPrompt {
                review_id,
                deadline,
                summary: gate::summary(&update),
                auto,
            },
            update,
            tool_id: reply.command_id.take(),
            withdrawn: false,
            auto_fired: false,
        });
        let mut scene = self.scene();
        let mut work = self.work();
        self.job = Some(Box::pin(async move {
            let result = async {
                work.wait(work.desktop.release_all_inputs()).await?;
                scene.bounds = work.before().await?.bounds;
                work.wait(work.overlay.present(scene)).await
            }
            .await;
            (work, Completion::Proposed(reply, result))
        }));
    }

    /// The visible pause ran out with no Stop: go ahead, through the same re-check a click uses.
    /// Returns false when this review must not go ahead by itself.
    pub(super) async fn auto_proceed(&mut self) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if !pending.prompt.auto || pending.auto_fired || pending.withdrawn || self.job.is_some() {
            return false;
        }
        pending.auto_fired = true;
        // Leave room for the confirming capture; a stalled re-check still expires and cancels.
        pending.prompt.deadline = Instant::now() + self.config.review_timeout;
        let id = pending.prompt.review_id;
        self.confirm_review(id, Destination::default()).await;
        true
    }

    pub(super) async fn cancel_review(&mut self, id: u64) -> Result<(), ControlError> {
        if self.status.review_id != Some(id) {
            return Err(ControlError::InvalidRequest("No matching review".into()));
        }
        self.interrupt(Paused).await
    }

    async fn refuse_withdrawn(&mut self, reply: Destination) {
        let _ = self.interrupt(Paused).await;
        self.respond(
            reply,
            Ok(ResultMsg::Failed(
                "Tool call cancelled before confirmation".into(),
            )),
        );
    }

    pub(super) async fn confirm_review(&mut self, id: u64, reply: Destination) {
        if self.status.review_id != Some(id) || self.job.is_some() {
            self.respond(
                reply,
                Err(ControlError::InvalidRequest("No matching review".into())),
            );
            return;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.withdrawn)
        {
            self.refuse_withdrawn(reply).await;
            return;
        }
        // 1.6.50 (task battery 228): a step in Jarvis's own hidden browser, or a file job, touches nothing on the
        // person's screen, so a screen that changed during the countdown is no reason to cancel it and pause.
        let off_screen = self.pending.as_ref().is_some_and(|p| {
            matches!(&p.update, Update::SemanticAction { intent, .. } if intent == "files" || crate::browser::is_tool(intent))
        });
        let mut work = self.work();
        let mut scene = self.scene();
        scene.pill = PillState::Running;
        self.job = Some(Box::pin(async move {
            let result = async {
                let before = work.last.clone().expect("review has a baseline");
                let gate = if off_screen {
                    Gate::Allow
                } else {
                    let after = work.capture(work.capture_request.clone()).await?;
                    gate::recheck(&before, &after)
                };
                if gate == Gate::Allow {
                    work.wait(work.overlay.present(scene)).await?;
                }
                Ok(gate)
            }
            .await;
            (work, Completion::Rechecked(reply, result))
        }));
    }

    pub(super) async fn rechecked(
        &mut self,
        mut reply: Destination,
        result: Result<Gate, ControlError>,
    ) {
        let pending = self
            .pending
            .take()
            .expect("recheck belongs to active review");
        // A withdrawal can also arrive during the asynchronous screen capture.
        if pending.withdrawn {
            self.refuse_withdrawn(reply).await;
            return;
        }
        reply.command_id = pending.tool_id;
        self.status.review_id = None;
        let result = match result {
            Ok(Gate::Allow) if Instant::now() < pending.prompt.deadline => {
                self.status.state = Running;
                self.execute(pending.update, reply);
                return;
            }
            Ok(Gate::Block(reason)) => Ok(ResultMsg::Failed(reason)),
            Ok(_) => Ok(ResultMsg::Failed("Review expired".into())),
            Err(err) => Err(err),
        };
        let _ = self.interrupt(Paused).await;
        self.respond(reply, result);
    }
}
