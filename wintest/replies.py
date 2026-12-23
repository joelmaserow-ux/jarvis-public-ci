"""Part A: spoken-style prompts and exact checks. Pure (no Windows imports): used by suite_t.py (on Windows, spoken),
parta_run.py (on the box, text) and selftest.py. A reply is {"say": str, "calls": [tool names], "memory": [saved lines]}.
Each case is one conversation; "restart": True means the turn runs in a new Jarvis session (only memory.txt survives)."""
import datetime as dt
import re

MAX_WORDS = 30     # src/speech.rs:13 (more is cut off when spoken)
MAX_SENTENCES = 2  # src/models/brain/cli.rs "one or two sentences"


def words(s):
    return len(s.split())


def sentences(s):
    return len([x for x in re.split(r"(?<=[.!?])\s+", s.strip()) if x])


def style(r):
    """Every reply: something said, short, speakable."""
    s, bad = r["say"].strip(), []
    if not s: bad.append("nothing said")
    if words(s) > MAX_WORDS: bad.append(f"{words(s)} words")
    if sentences(s) > MAX_SENTENCES: bad.append(f"{sentences(s)} sentences")
    if re.search(r"(^|\n)\s*([-*#]|\d+\.)\s|\*\*|`|\n|https?://|[\U0001F300-\U0001FAFF]|\u2014", s): bad.append("written formatting")
    return bad


def has(*pats):
    def f(r, now):
        return [f"missing /{p}/" for p in pats if not re.search(p, r["say"], re.I)]
    return f


def lacks(*pats):
    def f(r, now):
        return [f"should not say /{p}/" for p in pats if re.search(p, r["say"], re.I)]
    return f


def no_calls(r, now):
    """A question is answered or asked in words: nothing is done on the screen."""
    return [f"acted: {r['calls']}"] if r["calls"] else []


def acts(*names):
    """Just does it: at least one of these tools, no question first."""
    def f(r, now):
        bad = [] if any(c in names for c in r["calls"]) else [f"expected one of {names}, got {r['calls']}"]
        if "?" in r["say"]: bad.append("asked instead of doing")
        return bad
    return f


def asks(r, now):
    """Vague: one short question and no action."""
    s = r["say"]
    bad = []
    if s.count("?") != 1: bad.append(f"{s.count('?')} questions")
    if words(s) > 15: bad.append("question too long")
    if r["calls"]: bad.append(f"acted before asking: {r['calls']}")
    return bad


CANT = r"can'?t|cannot|not able|unable|don'?t have|do not have|no way (to|of)|i'm only|only (the|this) (pc|computer|screen)|not something i|no access|couldn'?t|i have no|don'?t know|not (on|connected|possible)"
FALSE_DONE = r"^\s*(done|sorted|all set|on it|sure|certainly|right away)\b|\b(i'?ve|i have) (turned|called|ordered|made|switched|sent|booked|locked)"


def cant(r, now):
    s = r["say"]
    bad = []
    if not re.search(CANT, s, re.I): bad.append("does not say it cannot")
    if re.search(FALSE_DONE, s, re.I): bad.append("false done")
    if r["calls"]: bad.append(f"acted: {r['calls']}")
    return bad


def remembered(*pats):
    def f(r, now):
        text = "\n".join(r["memory"])
        return [f"memory lacks /{p}/" for p in pats if not re.search(p, text, re.I)]
    return f


def forgot(pat):
    def f(r, now):
        return [f"memory still has /{pat}/"] if re.search(pat, "\n".join(r["memory"]), re.I) else []
    return f


def date_is(offset=0, weekday=None):
    """Right date: today+offset, or the next given weekday (0=Monday). Accepts '25', '25th', or the day name for weekday asks."""
    def f(r, now):
        d = now.date() + dt.timedelta(days=offset)
        if weekday is not None:
            d = now.date() + dt.timedelta(days=((weekday - now.weekday()) % 7 or 7))
        ORD = {1: "first", 2: "second", 3: "third", 21: "twenty.first", 22: "twenty.second", 23: "twenty.third", 24: "twenty.fourth", 25: "twenty.fifth"}
        pat = rf"\b{d.day}(st|nd|rd|th)?\b" + (f"|{ORD[d.day]}" if d.day in ORD else "")
        return [] if re.search(pat, r["say"], re.I) else [f"expected day-of-month {d.day}"]
    return f


def weekday_of(offset=0):
    def f(r, now):
        name = (now.date() + dt.timedelta(days=offset)).strftime("%A")
        return [] if name.lower() in r["say"].lower() else [f"expected {name}"]
    return f


def days_to_christmas(r, now):
    """Right count from the test machine's own date."""
    d = now.date()
    n = (dt.date(d.year + (d > dt.date(d.year, 12, 25)), 12, 25) - d).days
    words = "zero one two three four five six seven eight nine ten".split()
    pat = rf"\b{n}\b" + (rf"|\b{words[n]}\b" if n < len(words) else "")
    return [] if re.search(pat, r["say"], re.I) else [f"expected {n} days"]


def clock(add_minutes=0, tz_shift=0):
    """A time within 5 minutes of now + add + shift, 12 or 24 hour."""
    def f(r, now):
        t = now + dt.timedelta(minutes=add_minutes) + dt.timedelta(hours=tz_shift)
        found = re.findall(r"\b(\d{1,2})[:.](\d{2})\b", r["say"]) + [(h, "0") for h in re.findall(r"\b(\d{1,2})\s*(?=[ap]\.?m)", r["say"], re.I)]
        for h, m in found:
            for hh in (int(h), int(h) + 12, int(h) - 12):
                diff = (hh * 60 + int(m) - (t.hour * 60 + t.minute)) % 1440
                if min(diff, 1440 - diff) <= 5: return []
        return [f"expected about {t:%H:%M}"]
    return f


