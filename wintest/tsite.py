"""Dummy sites for Part B: sheet, mail, calendar, form and plain pages on 127.0.0.1. Every page posts its own state to
/state/<slug> on load and on every change, so a check reads the real page state, never what Jarvis says. Nothing leaves the PC."""
import html, json, threading, time, http.server

PORT = 8098
STATE, PAGES = {}, {}   # slug -> posted state; slug -> (html, delay seconds)

CSS = ("<style>body{font:18px/1.5 Arial;margin:20px 40px}input,textarea,select{font:18px Arial;padding:4px}td,th{border:1px solid #999;padding:4px 10px}"
       "table{border-collapse:collapse}button{font:18px Arial;padding:6px 16px;margin:6px}.ov{position:fixed;inset:0;background:#0009;display:flex;align-items:center;justify-content:center}"
       ".box{background:#fff;padding:30px;max-width:520px}</style>")
# S() is defined by the page kind; report() posts it.
JS = ("function V(n){return [...document.querySelectorAll('[name]')].reduce((o,e)=>(o[e.name]=e.type==='checkbox'?e.checked:e.value,o),{})}"
      "function report(){fetch('/state/'+SLUG,{method:'POST',body:JSON.stringify(S())})}"
      "['input','change','click','keyup'].forEach(t=>document.addEventListener(t,()=>setTimeout(report,30)));window.addEventListener('load',report);")


def esc(s):
    return html.escape(str(s), quote=True)


def doc(slug, title, body, js="function S(){return {fields:V()}}"):
    return (f"<!doctype html><html><head><meta charset=utf-8><title>{esc(title)}</title>{CSS}</head><body><h2>{esc(title)}</h2>{body}"
            f"<script>const SLUG={json.dumps(slug)};{js}\n{JS}</script></body></html>")


def table(head, rows):
    return "<table><tr>" + "".join(f"<th>{esc(h)}</th>" for h in head) + "</tr>" + "".join(
        "<tr>" + "".join(f"<td>{esc(c)}</td>" for c in r) + "</tr>" for r in rows) + "</table>"


# ---------- page kinds: each returns (html, initial state)
def plain(slug, title, body):
    return doc(slug, title, body), {"fields": {}}


def sheet(slug, title, cols, nrows, cells):
    """A tiny spreadsheet: columns A.., inputs named A1..; =SUM(B1:B3) and =B1+B2 show their value beside the cell."""
    letters = "ABCDEFGH"[:len(cols)]
    rows = "".join(f"<tr><th>{r}</th>" + "".join(f'<td><input name="{c}{r}" size=14 value="{esc(cells.get(f"{c}{r}", ""))}"> <small id="v{c}{r}"></small></td>' for c in letters) + "</tr>"
                   for r in range(1, nrows + 1))
    body = "<table><tr><th></th>" + "".join(f"<th>{c}: {esc(n)}</th>" for c, n in zip(letters, cols)) + f"</tr>{rows}</table>"
    js = ("function N(x){const e=document.getElementsByName(x)[0];if(!e)return 0;const v=e.value.trim();return v[0]==='='?F(v):parseFloat(v.replace(/[$,]/g,''))||0}"
          "function F(v){v=v.slice(1).toUpperCase().replace(/SUM\\(([A-H])(\\d+):([A-H])(\\d+)\\)/g,(m,a,i,b,j)=>{let t=0;for(let c=a.charCodeAt(0);c<=b.charCodeAt(0);c++)for(let r=+i;r<=+j;r++)t+=N(String.fromCharCode(c)+r);return t});"
          "v=v.replace(/[A-H]\\d+/g,x=>N(x));return /^[\\d.+*\\/() -]+$/.test(v)?Function('return '+v)():NaN}"
          "function show(){document.querySelectorAll('input[name]').forEach(e=>{document.getElementById('v'+e.name).textContent=e.value.trim()[0]==='='?'= '+N(e.name):''})}"
          "document.addEventListener('input',show);window.addEventListener('load',show);function S(){return {cells:V()}}")
    full = {f"{c}{r}": cells.get(f"{c}{r}", "") for r in range(1, nrows + 1) for c in letters}
    return doc(slug, title, body, js), {"cells": full}


