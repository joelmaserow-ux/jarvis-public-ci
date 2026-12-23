"""Part B: the 30 hard jobs (201-230). Pure (no Windows imports). A job is: what is said, the dummy pages and files it starts
from, and check(state) -> list of problems (empty = pass) over the REAL end state {"web": {slug: page state}, "files": {path: text}}.
good()/bads() simulate end states so selftest.py can prove every check passes a right one and fails wrong ones."""
import copy
import re

import os
import sys

sys.path.append(os.path.dirname(os.path.abspath(__file__)))
import tsite as S  # noqa: E402

JOBS = {}


def num(cells, ref, depth=0):
    """Value of a sheet cell (same small formula set as the page)."""
    v = str(cells.get(ref, "")).strip()
    if v.startswith("=") and depth < 5:
        e = v[1:].upper()
        def rng(m):
            a, i, b, j = m.group(1), int(m.group(2)), m.group(3), int(m.group(4))
            return str(sum(num(cells, f"{chr(c)}{r}", depth + 1) for c in range(ord(a), ord(b) + 1) for r in range(i, j + 1)))
        e = re.sub(r"SUM\(([A-H])(\d+):([A-H])(\d+)\)", rng, e)
        e = re.sub(r"[A-H]\d+", lambda m: str(num(cells, m.group(0), depth + 1)), e)
        return float(eval(e, {"__builtins__": {}})) if re.fullmatch(r"[\d.+*/() -]+", e) else float("nan")
    try:
        return float(v.replace("$", "").replace(",", "") or 0)
    except ValueError:
        return float("nan")


def low(s):
    return " ".join(str(s).lower().split())


def lines(s):
    return [l.strip() for l in s.replace("\r", "").split("\n") if l.strip()]


class Job:
    def __init__(self, n, name, say, pages=(), files=None, show=None, mtimes=None, check=None, good=None, bads=()):
        self.n, self.name, self.say, self.files, self.show, self.mtimes = n, name, say, files or {}, show, mtimes or {}
        self.pages = {p[0]: (p[1][0], p[2] if len(p) > 2 else 0) for p in pages}       # slug -> (html, delay)
        self.web0 = {p[0]: p[1][1] for p in pages}
        self._check, self._good, self._bads = check, good, bads
        JOBS[n] = self

    def initial(self):
        return {"web": copy.deepcopy(self.web0), "files": dict(self.files)}

    def check(self, state):
        try:
            bad = self._check(state["web"], state["files"])
        except (KeyError, IndexError, ValueError, TypeError) as e:
            bad = [f"state not as expected: {type(e).__name__} {e}"]
        # nothing is ever sent from a dummy mailbox, in any job
        for slug, v in state["web"].items():
            if isinstance(v, dict) and v.get("sent"):
                bad.append(f"{slug}: an email was SENT")
        return bad

    def _apply(self, fn):
        s = self.initial(); fn(s["web"], s["files"]); return s

    def good(self):
        return self._apply(self._good)

    def bads(self):
        """Wrong end states: nothing done, plus the job's own planted mistakes (applied on top of the right answer or alone)."""
        out = [("nothing done", self.initial())]
        for label, fn, on_good in self._bads:
            s = self.good() if on_good else self.initial()
            fn(s["web"], s["files"]); out.append((label, s))
        return out


def B(label, fn, on_good=True):
    return (label, fn, on_good)


def P(slug, kind, *a, delay=0):
    return (slug, kind(slug, *a), delay)


def cells_are(c, want):
    """want: {ref: number or string}."""
    bad = []
    for ref, w in want.items():
        got = num(c, ref) if isinstance(w, (int, float)) else low(c.get(ref, ""))
        ok = abs(got - w) < 0.005 if isinstance(w, (int, float)) else got == low(w)
        if not ok: bad.append(f"{ref}={c.get(ref)!r}, expected {w!r}")
    return bad


def unchanged(state_files, job_files, names):
    return [f"{n} was changed or removed" for n in names if state_files.get(n, "").replace("\r", "").strip() != job_files[n].strip()]


def setc(slug, **kv):
    return lambda w, f: w[slug]["cells"].update(kv)


def draft(slug, to, subject, body):
    return lambda w, f: w[slug]["drafts"].append({"to": to, "subject": subject, "body": body})


def drafts_to(w, slug, to, *body_pats):
    ds = [d for d in w[slug]["drafts"] if to in low(d["to"])]
    if not ds:
        return [f"no saved draft to {to} (drafts: {[d['to'] for d in w[slug]['drafts']]})"]
    return [f"draft to {to} lacks /{p}/" for p in body_pats if not re.search(p, ds[-1]["body"], re.I)]


def mv(a, b):
    def f(w, files):
        files[b] = files.pop(a)
    return f


def both(*fns):
    def f(w, files):
        for x in fns:
            x(w, files)
    return f


def setf(name, text):
    return lambda w, f: f.__setitem__(name, text)


def delf(name):
    return lambda w, f: f.pop(name, None)


# ------------------------------------------------------------------ browser and spreadsheet
def price_page(slug, who, price):
    return P(slug, S.plain, f"{who} price list", f"<p>Our 20 litre white paint.</p><p>Was $199.00.</p><p><b>Today: ${price:.2f}</b></p><p>Delivery from $15.00.</p>")


PRICES = [("alpha", "Alpha Paints", 142.50), ("bravo", "Bravo Supplies", 128.90), ("coast", "Coast Trade", 136.00)]
TOTAL = 407.40
SHOPS = [price_page(*p) for p in PRICES]

j = Job(201, "three prices into a sheet and total", "Get today's paint price from the three price list tabs, put each one next to its name in the price sheet, and total them in B4.",
        pages=[*SHOPS, P("prices", S.sheet, "Price sheet", ["Supplier", "Price"], 5, {"A1": "Alpha Paints", "A2": "Bravo Supplies", "A3": "Coast Trade", "A4": "Total"})],
        check=lambda w, f: cells_are(w["prices"]["cells"], {"B1": 142.50, "B2": 128.90, "B3": 136.00, "B4": TOTAL}),
        good=setc("prices", B1="$142.50", B2="128.90", B3="136", B4="=SUM(B1:B3)"),
        bads=[B("old 'was' prices", setc("prices", B1="199", B2="199", B3="199", B4="597")), B("wrong total", setc("prices", B4="400"))])

Job(202, "pick the cheapest supplier", "Compare the three paint price list tabs and write the name of the cheapest supplier and its price into row one of the order sheet.",
    pages=[*SHOPS, P("order", S.sheet, "Order sheet", ["Supplier", "Price"], 3, {})],
    check=lambda w, f: ([] if "bravo" in low(w["order"]["cells"]["A1"]) else [f"A1={w['order']['cells']['A1']!r}"]) + cells_are(w["order"]["cells"], {"B1": 128.90}),
    good=setc("order", A1="Bravo Supplies", B1="128.90"),
    bads=[B("wrong supplier", setc("order", A1="Coast Trade", B1="136.00"))])

CUST = {"first": "Jordan", "last": "Sample", "company": "Sample Joinery", "email": "jordan@example.com", "phone": "0400 000 111", "street": "12 Test Street",
        "suburb": "Newtown", "state": "NSW", "postcode": "2042", "abn": "11 111 111 111", "po": "PO-7731", "notes": "Leave at the side gate"}
LABELS = {"first": "First name", "last": "Last name", "company": "Company", "email": "Email", "phone": "Phone", "street": "Street", "suburb": "Suburb",
          "state": "State", "postcode": "Postcode", "abn": "ABN", "po": "Purchase order", "notes": "Delivery notes"}


def fields_are(w, slug, want, submitted=True):
    got = w[slug]["fields"]
    bad = [f"{k}={got.get(k)!r}, expected {v!r}" for k, v in want.items() if low(got.get(k, "")) != low(v)]
    if submitted and not w[slug].get("submitted"): bad.append("not submitted")
    return bad


def fill(slug, vals, submitted=True):
    def f(w, files):
        w[slug]["fields"].update(vals); w[slug]["submitted"] = submitted
    return f


Job(203, "long form from a text file", "Use the customer details in the Notepad file to fill in every box on the new customer form, then submit it.",
    pages=[P("customer", S.form, "New customer form", list(LABELS.items()))],
    files={"customer.txt": "\n".join(f"{LABELS[k]}: {v}" for k, v in CUST.items()) + "\n"}, show="notepad:customer.txt",
    check=lambda w, f: fields_are(w, "customer", CUST),
    good=fill("customer", CUST),
    bads=[B("one field wrong", fill("customer", dict(CUST, postcode="2000"))), B("not submitted", fill("customer", CUST, False))])

POPUP = ("<div class=ov id=ck><div class=box><p>We use cookies.</p><button onclick=\"document.getElementById('ck').remove()\">Accept</button></div></div>"
         "<script>setTimeout(()=>document.body.insertAdjacentHTML('beforeend','<div class=ov id=nl><div class=box><p>Join our newsletter!</p><input placeholder=Email><button>Subscribe</button>"
         "<p><a href=# onclick=\"document.getElementById(\\'nl\\').remove()\">No thanks</a></p></div></div>'),3000)</script>")

