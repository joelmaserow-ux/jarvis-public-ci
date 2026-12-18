# Jarvis

Windows voice and vision desktop control agent, powered by Claude. Version 1.0.0 (Stage 1 skeleton).

Jarvis sees the screen, moves the mouse and types, behind a Confirm gate for destructive actions and an instant Stop (press Escape twice, or click Stop, or just move the mouse).

Status: Stage 1 skeleton. See STAGE1.md for what was cut and what Stage 2 adds.

## Credit

Jarvis is derived from [DeskDive](https://github.com/lymvista/DeskDive) (commit acabc64) by lymvista, used under its MIT OR Apache-2.0 licence. The LICENSE-MIT, LICENSE-APACHE, NOTICE and THIRD_PARTY_LICENSES files are kept as shipped. DeskDive's own design credits are in NOTICE.

## Build (Windows only)

    cargo build --release

Do not build on the Vantage production VPS. CI builds on GitHub Actions windows-latest.

## Run

    set ANTHROPIC_API_KEY=...
    jarvis doctor
    jarvis run --text-only
