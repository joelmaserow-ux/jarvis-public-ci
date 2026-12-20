//! Jarvis 1.5.7 item 8: one Claude reply holds several steps (click, type, key, scroll), and they run back to back.
//! While more steps of the same reply are queued or still being written, a finished step does not take its own
//! screenshot and check; the one look comes after the LAST step. A step that fails stops the rest of the batch.
//! Real program only (`stream::enable_batch`): library tests keep exact capture counts.

use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

use tokio::{sync::Notify, time::Instant};

use super::{Action, ResultMsg, Update};
use crate::models::Verdict;

/// Longest a finished step waits to learn whether its reply holds another step.
pub(super) const MORE_WAIT: Duration = Duration::from_millis(1200);

/// What the dialogue knows about the reply in flight, shared with the job that runs its steps.
#[derive(Default)]
pub(super) struct Batch {
    /// Steps of this reply that have arrived and wait their turn.
    queued: AtomicUsize,
    /// A step arrived and the reply's list of calls has not closed yet: another may follow.
    open: AtomicBool,
    notify: Notify,
}

impl Batch {
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    pub fn set_queued(&self, count: usize) {
        self.queued.store(count, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn step_arrived(&self) {
        self.open.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn reply_closed(&self) {
        self.open.store(false, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn reset(&self) {
        self.queued.store(0, Ordering::SeqCst);
        self.reply_closed();
    }

    /// Is another step of this reply coming? True as soon as one is queued; false once the reply is closed (or after
    /// `limit` with nothing new, so a lost signal costs a short wait, never a stuck task).
    pub async fn more_coming(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.queued() > 0 {
                return true;
            }
            if !self.is_open() {
                return false;
            }
            if tokio::time::timeout_at(end, notified).await.is_err() {
                return false;
            }
        }
    }
}

/// A step that runs through the work future and ends with a look (or the skip of one).
pub(super) fn is_step(update: &Update) -> bool {
    matches!(
        update,
        Update::Ready(
            Action::Key { .. } | Action::Text(_) | Action::Click { .. } | Action::Drag { .. } | Action::Scroll { .. } | Action::Move { .. } | Action::Wait(_)
        ) | Update::SemanticAction { .. }
    )
}

/// Steps after which the screen in front may be a different window: the next step needs a real look first.
pub(super) fn changes_window(update: &Update) -> bool {
    match update {
        Update::SemanticAction { intent, .. } => {
            matches!(intent.to_ascii_lowercase().as_str(), "open_url" | "launch_app" | "focus_window" | "open_help")
        }
        Update::Ready(Action::Key { chord }) => chord_changes_window(chord),
        _ => false,
    }
}

pub(super) fn chord_changes_window(chord: &[String]) -> bool {
    let has = |names: &[&str]| chord.iter().any(|k| names.iter().any(|n| k.eq_ignore_ascii_case(n)));
    has(&["Win", "Windows", "Meta", "Super", "Cmd", "Command"])
        || (has(&["Alt"]) && has(&["Tab", "F4", "Esc", "Escape"]))
        || (has(&["Ctrl"]) && has(&["Alt"]))
}

/// A result that ends the batch: the step failed, was refused, or could not be confirmed.
pub(super) fn stops_batch(result: &Result<ResultMsg, super::ControlError>) -> bool {
    match result {
        Err(_) => true,
        Ok(ResultMsg::Executed { .. }) => false,
        Ok(ResultMsg::Verified(evidence)) => !matches!(evidence.verdict, Verdict::Confirmed { .. }),
        Ok(ResultMsg::Failed(_) | ResultMsg::Nack { .. }) => true,
    }
}

/// Said to Claude for each step that was not run because an earlier one in the same reply failed.
pub(super) const SKIPPED: &str = "Not done: an earlier step in this same reply did not work, so the rest were not run. Look at the new screenshot and plan again from what is really on the screen.";

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::control::{Evidence, Receipt, Timings};

    fn chord(keys: &[&str]) -> Update {
        Update::Ready(Action::Key { chord: keys.iter().map(|k| (*k).to_owned()).collect() })
    }

    #[test]
    fn steps_that_may_change_the_window_end_the_skipping() {
        assert!(changes_window(&chord(&["Win"])));
        assert!(changes_window(&chord(&["Alt", "Tab"])));
        assert!(changes_window(&chord(&["alt", "f4"])));
        assert!(changes_window(&Update::SemanticAction { intent: "open_url".into(), target: "x.com".into(), expected_effect: String::new() }));
        assert!(!changes_window(&chord(&["Ctrl", "L"])));
        assert!(!changes_window(&chord(&["Enter"])));
        assert!(!changes_window(&Update::Ready(Action::Text("hello".into()))));
        assert!(is_step(&chord(&["Ctrl", "L"])) && is_step(&Update::Ready(Action::Text("a".into()))));
        assert!(!is_step(&Update::Ready(Action::Stop)) && !is_step(&Update::Ready(Action::Inspect { target: None })));
    }

    #[test]
    fn a_failed_refused_or_unconfirmed_step_stops_the_batch_and_a_clean_one_does_not() {
        let now = Instant::now();
        let receipt = Receipt { observation_id: 1, started_at: now, completed_at: now };
        let timings = Timings { queued: Duration::ZERO, grounding: None, execution: Duration::ZERO };
        assert!(!stops_batch(&Ok(ResultMsg::Executed { receipt, timings })));
        let verified = |verdict| Ok(ResultMsg::Verified(Evidence { observation_id: 1, verdict, elapsed: Duration::ZERO }));
        assert!(!stops_batch(&verified(Verdict::Confirmed { reason: "ok".into() })));
        assert!(stops_batch(&verified(Verdict::Contradicted { reason: "no".into() })));
        assert!(stops_batch(&verified(Verdict::Uncertain { reason: "?".into() })));
        assert!(stops_batch(&Ok(ResultMsg::Failed("window gone".into()))));
        assert!(stops_batch(&Ok(ResultMsg::Nack { reason: "stale".into(), current_generation: 1, current_revision: 1 })));
        assert!(stops_batch(&Err(super::super::ControlError::InvalidRequest("x".into()))));
    }

    #[tokio::test]
    async fn a_finished_step_learns_whether_more_is_coming() {
        let batch = Arc::new(Batch::default());
        // Nothing open: no more is coming, no waiting.
        assert!(!batch.more_coming(Duration::from_secs(5)).await);
        // A step queued behind: more is coming at once.
        batch.step_arrived();
        batch.set_queued(1);
        assert!(batch.more_coming(Duration::from_secs(5)).await);
        batch.set_queued(0);
        // Reply still open, nothing queued: the answer arrives with the next step...
        let waiter = { let b = batch.clone(); tokio::spawn(async move { b.more_coming(Duration::from_secs(5)).await }) };
        tokio::time::sleep(Duration::from_millis(30)).await;
        batch.set_queued(1);
        assert!(waiter.await.unwrap());
        // ...or with the end of the reply's calls.
        batch.set_queued(0);
        let waiter = { let b = batch.clone(); tokio::spawn(async move { b.more_coming(Duration::from_secs(5)).await }) };
        tokio::time::sleep(Duration::from_millis(30)).await;
        batch.reply_closed();
        assert!(!waiter.await.unwrap());
        // A lost signal costs only the limit.
        batch.step_arrived();
        let started = std::time::Instant::now();
        assert!(!batch.more_coming(Duration::from_millis(60)).await);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