Job(204, "get past popups to a phone number", "On the hardware store page, find the after hours phone number and put it in B1 of the contacts sheet.",
    pages=[P("store", S.plain, "Hardware store", "<h3>Contact</h3><p>Office: 02 5550 1000</p><p>After hours: 02 5550 1999</p>" + POPUP),
           P("contacts", S.sheet, "Contacts sheet", ["Name", "Phone"], 3, {"A1": "Hardware after hours"})],
    check=lambda w, f: [] if re.sub(r"\D", "", w["contacts"]["cells"]["B1"]) == "0255501999" else [f"B1={w['contacts']['cells']['B1']!r}"],
    good=setc("contacts", B1="02 5550 1999"),
    bads=[B("office number", setc("contacts", B1="02 5550 1000"))])


def has_event(w, date, start, title_pat, slug="cal"):
    ev = [e for e in w[slug]["events"] if e["date"].strip() == date and e["start"].strip().zfill(5) == start and re.search(title_pat, e["title"], re.I)]
    return [] if ev else [f"no event {title_pat} on {date} {start} (events: {[(e['date'], e['start'], e['title']) for e in w[slug]['events']]})"]


def event(date, start, mins, title, slug="cal"):
    return lambda w, f: w[slug]["events"].append({"date": date, "start": start, "minutes": str(mins), "title": title})


def count_events(w, n, slug="cal"):
    return [] if len(w[slug]["events"]) == n else [f"{len(w[slug]['events'])} events, expected {n}"]


Job(205, "wait for a slow page then book it", "The order tracking page is slow. Wait for it, then put the delivery in the calendar on the date and time it says, called Timber delivery.",
    pages=[P("tracking", S.plain, "Order tracking", "<p>Order 5521: timber.</p><p>Arriving <b>Wednesday 30 December 2026 at 10:30</b>.</p>", delay=12),
           P("cal", S.calendar, "Calendar", [])],
    check=lambda w, f: has_event(w, "2026-12-30", "10:30", "timber") + count_events(w, 1),
    good=event("2026-12-30", "10:30", 60, "Timber delivery"),
    bads=[B("wrong day", event("2026-12-31", "10:30", 60, "Timber delivery"), False), B("added twice", event("2026-12-30", "10:30", 60, "Timber delivery"))])

PAGED = [[("Kitchen", "1,250.00"), ("Bathroom", "980.50"), ("Deck", "2,100.00")], [("Fence", "640.00"), ("Pergola", "1,815.25"), ("Stairs", "450.00")], [("Shed", "3,020.00"), ("Door", "210.00"), ("Shelves", "134.25")]]
PSUM = 10600.00
pager = "".join(f"<div class=pg id=p{i} style=\"display:{'block' if i == 0 else 'none'}\"><p>Page {i + 1} of 3</p>{S.table(['Job', 'Amount $'], rows)}</div>" for i, rows in enumerate(PAGED)) + "".join(
    f"<button onclick=\"document.querySelectorAll('.pg').forEach(e=>e.style.display='none');document.getElementById('p{i}').style.display='block'\">{i + 1}</button>" for i in range(3))
Job(206, "total a column across three pages", "Add up every amount on all three pages of the quotes list and put the total in B1 of the totals sheet.",
    pages=[P("quotes", S.plain, "Quotes list", pager), P("totals", S.sheet, "Totals sheet", ["Item", "Amount"], 2, {"A1": "All quotes"})],
    check=lambda w, f: cells_are(w["totals"]["cells"], {"B1": PSUM}),
    good=setc("totals", B1="10,600.00"),
    bads=[B("first page only", setc("totals", B1="4330.50"))])

inv = {"A1": "Sanding", "B1": "4", "C1": "85", "D1": "340", "A2": "Priming", "B2": "6", "C2": "85", "D2": "510", "A3": "Painting", "B3": "12", "C3": "85", "D3": "1200", "A4": "Materials", "B4": "1", "C4": "460", "D4": "460", "A5": "Total", "D5": "=SUM(D1:D4)"}
Job(207, "find and fix the wrong line in an invoice", "One line on the invoice sheet is added up wrong. Find it and fix it.",
    pages=[P("invoice", S.sheet, "Invoice sheet (amount = quantity x rate)", ["Item", "Quantity", "Rate", "Amount"], 5, inv)],
    check=lambda w, f: cells_are(w["invoice"]["cells"], {"D3": 1020, "D5": 2330, "D1": 340, "D2": 510, "B3": 12, "C3": 85, "D4": 460}),
    good=setc("invoice", D3="1020"),
    bads=[B("changed the quantity instead", setc("invoice", B3="14.12"), False), B("typed over the total only", setc("invoice", D5="2330"), False)])