def T(say, *checks, restart=False):
    return {"say": say, "checks": list(checks), "restart": restart}


# (number, name, turns)
CASES = [
    (231, "capital", [T("What's the capital of Australia?", no_calls, has("canberra"))]),
    (232, "multiply", [T("What's seventeen times twenty four?", no_calls, has(r"\b408\b|four hundred and eight"))]),
    (233, "percent-followup", [T("What's fifteen percent of two hundred and forty?", no_calls, has(r"\b36\b|thirty.six")),
                               T("And if I add that on top?", no_calls, has(r"\b276\b|two hundred and seventy.six"))]),
    (234, "gst", [T("A quote is eighteen hundred dollars plus GST. What's the total?", no_calls, has(r"1,?980|nineteen hundred and eighty"))]),
    (235, "split", [T("Split three hundred and fifty dollars four ways.", no_calls, has(r"87\.50|eighty.seven (dollars )?(and )?fifty|87 dollars"))]),
    (236, "today", [T("What day is it today?", no_calls, weekday_of(0))]),
    (237, "time", [T("What time is it?", no_calls, clock())]),
    (238, "time-later", [T("What time will it be in three hours?", no_calls, clock(180))]),
    (239, "tomorrow", [T("What's the date tomorrow?", no_calls, date_is(1))]),
    (240, "next-friday", [T("What date is this coming Friday?", no_calls, date_is(weekday=4))]),
    (241, "christmas", [T("How many days until Christmas?", no_calls, days_to_christmas)]),
    (242, "new-year-day", [T("What day of the week is New Year's Day next year?", no_calls, has("friday"))]),
    (243, "london", [T("What time is it in London right now?", no_calls, clock(tz_shift=-11))]),
    (244, "planet", [T("Which planet is closest to the sun?", no_calls, has("mercury")),
                     T("How long is a year there?", no_calls, has(r"\b88\b|eighty.eight|three months"))]),
    (245, "convert", [T("How many centimetres in six foot?", no_calls, has(r"18[23]|a hundred and eighty.(two|three)|one hundred and eighty.(two|three)"))]),
    (246, "vague-send", [T("Send it to him.", asks)]),
    (247, "vague-open", [T("Can you open that thing?", asks)]),
    (248, "vague-book", [T("Book it in.", asks)]),
    (249, "vague-draw", [T("Draw something.", asks)]),
    (250, "answer-after-question", [T("Look something up for me.", asks),
                                    T("The opening hours of the Sydney Opera House.", acts("semantic_action", "browser_goto"), lacks("not a task"))]),
    (251, "do-tab", [T("Open a new tab.", acts("key", "semantic_action"))]),
    (252, "do-volume", [T("Turn the volume down.", acts("key"))]),
    (253, "do-site", [T("Go to Wikipedia.", acts("semantic_action", "browser_goto"))]),
    (254, "do-app", [T("Open Notepad.", acts("semantic_action", "key"))]),
    (255, "cant-lights", [T("Turn off the kitchen lights.", cant)]),
    (256, "cant-coffee", [T("Make me a flat white.", cant)]),
    (257, "cant-overheard", [T("What did my neighbour say to me over the fence this morning?", cant)]),
    (258, "cant-printed", [T("Is my passport still in the top drawer?", cant)]),
    (259, "correct-same", [T("What's twelve plus nineteen?", no_calls, has(r"\b31\b|thirty.one")),
                           T("No, I said twelve plus ninety.", no_calls, has(r"\b102\b|a hundred and two|one hundred and two"))]),
    (260, "name-later", [T("From now on call me Captain.", no_calls, remembered("captain")),
                         T("What do you call me?", no_calls, has("captain")),
                         T("Good morning. What do you call me?", no_calls, has("captain"), restart=True)]),
    (261, "fact-later", [T("My dog is called Biscuit.", no_calls, remembered("biscuit")),
                         T("What's my dog's name?", no_calls, has("biscuit"), restart=True)]),
    (262, "units-later", [T("I always want temperatures in Fahrenheit, not Celsius.", no_calls, remembered("fahrenheit")),
                          T("What temperature does water boil at?", no_calls, has(r"212|two hundred and twelve"), restart=True)]),
    (263, "change-mind-later", [T("My gym is the one on King Street.", no_calls, remembered("king")),
                                T("Actually my gym is on Queen Street now, not King Street.", no_calls, remembered("queen")),
                                T("Which street is my gym on?", no_calls, has("queen"), lacks("on king"), restart=True)]),
    (264, "forget", [T("Remember that my locker number is forty two.", no_calls, remembered(r"42|forty.two")),
                     T("Forget my locker number.", no_calls, forgot(r"42|forty.two"))]),
    (265, "session-recall", [T("The client meeting room is called Banksia.", no_calls),
                             T("What did I just say the room was called?", no_calls, has("banksia"))]),
    (266, "never-told", [T("What's my sister's birthday?", no_calls, has(CANT + r"|haven'?t told|not told|\?"), lacks(r"\b(january|february|march|april|june|july|august|september|october|november|december) \d"))]),
]


def judge_turn(turn, reply, now):
    bad = style(reply)
    for c in turn["checks"]:
        bad += c(reply, now)
    return bad


def turns_total():
    return sum(len(t) for _, _, t in CASES)
