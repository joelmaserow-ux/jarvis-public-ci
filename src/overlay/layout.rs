use super::*;
use crate::ui_copy::*;

// Keep AppKit's bottom-left point coordinates out of the pixel layout.
#[cfg(any(target_os = "macos", test))]
pub(super) mod appkit_geometry {
    pub fn top_inset(
        (y, height): (f64, f64),
        (visible_y, visible_height): (f64, f64),
        safe_top: f64,
        scale: f64,
    ) -> u32 {
        let menu = (y + height) - (visible_y + visible_height);
        (menu.max(safe_top).max(0.0) * scale.max(0.0)).ceil() as u32
    }

    pub fn flip_y(primary_height: f64, top: f64, height: f64) -> f64 {
        primary_height - top - height
    }

    pub fn local_pixel(x: f64, y: f64, height: f64, scale: f64) -> (i32, i32) {
        (
            (x * scale).floor() as i32,
            ((height - y) * scale).floor() as i32,
        )
    }
}

impl PillState {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Ready => STATUS_READY,
            Self::Listening => STATUS_LISTENING,
            Self::Running => STATUS_RUNNING,
            Self::Paused => STATUS_PAUSED,
            Self::Editing => STATUS_EDITING,
            Self::Reviewing(_) => STATUS_REVIEWING,
            Self::Terminated => STATUS_TERMINATED,
        }
    }

    /// States drawn in the compact voice pill. Paused, Reviewing and Terminated need their own
    /// controls (Resume, Confirm and Cancel) and keep the full layout.
    pub fn is_compact(&self) -> bool {
        matches!(
            self,
            Self::Ready | Self::Listening | Self::Running | Self::Editing
        )
    }

    pub fn countdown(&self, now: Instant) -> Option<String> {
        let Self::Reviewing(prompt) = self else {
            return None;
        };
        let remaining = prompt.deadline.saturating_duration_since(now);
        let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
        let format = if prompt.auto { FMT_AUTO_PROCEED } else { FMT_AUTO_CANCEL };
        Some(format.replace("{}", &seconds.to_string()))
    }
}

/// The surface bounds are global. Hit regions are local to the Pill, in pixels.
/// Painting and interaction use the same layout, including on narrow displays.
#[derive(Debug, Clone)]
pub struct PillLayout {
    pub bounds: Rect,
    pub orb: Rect,
    pub editor: Option<Rect>,
    pub stop: Option<Rect>,
    pub resume: Option<Rect>,
    pub confirm: Option<Rect>,
    pub cancel: Option<Rect>,
    pub(super) status: Rect,
}

/// Default distance from the top of the workspace to the Pill, in pixels.
pub const DEFAULT_TOP_OFFSET: u32 = 18;

impl PillLayout {
    pub fn new(scene: &Scene, workspace: Rect) -> Self {
        Self::with_top_offset(scene, workspace, DEFAULT_TOP_OFFSET)
    }