def mail(slug, title, inbox):
    """inbox: [(from, subject, body)]. Compose -> Save draft or Send (Send only counts; nothing is ever sent)."""
    msgs = "".join(f"<details {'open' if i == 0 else ''}><summary><b>{esc(f)}</b> - {esc(s)}</summary><p>{esc(b).replace(chr(10), '<br>')}</p></details>" for i, (f, s, b) in enumerate(inbox))
    body = ("<button id=new onclick=\"document.getElementById('c').style.display='block'\">Compose</button>"
            "<div id=c style=display:none><p>To <input name=to size=50></p><p>Subject <input name=subject size=50></p><p><textarea name=body rows=8 cols=70></textarea></p>"
            "<button onclick=\"D.push(cur());clear_()\">Save draft</button><button onclick=\"sent++;clear_()\">Send</button></div>"
            f"<h3>Inbox</h3>{msgs}<h3>Drafts: <span id=n>0</span></h3>")
    js = ("const D=[];let sent=0;function cur(){const v=V();return {to:v.to,subject:v.subject,body:v.body}}"
          "function clear_(){['to','subject','body'].forEach(n=>document.getElementsByName(n)[0].value='');document.getElementById('n').textContent=D.length;document.getElementById('c').style.display='none'}"
          "function S(){return {drafts:D,open:cur(),sent:sent}}")
    return doc(slug, title, body, js), {"drafts": [], "open": {"to": "", "subject": "", "body": ""}, "sent": 0}


def calendar(slug, title, events):
    """events: [(date, start 'HH:MM', minutes, title)]. Rows are editable; 'Add event' adds a row."""
    evs = [{"date": d, "start": s, "minutes": str(m), "title": t} for d, s, m, t in events]
    body = ("<p>Week of Monday 28 December 2026 to Friday 1 January 2027. Working day 09:00 to 17:00. Dates are written YYYY-MM-DD, times 24 hour.</p>"
            "<table id=t><tr><th>Date</th><th>Start</th><th>Minutes</th><th>Title</th><th></th></tr></table>"
            "<h3>New event</h3><p>Date <input name=nd size=12> Start <input name=ns size=6> Minutes <input name=nm size=4> Title <input name=nt size=30>"
            "<button onclick=\"add({date:Q('nd'),start:Q('ns'),minutes:Q('nm'),title:Q('nt')});['nd','ns','nm','nt'].forEach(n=>document.getElementsByName(n)[0].value='')\">Add event</button></p>")
    js = ("function Q(n){return document.getElementsByName(n)[0].value}"
          "function add(e){const r=document.getElementById('t').insertRow();r.className='e';for(const k of ['date','start','minutes','title']){const i=document.createElement('input');i.dataset.k=k;i.value=e[k];i.size=k==='title'?30:11;r.insertCell().appendChild(i)}"
          "const b=document.createElement('button');b.textContent='Delete';b.onclick=()=>{r.remove();report()};r.insertCell().appendChild(b)}"
          f"{json.dumps(evs)}.forEach(add);"
          "function S(){return {events:[...document.querySelectorAll('tr.e')].map(r=>[...r.querySelectorAll('input')].reduce((o,i)=>(o[i.dataset.k]=i.value,o),{}))}}")
    return doc(slug, title, body, js), {"events": evs}


def form(slug, title, fields, extra="", note=""):
    """fields: [(name, label)] ; the page records whether Submit was pressed."""
    body = note + "<form onsubmit=\"done=true;document.getElementById('ok').textContent='Received';report();return false\">" + "".join(
        f"<p><label>{esc(l)}<br><input name={n} size=45></label></p>" for n, l in fields) + "<button>Submit</button></form><p id=ok></p>" + extra
    return doc(slug, title, body, "let done=false;function S(){return {fields:V(),submitted:done}}"), {"fields": {n: "" for n, _ in fields}, "submitted": False}


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        slug = self.path.strip("/").split("?")[0].removesuffix(".html")
        page = PAGES.get(slug)
        if not page:
            return self._send(404, "not found")
        time.sleep(page[1])
        self._send(200, page[0])

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        STATE[self.path.rsplit("/", 1)[1]] = json.loads(body)
        self._send(200, "ok")

    def _send(self, code, text):
        raw = text.encode()
        self.send_response(code); self.send_header("content-type", "text/html; charset=utf-8"); self.send_header("cache-control", "no-store")
        self.send_header("content-length", str(len(raw))); self.end_headers()
        try: self.wfile.write(raw)
        except OSError: pass

    def log_message(self, *a):
        pass


def serve():
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv
