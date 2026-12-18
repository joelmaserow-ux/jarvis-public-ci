# Security Policy

## Reporting a vulnerability

If you discover a security issue in DeskDive (for example, credential leakage in logs/diagnostics, bypass of the destructive confirmation gate, unintended input injection during paused/terminated states, or overlay spoofing), please report it privately via GitHub Security Advisories on `https://github.com/lymvista/DeskDive/security/advisories/new` instead of opening a public issue.

## Security model and boundaries

DeskDive is a desktop automation tool that observes the screen and injects mouse/keyboard input under user supervision:
- **Credentials**: API keys are loaded strictly from process environment variables or `~/.config/deskdive/env` and are redacted from debug output, logs, and diagnostics. Never place literal secrets in TOML config files.
- **Physical takeover & emergency stop**: Physical mouse movement over the deadband or keystrokes outside DeskDive immediately transition a running session to `Paused` and release held synthetic inputs. Pressing `Escape` twice or clicking `Stop` locks the session (`Terminated`).
- **Destructive action gate**: Potentially destructive intents or labels freeze execution in `Reviewing`, release held inputs, and require an explicit desktop click on `Confirm` before the deadline. Timeouts always discard the proposal cleanly.
- **No remote confirmation**: MCP tools and remote model responses cannot confirm, bypass, or clear a `Reviewing` gate.
