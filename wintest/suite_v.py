"""Suite V (23 Dec 2026): how Jarvis copes with real speech and noise. Spoken clips (au-clips/v_*.wav: Australian
neural voices plus generated noise) on the fake microphone; the brain is the stub, so only hearing is under test.
One scenario per job: V_SCEN=101..111. Run: python wintest\\jdrive.py v <Jarvis folder> out"""
import json, os, time, wave, struct
import vchecks as C

J = None
CLIPS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "au-clips")
V = ["en-AU-NatashaNeural", "en-AU-WilliamMultilingualNeural"]
PRE_MS = 500          # audio/testfile.rs plays 0.5 s of quiet between logging audio_clip and the clip itself
OK = [{"calls": [], "say": "ok"}]


def wav(name, i):
    return os.path.abspath(os.path.join(CLIPS, f"v_{name}__{V[i]}.wav"))


def last_word_ms(path):
    with wave.open(path) as w:
        rate, raw = w.getframerate(), w.readframes(w.getnframes())
    s = struct.unpack(f"<{len(raw)//2}h", raw)
    v = [i for i in range(0, len(s), 160) if max(abs(x) for x in s[i:i+160]) > 800]
    return 1000 * ((v[-1] + 160) if v else len(s)) / rate, 1000 * len(s) / rate


class Run:
    def __init__(self, stub=None, tag="v"):
        self.app = J.App(tag, stub=stub or OK, in_shots=True)
        self.app.wait_ready()

    def listen(self, past_grace=True):
        st = [d for _, e, d in self.app.lines() if e == "listen"]
        if not st or st[-1] != "on":
            k = self.app.mark(); J.ctrl_space(); self.app.wait("listen", "on", 10, after=k)
            if past_grace:
                time.sleep(4)      # controller GRACE: everything said in the first 3 s counts as meant for him

    def say(self, path, settle=8, past_grace=True):
        """Play one clip, wait until it has finished and been read. Returns (mark, when its last word ended, ms)."""
        self.listen(past_grace)
        k = self.app.mark(); self.app.say(path)
        r = self.app.wait("audio_clip", None, 40, after=k)
        if not r:
            raise RuntimeError("the microphone never played " + os.path.basename(path))
        lw, dur = last_word_ms(path)
        time.sleep((PRE_MS + dur) / 1000 + settle)
        return k, r[1] + PRE_MS + lw

    def since(self, k):
        return self.app.lines()[k:]

    def done(self):
        self.app.stop()
        try:
            import shutil; shutil.copy(self.app.log_path, os.path.join(J.OUT, self.app.name + "-events.log"))
        except OSError:
            pass


def quiet_case(r, num, what, clips):
    for name, i in clips:
        k, _ = r.say(wav(name, i))
        ok, d = C.nothing_happens(r.since(k))
        J.record(f"V{num} {what} ({name}, voice {i}) does nothing", ok, d)


def v101(): r = Run(); quiet_case(r, 101, "a cough or typing on its own", [("cough", 0), ("keys", 0), ("cough", 1), ("keys", 1)]); return r
def v102(): r = Run(); quiet_case(r, 102, "TV or talk not meant for Jarvis", [("tv", 0), ("chat", 0), ("tv", 1), ("chat", 1)]); return r
def v103(): r = Run(); quiet_case(r, 103, "a loud fan on its own", [("fanonly", 0), ("fanonly", 1)]); return r


def each_voice(num, what, clip, check, stub=None):
    r = None
    for i in (0, 1):
        if r: r.done()
        r = Run(stub, f"v{num}-{i}")
        k, lw = r.say(wav(clip, i), settle=10)
        ok, d = check(r.since(k))
        J.record(f"V{num} {what} (voice {i})", ok, d, [J.shot(f"v{num}-{i}")])
    return r


def v104(): return each_voice(104, "a sentence with a 1.5 s thinking pause is not cut in half", "pause", C.not_cut_in_half)
def v105():
    r = None
    for i in (0, 1):
        if r: r.done()
        r = Run([{"calls": [], "say": "ok"}, {"calls": [], "say": "ok", "delay": 30}], f"v105-{i}")
        k, _ = r.say(wav("long", i), settle=12)
        ok, d = C.long_kept_whole(r.since(k))
        J.record(f"V105 every part of a 25 s instruction reaches the brain (voice {i})", ok, d, [J.shot(f"v105-{i}")])
        ok, d = C.one_sentence(r.since(k))
        J.record(f"V105 a 25 s instruction is taken as one sentence, not chopped (voice {i})", ok, d)
    return r
def v106(): return each_voice(106, "a quiet voice (24 dB down) is heard and acted on", "quiet", C.command_done)
def v107(): return each_voice(107, "a fast voice (+45%) is heard and acted on", "fast", C.command_done)


def v108():
    r = None
    for level, snr in (("fanlo", "15 dB"), ("fanhi", "5 dB")):
        r = each_voice(108, f"speech over fan noise, voice {snr} above it", level, C.command_done)
        r.done()
    return None


def v109():
    r = None
    for i in (0, 1):
        if r: r.done()
        r = Run([{"calls": [], "say": "ok"}, {"calls": [], "say": "Here is what I found about the trails.", "delay": 40}], f"v109-{i}")
        r.say(wav("start", i), settle=3)
        k, lw = r.say(wav("stop", i), settle=4)
        ok, d = C.stopped_quickly(r.since(k), lw)
        J.record(f"V109 'stop' while Jarvis is working on the answer stops it within 1 s (voice {i})", ok, d)
    return r


def v110():
    r = None
    said = "The three flights to Melbourne next Friday morning all leave before ten."
    for i in (0, 1):
        if r: r.done()
        r = Run([{"calls": [], "say": "ok"}, {"calls": [], "say": said}], f"v110-{i}")
        k, _ = r.say(wav("askmail", i), settle=0)
        spoke = r.app.wait("speak", "Melbourne", 30, after=k)
        if not spoke:
            J.record(f"V110 Jarvis never takes its own voice as an order (voice {i})", False, "setup: Jarvis never spoke the sentence"); continue
        k2, _ = r.say(wav("echo", i), settle=8, past_grace=False)
        ok, d = C.own_voice_ignored(r.since(k2))
        J.record(f"V110 Jarvis never takes its own voice as an order (voice {i})", ok, d)
    return r


def v111():
    r = None
    for i in (0, 1):
        if r: r.done()
        r = Run([{"calls": [], "say": "ok"}], f"v111-{i}")
        k, lw = r.say(wav("early", i), settle=8)
        ok, d = C.started_before_end(r.since(k), lw)
        J.record(f"V111 work begins before the whole task has been spoken (voice {i})", ok, d)
    return r


SC = {101: v101, 102: v102, 103: v103, 104: v104, 105: v105, 106: v106, 107: v107, 108: v108, 109: v109, 110: v110, 111: v111}


def run(Jmod):
    global J
    J = Jmod
    n = int(os.environ.get("V_SCEN", "101"))
    r = None
    try:
        r = SC[n]()
    finally:
        if r: r.done()
