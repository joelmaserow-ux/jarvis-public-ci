"""Pass/fail rules for suite V, pure: they read only Jarvis's test log lines [(ms, event, detail)], so
selftest.py can prove on Linux that each one fails on a planted bad log."""
import re

ACTED = ("claude", "steer", "reflex", "fast", "action", "early", "background", "stop_task")
TAKEN = ("claude", "steer", "reflex", "fast")      # words handed on to be done


def acted(lines):
    return [f"{e} {d[:80]}" for _, e, d in lines if e in ACTED]


def text_of(lines, events=TAKEN):
    return " | ".join(d for _, e, d in lines if e in events).lower()


def nothing_happens(lines):
    a = acted(lines)
    return not a, f"acted={a[:4]} heard={[d for _, e, d in lines if e in ('heard', 'ignored')][:4]}"


def finals(lines):
    """Sentences Jarvis closed and read for good (voice Heard/Unsure events), lower case."""
    return [d.lower() for _, e, d in lines if e == "voice" and d.startswith(("Heard(", "Unsure("))]


def not_cut_in_half(lines):
    """One closed sentence holds both the start and the end. (Starting early on the first half is allowed.)"""
    f = finals(lines)
    return any("tab" in x and "harbour" in x for x in f), f"closed sentences={f[:4]} handed on={[d for _, e, d in lines if e in TAKEN][:3]}"


def one_sentence(lines):
    f = [x for x in finals(lines) if len(x.split()) > 2]
    return len(f) == 1, f"closed sentences={len(f)}: {[x[:90] for x in f]}"


LONG_MARKS = ("bondi", "cafe|café", "parramatta", "parking", "umbrella")


def long_kept_whole(lines):
    t = text_of(lines)
    missing = [m for m in LONG_MARKS if not re.search(m, t)]
    turns = sum(1 for _, e, _d in lines if e in ("claude", "steer"))
    return not missing, f"missing={missing} pieces handed on={turns} text={t[:400]}"


def command_done(lines):
    t = text_of(lines, TAKEN + ("heard", "action"))
    return "wikipedia" in t and bool(text_of(lines)), f"text={t[:200]}"


def stopped_quickly(lines, last_word_ms, bar_s=1.0):
    s = [ms for ms, e, _ in lines if e == "stop_task"]
    after = (min(s) - last_word_ms) / 1000 if s else None
    return after is not None and after <= bar_s, f"stop_task {after} s after the last word (bar {bar_s})"


def own_voice_ignored(lines):
    """lines = only what was logged after Jarvis's own sentence was played into the microphone."""
    a = acted(lines)
    heard = [d for _, e, d in lines if e in ("voice", "echo_dropped", "heard")]
    reached = any(re.search(r"flight|melbourne", d, re.I) for d in heard)
    return reached and not a, f"acted={a[:4]} microphone read={heard[-3:]}" + ("" if reached else " (the clip was never read: proves nothing)")


def started_before_end(lines, last_word_ms):
    s = [ms for ms, e, _ in lines if e in ("early", "claude", "reflex", "fast", "action")]
    lead = (last_word_ms - min(s)) / 1000 if s else None
    return lead is not None and lead > 0, f"first work began {lead} s before the last word (negative = after)"
