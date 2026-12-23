//! Claude is the only brain: Claude Code on the user's subscription by default (`claude-cli`), or the
//! Anthropic Messages API when a routing file asks for it explicitly. It speaks the same
//! streaming event contract to control as every other model role.
mod anthropic;
mod chat;
mod cli;
mod crop;
mod memory;
pub use cli::find_claude;

/// 1.6.16 (Joel 20 Dec 2026: the shortcut should give Claude the time it needs to warm up): get a warm Claude Code
/// process ready now (no-op when one is already warm). Called the moment Ctrl+Shift+Space wakes Jarvis.
pub fn wake_claude() {
    cli::wake();
}
/// 1.6.44 idea 38 (Joel 21 Dec 2026): a correction the person made ("no, I meant Bondi") is saved to Jarvis's memory, the same
/// file and rules as every other lesson (1.6.34), so the next task follows it. Returns how many lines changed.
pub fn learn_line(line: &str) -> usize {
    let changed = memory::learn(&[line.to_string()], &[]);
    crate::testhook::log_always("memory_learned", format!("{changed} changed: {line}"));
    changed
}

/// The saved memory lines (for the speech vocabulary hint).
pub fn memory_lines() -> Vec<String> {
    memory::lines()
}
pub(super) mod media;
pub(super) mod tools;
pub(super) mod transport;

use std::sync::Arc;

use super::{Brain, BrainEvent, BrainInput, Ctx, Input, ModelError, Output, ProfileConfig};

struct Disabled;

impl Brain for Disabled {
    fn open(&self, _: Ctx, _: Input<BrainInput>) -> Output<BrainEvent> {
        Box::pin(futures::stream::once(async {
            Err(ModelError::Unavailable(
                "Claude Code is not installed or not signed in. Instant commands still work.".into(),
            ))
        }))
    }
}

pub fn build(profile: &ProfileConfig, api_key: Option<&str>) -> Result<Arc<dyn Brain>, ModelError> {
    if profile.adapter == "disabled" {
        return Ok(Arc::new(Disabled));
    }
    if profile.adapter == "claude-cli" {
        return Ok(Arc::new(chat::Chat::cli(profile)?));
    }
    Ok(Arc::new(chat::Chat::new(profile, api_key)?))
}

/// 1.6.0 tests elsewhere draw through the real draw-tool parser.
#[cfg(test)]
pub fn svg_draw_for_tests(svg: &str) -> Vec<crate::overlay::OverlayShape> {
    tools::svg_draw(&serde_json::json!({"svg": svg})).expect("draw parses")
}