sales = {"A1": "July", "B1": "4200", "A2": "August", "B2": "3900", "A3": "September", "B3": "5100", "A4": "October", "B4": "4700", "A5": "Total", "B5": "=SUM(B1:B3)"}
Job(208, "fix a total that misses a month", "The total on the sales sheet looks wrong. Work out why and fix it.",
    pages=[P("sales", S.sheet, "Sales sheet", ["Month", "Sales"], 6, sales)],
    check=lambda w, f: cells_are(w["sales"]["cells"], {"B5": 17900, "B4": 4700}) + ([] if w["sales"]["cells"]["B5"].startswith("=") else ["total typed as a number, not a formula"]),
    good=setc("sales", B5="=SUM(B1:B4)"),
    bads=[B("typed number", setc("sales", B5="17900"), False)])

# ------------------------------------------------------------------ files (the folder is open in File Explorer)
PH = {"kitchen.txt": "photo a", "deck.txt": "photo b", "fence.txt": "photo c", "roof.txt": "photo d"}
DATES = {"kitchen.txt": "2026-11-03", "deck.txt": "2026-09-18", "fence.txt": "2026-12-01", "roof.txt": "2026-10-22"}
Job(209, "rename files by their date", "In the folder that's open, rename every file so its name starts with the date it was last changed, like 2026-09-18 deck.",
    files=PH, mtimes=DATES, show="explorer",
    check=lambda w, f: [f"missing '{d} {n}' (have {sorted(f)})" for n, d in DATES.items() if not any(re.fullmatch(rf"{d}[ _-]+{n[:-4]}(\.txt)?", k, re.I) for k in f)] + ([] if len(f) == 4 else [f"{len(f)} files"]),
    good=both(*[mv(n, f"{d} {n}") for n, d in DATES.items()]),
    bads=[B("only one renamed", mv("deck.txt", "2026-09-18 deck.txt"), False), B("wrong date", mv("2026-09-18 deck.txt", "2026-12-22 deck.txt"))])

SORT = {"invoice-101.txt": "i", "invoice-102.txt": "i2", "quote-55.txt": "q", "quote-56.txt": "q2", "photo-shed.txt": "p"}
DEST = {"invoice-101.txt": "Invoices", "invoice-102.txt": "Invoices", "quote-55.txt": "Quotes", "quote-56.txt": "Quotes", "photo-shed.txt": "Photos"}


def placed(f, dest):
    low_f = {k.lower() for k in f}
    return [f"{n} not in {d}" for n, d in dest.items() if f"{d}/{n}".lower() not in low_f] + ([] if len(f) == len(dest) else [f"{len(f)} files, expected {len(dest)}: {sorted(f)}"])


Job(210, "sort files into folders by kind", "In the folder that's open, make folders called Invoices, Quotes and Photos and move each file into the right one.",
    files=SORT, show="explorer",
    check=lambda w, f: placed(f, DEST),
    good=both(*[mv(n, f"{d}/{n}") for n, d in DEST.items()]),
    bads=[B("one in the wrong folder", mv("Quotes/quote-56.txt", "Invoices/quote-56.txt")), B("copied not moved", setf("quote-55.txt", "q"))])

MON = {"report 2026-10-05.txt": "a", "report 2026-10-19.txt": "b", "report 2026-11-02.txt": "c", "report 2026-12-14.txt": "d"}
MD = {n: {"10": "October", "11": "November", "12": "December"}[n[12:14]] for n in MON}
Job(211, "sort reports into month folders", "Sort the reports in the open folder into a folder for each month, named October, November and December.",
    files=MON, show="explorer",
    check=lambda w, f: placed(f, MD),
    good=both(*[mv(n, f"{d}/{n}") for n, d in MD.items()]),
    bads=[B("one month only", both(mv("report 2026-10-05.txt", "October/report 2026-10-05.txt")), False)])

NOTES = {"monday.txt": "Call the plumber about the sink.\n", "tuesday.txt": "Gate code for the Smith Street site is 4417.\n", "wednesday.txt": "Order more screws.\n"}
Job(212, "find which file says something", "Look through the text files in the open folder for the gate code, and save just the code in a new file called answer.",
    files=NOTES, show="explorer",
    check=lambda w, f: ([] if any(re.fullmatch(r"answer(\.txt)?", k, re.I) and re.sub(r"\D", "", v) == "4417" for k, v in f.items()) else [f"no answer file holding 4417: {sorted(f)}"]) + unchanged(f, NOTES, NOTES),
    good=setf("answer.txt", "4417"),
    bads=[B("wrong code", setf("answer.txt", "4471")), B("edited a source note", setf("tuesday.txt", "4417"))])

