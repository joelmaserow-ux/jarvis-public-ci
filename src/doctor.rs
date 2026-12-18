//! Local readiness checks. Never send credentials, prompts or screen pixels to a probe.
use std::io::{self, Write};

use futures::StreamExt;
use jarvis::{
    desktop::CaptureRequest,
    models::routing::{self, RoutingConfig},
    overlay::{self, PillState, Scene},
};
use serde::Serialize;

#[derive(Serialize)]
struct Check {
    name: String,
    ok: bool,
    detail: String,
    fix: Option<String>,
}

#[derive(Default)]
struct Report(Vec<Check>);

impl Report {
    fn check(
        &mut self,
        name: impl Into<String>,
        ok: bool,
        detail: impl Into<String>,
        fix: impl Into<String>,
    ) {
        self.0.push(Check {
            name: name.into(),
            ok,
            detail: detail.into(),
            fix: (!ok).then(|| fix.into()),
        });
    }

    fn print(&self, json: bool) -> io::Result<()> {
        let mut out = io::stdout().lock();
        if json {
            let mut next = Vec::new();
            for fix in self.0.iter().filter_map(|c| c.fix.as_deref()) {
                if !next.contains(&fix) {
                    next.push(fix);
                }
            }
            let status = if next.is_empty() { "ok" } else { "issues" };
            if next.is_empty() {
                next.push("jarvis run --text-only");
            }
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({
                    "status":status, "checks":self.0, "next_steps":next
                }),
            )?;
            return writeln!(out);
        }
        writeln!(out, "Jarvis diagnostics")?;
        for check in &self.0 {
            let status = if check.ok { "ok" } else { "missing" };
            writeln!(out, "[{status}] {} {}", check.name, check.detail)?;
            if let Some(fix) = &check.fix {
                writeln!(out, "  Fix: {fix}")?;
            }
        }
        Ok(())
    }
}

const DISPLAY_FIX: &str = "Run Jarvis from a normal signed-in Windows desktop session";

async fn display(report: &mut Report, hud_top_offset: u32) -> Result<(), super::Error> {
    let desktop = jarvis::desktop::platform_desktop()?;
    let caps = desktop.capabilities();
    let monitoring = caps.physical_input_monitoring
        && !matches!(
            futures::FutureExt::now_or_never(desktop.events().next()),
            Some(None | Some(Err(_)))
        );
    report.check(
        "Physical input monitoring",
        monitoring,
        if monitoring { "active" } else { "unavailable" },
        DISPLAY_FIX,
    );
    report.check(
        "Input injection",
        caps.input_injection,
        if caps.input_injection {
            "available"
        } else {
            "unavailable"
        },
        DISPLAY_FIX,
    );
    let obs = desktop.observe(CaptureRequest::default()).await?;
    for m in &obs.monitors {
        let b = m.bounds;
        report.check(
            format!("Monitor {}", m.id),
            true,
            format!(
                "{}x{} at ({}, {}) {:.1} DPI ({:.2}x){}",
                b.width,
                b.height,
                b.x,
                b.y,
                m.scale_factor * 96.,
                m.scale_factor,
                if m.primary { " primary" } else { "" }
            ),
            "",
        );
    }
    let overlay = overlay::platform_overlay_with_top_offset(hud_top_offset)?;
    overlay
        .present(Scene {
            revision: 0,
            bounds: obs.bounds,
            shapes: vec![],
            pill: PillState::Ready,
        })
        .await?;
    overlay.hide_for_capture().await?;
    let capture = desktop.observe(CaptureRequest::default()).await;
    overlay.restore_after_capture().await?;
    let clean = capture?;
    report.check(
        "Capture exclusion",
        caps.capture_exclusion && clean.bounds == obs.bounds,
        "Canvas and Pill capture cycle",
        DISPLAY_FIX,
    );
    Ok(())
}

fn models(report: &mut Report, config: &RoutingConfig) {
    let claude = jarvis::models::brain::find_claude();
    report.check(
        "Claude Code",
        claude.is_some(),
        claude.as_ref().map_or_else(|| "not found".to_string(), |p| p.display().to_string()),
        "Install Claude Code, run `claude` once and sign in with /login. Jarvis uses your subscription, never an API key.",
    );
    match routing::build_models(config) {
        Ok(_) => report.check("Model routing", true, "ready", ""),
        Err(error) => report.check("Model routing", false, error.to_string(), "Check the --config file"),
    }
}

pub async fn run(
    config: Result<RoutingConfig, super::Error>,
    json: bool,
    hud_top_offset: u32,
) -> Result<(), super::Error> {
    let mut report = Report::default();
    let config = match config {
        Ok(config) => config,
        Err(error) => {
            if json {
                report.check("Configuration", false, error.to_string(), "Check the --config file");
                report.print(true)?;
                return Err(error);
            }
            return Err(error);
        }
    };
    if let Err(e) = display(&mut report, hud_top_offset).await {
        report.check("Desktop", false, e.to_string(), DISPLAY_FIX);
    }
    match jarvis::audio::platform_audio() {
        Ok(_) => report.check("Audio", true, "cpal backend", ""),
        Err(e) => report.check("Audio", false, e.to_string(), "Check your Windows sound settings"),
    }
    models(&mut report, &config);
    report.print(json)?;
    Ok(())
}
