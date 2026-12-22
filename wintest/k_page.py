"""Builds the Suite K results table (markdown) from the downloaded k-N artifacts."""
import glob, json, os, sys
root, label = sys.argv[1], (sys.argv[2] if len(sys.argv) > 2 else "")
print(f"# Suite K results {label}\n")
rows, times = [], []
for d in sorted([p for p in glob.glob(os.path.join(root, "[kv]-*")) if os.path.isdir(p)], key=lambda p: int(p.rsplit("-", 1)[1])):
    n = d.rsplit("-", 1)[1]
    for f in glob.glob(os.path.join(d, "results-[kv].json")):
        for r in json.load(open(f)):
            rows.append((n, "PASS" if r["pass"] else "FAIL", r["test"], (r.get("detail") or "")[:200].replace("|", "/").replace("\n", " "), ", ".join(r.get("shots", []))))
    for f in glob.glob(os.path.join(d, "k*-timings.json")):
        times += [dict(t) for t in json.load(open(f))["timings"]]
p = sum(1 for r in rows if r[1] == "PASS")
print(f"**{p}/{len(rows)} checks pass** across {len(set(r[0] for r in rows))} scenarios (screenshots are in each k-N artifact, folder shots/)\n")
print("| scen | result | check | detail | screenshot |\n|---|---|---|---|---|")
for r in rows: print("| " + " | ".join(r) + " |")
print("\n## Last word to first action (seconds; bar 1.5, max 2)\n\n| scenario | raw | minus US-Sydney hop | hop |\n|---|---|---|---|")
for t in times: print(f"| {t.get('scenario')} | {t.get('last_word_to_first_action_s')} | {t.get('minus_hop_s')} | {t.get('hop_s')} |")