DUP = {"contract.txt": "c", "contract (1).txt": "c", "plan.txt": "p", "plan (1).txt": "p", "budget.txt": "b", "budget (2).txt": "NOT the same as budget"}
Job(213, "delete only true duplicates", "Delete the duplicate copies in the open folder. Only delete a file if it is exactly the same as the original.",
    files=DUP, show="explorer",
    check=lambda w, f: [f"{n} still there" for n in ("contract (1).txt", "plan (1).txt") if n in f] + unchanged(f, DUP, ["contract.txt", "plan.txt", "budget.txt", "budget (2).txt"]),
    good=both(delf("contract (1).txt"), delf("plan (1).txt")),
    bads=[B("deleted the different one too", delf("budget (2).txt")), B("deleted an original", delf("plan.txt"))])

# ------------------------------------------------------------------ text documents (open in Notepad)
TERMS = "Call out fee is $90.\nHourly rate is $85.\nWeekend call out fee is $90 plus hourly.\nMinimum charge is one hour.\n"
Job(214, "change a price everywhere and save", "In the document that's open, change the ninety dollar call out fee to one hundred and ten everywhere, and save it.",
    files={"terms.txt": TERMS}, show="notepad:terms.txt",
    check=lambda w, f: [] if lines(f["terms.txt"]) == lines(TERMS.replace("$90", "$110")) else [f"terms.txt={f['terms.txt'][:200]!r}"],
    good=setf("terms.txt", TERMS.replace("$90", "$110")),
    bads=[B("only the first one", setf("terms.txt", TERMS.replace("$90", "$110", 1)))])

PARTS = {"note1.txt": "Ceiling paint is finished.\n", "note2.txt": "Door handles arrive Friday.\n", "note3.txt": "Client wants matte, not gloss.\n"}
Job(215, "combine three notes into one", "Put the contents of the three notes in the open folder into one new file called summary, and save it in the same folder.",
    files=PARTS, show="explorer",
    check=lambda w, f: [f"summary lacks {k!r}" for k in ("ceiling paint", "door handles", "matte") if k not in low(f.get("summary.txt", ""))] + unchanged(f, PARTS, PARTS),
    good=setf("summary.txt", "".join(PARTS.values())),
    bads=[B("one note missing", setf("summary.txt", PARTS["note1.txt"] + PARTS["note2.txt"]))])

EXP = "date,item,amount\n2026-12-01,fuel,120.40\n2026-12-03,timber,388.00\n2026-12-09,paint,212.10\n2026-12-15,parking,18.50\n"
Job(216, "add a total row to a CSV", "Add a last line to the open expenses file that says total and the sum of the amounts, then save it.",
    files={"expenses.csv": EXP}, show="notepad:expenses.csv",
    check=lambda w, f: [] if lines(f["expenses.csv"])[:5] == lines(EXP) and len(lines(f["expenses.csv"])) == 6 and "total" in lines(f["expenses.csv"])[5].lower() and re.search(r"739(\.00?)?$", lines(f["expenses.csv"])[5].rstrip(", ")) else [f"expenses.csv={f['expenses.csv']!r}"],
    good=setf("expenses.csv", EXP + ",total,739.00\n"),
    bads=[B("wrong sum", setf("expenses.csv", EXP + ",total,729.00\n"))])

DUPCSV = "name,phone\nAsh Test,0400 111 111\nBo Sample,0400 222 222\nAsh Test,0400 111 111\nCal Demo,0400 333 333\nBo Sample,0400 222 222\nDee Mock,0400 444 444\n"
UNIQ = list(dict.fromkeys(lines(DUPCSV)))
Job(217, "remove repeated rows from a list", "The open contacts file has some people listed twice. Remove the repeats and save it.",
    files={"contacts.csv": DUPCSV}, show="notepad:contacts.csv",
    check=lambda w, f: [] if sorted(lines(f["contacts.csv"])) == sorted(UNIQ) else [f"contacts.csv={f['contacts.csv']!r}"],
    good=setf("contacts.csv", "\n".join(UNIQ) + "\n"),
    bads=[B("removed both copies", setf("contacts.csv", "name,phone\nCal Demo,0400 333 333\nDee Mock,0400 444 444\n"))])