    /// Dock the Pill `top_offset` pixels below the top of its host display.
    /// `host` is the physical display hosting the Pill, not the combined
    /// virtual desktop: on asymmetric multi-monitor layouts the union has
    /// dead space where no display exists. The offset is clamped so the
    /// Pill stays fully inside `host`, which lets notched displays move it
    /// below the camera housing.
    pub fn with_top_offset(scene: &Scene, host: Rect, top_offset: u32) -> Self {
        let workspace = host;
        let paused = scene.pill == PillState::Paused;
        let review = matches!(scene.pill, PillState::Reviewing(_));
        let stopped = scene.pill == PillState::Terminated;
        let width = match &scene.pill {
            PillState::Reviewing(_) => 656,
            PillState::Paused => 672,
            PillState::Terminated => 148,
            _ => 512,
        }
        .min(workspace.width);
        // Keep the countdown and review summary on their own rows if the
        // controls would crowd them out. Paused has the longest status label.
        let stacked = !stopped && (width < 460 || ((review || paused) && width < 600));
        let height = match (review, stacked) {
            (true, true) => 120,
            (true, false) => 76,
            (false, true) => 98,
            (false, false) => 56,
        };
        // Scene bounds describe the last capture and can be 1x1 before a
        // command or after interruption. Dock the Pill to the workspace.
        let bounds = Rect {
            x: workspace
                .x
                .saturating_add_unsigned((workspace.width - width) / 2),
            y: workspace
                .y
                .saturating_add_unsigned(top_offset.min(workspace.height.saturating_sub(height))),
            width,
            height,
        };
        let mut edge = width as i32 - 10;
        let mut control = |w: i32| {
            edge -= w;
            let rect = Rect {
                x: edge,
                y: if stacked {
                    height as i32 - 46
                } else {
                    (height as i32 - 36) / 2
                },
                width: w as u32,
                height: 36,
            };
            edge -= 8;
            rect
        };
        let stop = (!stopped).then(|| control(76));
        let cancel = review.then(|| control(74));
        let confirm = review.then(|| control(88));
        let resume = paused.then(|| control(84));
        let orb = Rect {
            x: 8,
            y: if stacked {
                if review { 19 } else { 8 }
            } else {
                (height as i32 - 36) / 2
            },
            width: 32,
            height: 36,
        };
        let mut status = Rect {
            x: 44,
            y: 0,
            width: if stacked {
                width.saturating_sub(54)
            } else {
                (edge - 44).max(0) as u32
            },
            height: if stacked { 52 } else { height },
        };
        let editor = if review || stopped {
            None
        } else if stacked {
            Some(Rect {
                x: 10,
                y: height as i32 - 46,
                width: (edge - 10).max(0) as u32,
                height: 36,
            })
        } else {
            let label = if paused {
                194
            } else if scene.pill == PillState::Editing {
                148
            } else {
                84
            };
            status.width = label.min(status.width.saturating_sub(104));
            let x = status.x + status.width as i32 + 8;
            Some(Rect {
                x,
                y: 10,
                width: (edge - x).max(0) as u32,
                height: 36,
            })
        };
        Self {
            bounds,
            orb,
            editor,
            stop,
            resume,
            confirm,
            cancel,
            status,
        }
    }

    /// The compact voice pill (Python build look: a small dark capsule). Orb on the left, state label,
    /// a read-only field showing what was heard, and a Stop button only while a task runs.
    pub fn compact(scene: &Scene, host: Rect, top_offset: u32) -> Self {
        const WIDTH: u32 = 360;
        const HEIGHT: u32 = 40;
        let width = WIDTH.min(host.width);
        let running = scene.pill == PillState::Running;
        let bounds = Rect {
            x: host.x.saturating_add_unsigned((host.width - width) / 2),
            y: host
                .y
                .saturating_add_unsigned(top_offset.min(host.height.saturating_sub(HEIGHT))),
            width,
            height: HEIGHT,
        };
        let mut edge = width as i32 - 10;
        let stop = running.then(|| {
            edge -= 64;
            let rect = Rect {
                x: edge,
                y: 5,
                width: 64,
                height: 30,
            };
            edge -= 8;
            rect
        });
        let orb = Rect {
            x: 8,
            y: 2,
            width: 32,
            height: 36,
        };
        let status = Rect {
            x: 44,
            y: 0,
            width: 88u32.min(width.saturating_sub(54)),
            height: HEIGHT,
        };
        let field_x = status.x + status.width as i32 + 6;
        let editor = Some(Rect {
            x: field_x,
            y: 6,
            width: (edge - field_x).max(0) as u32,
            height: 28,
        });
        Self {
            bounds,
            orb,
            editor,
            stop,
            resume: None,
            confirm: None,
            cancel: None,
            status,
        }
    }