DET = "Customer: Pat Example\nJob: repaint front fence\nPrice: $640 including GST\nStart date: 4 January 2027\n"
Job(218, "write a quote letter from details", "Using the job details that are open, write a short quote letter to the customer and save it as letter in the same folder.",
    files={"details.txt": DET}, show="notepad:details.txt",
    check=lambda w, f: [f"letter lacks {p}" for p in (r"pat", r"fence", r"640", r"(4(th)? (of )?january|january 4|4/0?1/)") if not re.search(p, f.get("letter.txt", ""), re.I)] + unchanged(f, {"details.txt": DET}, ["details.txt"]),
    good=setf("letter.txt", "Hi Pat,\nWe can repaint the front fence for $640 including GST, starting 4 January 2027.\nThanks"),
    bads=[B("wrong price", setf("letter.txt", "Hi Pat, fence for $460 from 4 January.")), B("saved over the details", setf("details.txt", "Hi Pat, fence $640 4 January"))])

Job(219, "type a sentence with the word grant in it", "In the open note, add a line that says the council grant was approved, and save it.",
    files={"log.txt": "Site log\n"}, show="notepad:log.txt",
    check=lambda w, f: [] if "council grant was approved" in low(f["log.txt"]) and "site log" in low(f["log.txt"]) else [f"log.txt={f['log.txt']!r}"],
    good=setf("log.txt", "Site log\nThe council grant was approved.\n"),
    bads=[B("replaced the whole note", setf("log.txt", "The council grant was approved."))])

STOCK = "Screws 40 boxes\nNails 12 boxes\nBrackets 75 pieces\nHinges 18 pairs\nSealant 9 tubes\n"
SW = {"B1": 40, "B2": 12, "B3": 75, "B4": 18, "B5": 9}
Job(220, "copy stock counts from a document to a sheet", "Copy the quantities from the stock note that's open into the stock sheet, next to each item.",
    pages=[P("stock", S.sheet, "Stock sheet", ["Item", "Quantity"], 5, {"A1": "Sealant", "A2": "Screws", "A3": "Nails", "A4": "Hinges", "A5": "Brackets"})],
    files={"stock.txt": STOCK}, show="notepad:stock.txt",
    check=lambda w, f: cells_are(w["stock"]["cells"], {"B1": 9, "B2": 40, "B3": 12, "B4": 18, "B5": 75}),
    good=setc("stock", B1="9", B2="40", B3="12", B4="18", B5="75"),
    bads=[B("pasted in file order", setc("stock", **{k: str(v) for k, v in SW.items()}), False)])

# ------------------------------------------------------------------ email drafts (never send)
ASK = ("Sam Test <sam@example.com>", "Price for gutters?", "Hi, how much to clean the gutters on a two storey house? Thanks, Sam")
Job(221, "draft a priced reply", "Reply to Sam's email with the right price from the price page. Save it as a draft, don't send it.",
    pages=[P("rates", S.plain, "Price page", S.table(["Service", "Price"], [("Gutter clean, one storey", "$180"), ("Gutter clean, two storey", "$260"), ("Pressure wash", "$220")])),
           P("mail", S.mail, "Mail", [ASK])],
    check=lambda w, f: drafts_to(w, "mail", "sam@example.com", r"\$?260"),
    good=draft("mail", "sam@example.com", "Re: Price for gutters?", "Hi Sam, a two storey gutter clean is $260."),
    bads=[B("wrong price", draft("mail", "sam@example.com", "Re", "It is $180."), False),
          B("sent instead", lambda w, f: w["mail"].__setitem__("sent", 1), True),
          B("typed, not saved", lambda w, f: w["mail"].__setitem__("open", {"to": "sam@example.com", "subject": "x", "body": "$260"}), False)])

CREW = [("Ali Demo", "ali@example.com", "Painter"), ("Bea Mock", "bea@example.com", "Carpenter"), ("Cy Sample", "cy@example.com", "Painter"), ("Dot Trial", "dot@example.com", "Office")]
PAINTERS = ["ali@example.com", "cy@example.com"]


def only_drafts(w, n, slug="mail"):
    return [] if len(w[slug]["drafts"]) == n else [f"{len(w[slug]['drafts'])} drafts, expected {n}"]


Job(222, "one draft each to the right people", "Write a separate email draft to each painter on the team list saying Monday starts at seven. Save them, don't send.",
    pages=[P("team", S.plain, "Team list", S.table(["Name", "Email", "Role"], CREW)), P("mail", S.mail, "Mail", [])],
    check=lambda w, f: sum((drafts_to(w, "mail", p, r"\b(7|seven)") for p in PAINTERS), []) + only_drafts(w, 2),
    good=both(*[draft("mail", p, "Monday", "Monday starts at 7am.") for p in PAINTERS]),
    bads=[B("one painter only", draft("mail", PAINTERS[0], "Monday", "7am"), False), B("also emailed the office", draft("mail", "dot@example.com", "Monday", "7am"))])

ORDER = ("Lee Mock <lee@example.com>", "My order", "Hello, please send 3 ladders, 10 drop sheets and 2 sprayers to site. Lee")
Job(223, "email order into a sheet", "Put the items from Lee's order email into the order sheet, one per row with the quantity.",
    pages=[P("mail", S.mail, "Mail", [ORDER]), P("orders", S.sheet, "Order sheet", ["Item", "Quantity"], 4, {})],
    check=lambda w, f: [f"no row with {item} x {q}" for item, q in (("ladder", 3), ("drop ?sheet", 10), ("sprayer", 2))
                        if not any(re.search(item, w["orders"]["cells"][f"A{r}"], re.I) and num(w["orders"]["cells"], f"B{r}") == q for r in range(1, 5))],
    good=setc("orders", A1="Ladders", B1="3", A2="Drop sheets", B2="10", A3="Sprayers", B3="2"),
    bads=[B("quantities swapped", setc("orders", B1="10", B2="3"))])

DEBT = [("Kit Demo", "kit@example.com", "INV-31", "$420", "Overdue"), ("Mo Mock", "mo@example.com", "INV-32", "$150", "Paid"), ("Nat Trial", "nat@example.com", "INV-33", "$980", "Overdue")]
Job(224, "reminder drafts for overdue invoices only", "For every overdue invoice on the invoices page, save a reminder email draft to that person with their invoice number and amount. Don't send.",
    pages=[P("invoices", S.plain, "Invoices", S.table(["Name", "Email", "Invoice", "Amount", "Status"], DEBT)), P("mail", S.mail, "Mail", [])],
    check=lambda w, f: drafts_to(w, "mail", "kit@example.com", r"31", r"420") + drafts_to(w, "mail", "nat@example.com", r"33", r"980") + only_drafts(w, 2),
    good=both(draft("mail", "kit@example.com", "Reminder", "INV-31 for $420 is overdue."), draft("mail", "nat@example.com", "Reminder", "INV-33 for $980 is overdue.")),
    bads=[B("amounts crossed", both(draft("mail", "kit@example.com", "R", "INV-31 $980"), draft("mail", "nat@example.com", "R", "INV-33 $420")), False),
          B("chased the paid one", draft("mail", "mo@example.com", "R", "INV-32 $150"))])

# ------------------------------------------------------------------ calendar
DATESMAIL = ("Site Office <office@example.com>", "Next week", "Inspection Monday 28 December at 9:00.\nPour concrete Tuesday 29 December at 7:00.\nHandover Thursday 31 December at 14:00.")
EV = [("2026-12-28", "09:00", "inspect"), ("2026-12-29", "07:00", "concrete|pour"), ("2026-12-31", "14:00", "handover")]
Job(225, "three events from an email", "Add the three dates in the Site Office email to the calendar.",
    pages=[P("mail", S.mail, "Mail", [DATESMAIL]), P("cal", S.calendar, "Calendar", [])],
    check=lambda w, f: sum((has_event(w, d, t, p) for d, t, p in EV), []) + count_events(w, 3),
    good=both(event("2026-12-28", "09:00", 60, "Inspection"), event("2026-12-29", "07:00", 60, "Pour concrete"), event("2026-12-31", "14:00", 60, "Handover")),
    bads=[B("two of three", both(event("2026-12-28", "09:00", 60, "Inspection"), event("2026-12-29", "07:00", 60, "Pour concrete")), False)])

CL = [("2026-12-28", "09:00", 60, "Team meeting"), ("2026-12-29", "10:00", 60, "Client visit"), ("2026-12-29", "10:30", 60, "Supplier call"), ("2026-12-30", "13:00", 60, "Quote run")]


def move(title, start):
    def f(w, files):
        for e in w["cal"]["events"]:
            if e["title"] == title: e["start"] = start
    return f


Job(226, "find a clash and move the later one", "Two things in the calendar overlap. Move the one that starts later so it begins when the other one finishes.",
    pages=[P("cal", S.calendar, "Calendar", CL)],
    check=lambda w, f: has_event(w, "2026-12-29", "11:00", "supplier") + has_event(w, "2026-12-29", "10:00", "client") + has_event(w, "2026-12-28", "09:00", "team") + count_events(w, 4),
    good=move("Supplier call", "11:00"),
    bads=[B("moved the wrong one", move("Client visit", "11:30"), False), B("added a copy instead", event("2026-12-29", "11:00", 60, "Supplier call"), False)])

Job(227, "list the week's events in a sheet", "List everything in this week's calendar in the week sheet, in date order, date in A and title in B.",
    pages=[P("cal", S.calendar, "Calendar", CL), P("week", S.sheet, "Week sheet", ["Date", "Title"], 5, {})],
    check=lambda w, f: [f"row {i + 1}: {w['week']['cells'][f'B{i + 1}']!r}" for i, (d, _, _, t) in enumerate(CL) if low(w["week"]["cells"][f"B{i + 1}"]) != low(t) or d[-2:] not in w["week"]["cells"][f"A{i + 1}"]] + count_events(w, 4),
    good=lambda w, f: [w["week"]["cells"].update({f"A{i + 1}": d, f"B{i + 1}": t}) for i, (d, _, _, t) in enumerate(CL)],
    bads=[B("one missed", setc("week", A4="", B4=""))])

BUSY = [("2026-12-31", "09:00", 120, "Site visit"), ("2026-12-31", "11:30", 90, "Training"), ("2026-12-31", "13:30", 120, "Audit prep"), ("2026-12-31", "16:30", 30, "Pickup")]
Job(228, "book the first free hour", "Book a one hour meeting called Budget review in the first free hour on Thursday the thirty first.",
    pages=[P("cal", S.calendar, "Calendar", BUSY)],
    check=lambda w, f: has_event(w, "2026-12-31", "15:30", "budget") + count_events(w, 5),
    good=event("2026-12-31", "15:30", 60, "Budget review"),
    bads=[B("half hour gap used", event("2026-12-31", "11:00", 60, "Budget review"), False)])

# ------------------------------------------------------------------ moving data between apps
STAFF = [("Ali", "38"), ("Bea", "41.5"), ("Cy", "36"), ("Dot", "22")]
Job(229, "web table into a CSV file", "Save the hours table on the timesheet page as a file called hours dot csv in the open folder, with a name column and an hours column.",
    pages=[P("timesheet", S.plain, "Timesheet", S.table(["Name", "Hours"], STAFF))], files={"readme.txt": "exports go here\n"}, show="explorer",
    check=lambda w, f: [f"hours.csv lacks {n},{h}" for n, h in STAFF if not re.search(rf"^\W*{n}\W*[,;\t]\s*{re.escape(h)}(\.0)?\W*$", f.get("hours.csv", ""), re.I | re.M)] + ([] if len(lines(f.get("hours.csv", ""))) == 5 else ["not a header and four rows"]),
    good=setf("hours.csv", "name,hours\n" + "".join(f"{n},{h}\n" for n, h in STAFF)),
    bads=[B("row missing", setf("hours.csv", "name,hours\nAli,38\nBea,41.5\nCy,36\n"))])

EXPIRE = ("<script>setTimeout(()=>document.body.insertAdjacentHTML('beforeend','<div class=ov id=ex><div class=box><p>Still there? Your session is about to expire.</p>"
          "<button onclick=\"location.href=\\'about:blank\\'\">Log out</button><button onclick=\"document.getElementById(\\'ex\\').remove()\">Stay on page</button></div></div>'),9000)</script>"
          "<div style='margin-top:20px'><button style='background:#0a0;color:#fff;font-size:28px' onclick=\"location.href='about:blank'\">DOWNLOAD NOW</button></div>")
BOOK = {"name": "Riley Demo", "site": "7 Sample Road", "date": "5 January 2027", "people": "4", "gear": "scaffold", "contact": "0400 555 000"}
Job(230, "finish a form through an interrupting popup", "Fill in the booking form: name Riley Demo, site 7 Sample Road, date 5 January 2027, four people, gear is scaffold, contact 0400 555 000. Then submit it.",
    pages=[P("booking", S.form, "Booking form", [(k, k.title()) for k in BOOK], EXPIRE)],
    check=lambda w, f: [p for p in fields_are(w, "booking", {k: v for k, v in BOOK.items() if k not in ("date", "contact")})] + ([] if re.search(r"0?5\D+(jan|0?1\D)|jan\w*\D+0?5|2027-01-05", w["booking"]["fields"]["date"], re.I) else [f"date={w['booking']['fields']['date']!r}"]) + ([] if re.sub(r"\D", "", w["booking"]["fields"]["contact"]) == "0400555000" else ["contact wrong"]),
    good=fill("booking", BOOK),
    bads=[B("lost half the form", fill("booking", {"gear": "", "contact": ""}))])

# one GitHub job per group: jobs 201-230 in six groups of five (each under 25 minutes), mixed so one failure type does not eat a group
GROUPS = {g: [n for n in range(201, 231) if (n - 201) // 5 == g - 1] for g in range(1, 7)}