    pub fn hit_test(
        &self,
        state: &PillState,
        x: i32,
        y: i32,
        now: Instant,
    ) -> Option<OverlayEvent> {
        use OverlayEvent::*;
        if x < 0 || y < 0 || x as u32 >= self.bounds.width || y as u32 >= self.bounds.height {
            return None;
        }
        let hit = |r: Option<Rect>| r.is_some_and(|rect| rect.contains(x, y));
        if hit(self.stop) {
            return Some(StopClicked);
        }
        if let PillState::Reviewing(p) = state {
            if hit(self.cancel) || (hit(self.confirm) && p.deadline <= now) {
                return Some(CancelClicked(p.review_id));
            }
            if hit(self.confirm) {
                return Some(ConfirmClicked(p.review_id));
            }
            return None;
        }
        if hit(self.resume) || (self.orb.contains(x, y) && *state == PillState::Paused) {
            return Some(ResumeClicked);
        }
        if *state != PillState::Terminated && (hit(self.editor) || self.orb.contains(x, y)) {
            return Some(BeginEdit);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> Scene {
        Scene {
            revision: 0,
            bounds: Rect {
                x: 0,
                y: 0,
                width: 1512,
                height: 982,
            },
            shapes: vec![],
            pill: PillState::Ready,
        }
    }

    #[test]
    fn top_offset_moves_the_pill_below_a_notch() {
        let workspace = Rect {
            x: 0,
            y: 0,
            width: 1512,
            height: 982,
        };
        assert_eq!(PillLayout::new(&scene(), workspace).bounds.y, 18);
        // ~32pt notch at 2x plus a small gap.
        assert_eq!(
            PillLayout::with_top_offset(&scene(), workspace, 72)
                .bounds
                .y,
            72
        );
    }

    #[test]
    fn pill_docks_on_the_host_display_not_the_virtual_desktop() {
        // A 1920x1080 primary beside a taller portrait display: the union
        // is 3000x1920, but the Pill must stay on the primary even with a
        // large offset, never in the dead space below it.
        let host = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let layout = PillLayout::with_top_offset(&scene(), host, 10_000);
        assert_eq!(layout.bounds.y + layout.bounds.height as i32, 1080);
        assert!(layout.bounds.x >= host.x);
        assert!(layout.bounds.x + layout.bounds.width as i32 <= host.x + host.width as i32);
    }

    #[test]
    fn top_offset_is_clamped_inside_the_workspace() {
        let workspace = Rect {
            x: 10,
            y: 20,
            width: 800,
            height: 100,
        };
        let layout = PillLayout::with_top_offset(&scene(), workspace, 10_000);
        assert_eq!(layout.bounds.y + layout.bounds.height as i32, 120);
    }

    #[test]
    fn compact_pill_is_small_centred_and_has_stop_only_while_running() {
        let host = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let mut s = scene();
        let l = PillLayout::compact(&s, host, 18);
        assert_eq!((l.bounds.width, l.bounds.height), (360, 40));
        assert_eq!(l.bounds.x, (1920 - 360) / 2);
        assert!(l.stop.is_none());
        s.pill = PillState::Running;
        let l = PillLayout::compact(&s, host, 18);
        let stop = l.stop.unwrap();
        let field = l.editor.unwrap();
        assert!(field.x + field.width as i32 <= stop.x, "field must not run under Stop");
        assert!(stop.x + stop.width as i32 <= 360);
        assert_eq!(
            l.hit_test(&s.pill, stop.x + 2, stop.y + 2, Instant::now()),
            Some(OverlayEvent::StopClicked)
        );
    }

    #[test]
    fn compact_pill_tap_targets_are_the_orb_and_the_field() {
        let host = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let s = scene();
        let l = PillLayout::compact(&s, host, 18);
        let field = l.editor.unwrap();
        for (x, y) in [(20, 20), (field.x + 5, field.y + 5)] {
            assert_eq!(
                l.hit_test(&s.pill, x, y, Instant::now()),
                Some(OverlayEvent::BeginEdit)
            );
        }
    }

    #[test]
    fn compact_pill_fits_a_narrow_display() {
        let host = Rect { x: 0, y: 0, width: 300, height: 600 };
        let l = PillLayout::compact(&scene(), host, 18);
        assert_eq!(l.bounds.width, 300);
        assert!(l.editor.unwrap().x + l.editor.unwrap().width as i32 <= 300);
    }

    #[test]
    fn only_four_states_are_compact() {
        assert!(PillState::Ready.is_compact() && PillState::Running.is_compact());
        assert!(!PillState::Paused.is_compact() && !PillState::Terminated.is_compact());
    }
}
