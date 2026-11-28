#!/usr/bin/env python3
"""Print a Markdown table from bench/results/*.json (+ host logs)."""
import csv, glob, json, os, re

rows = []
for path in sorted(glob.glob(os.path.join(os.path.dirname(__file__), "results", "*.json"))):
    name = os.path.basename(path)[:-5]
    d = json.load(open(path))
    log = open(path[:-5] + ".host.log").read() if os.path.exists(path[:-5] + ".host.log") else ""
    m = re.search(r"injected p50 ([\d.]+) ms, p95 ([\d.]+) ms", log)
    g, c, h = d["glass_to_present_ms"], d["capture_to_present_ms"], d["host_avg"]
    gap = "–"
    if os.path.exists(path[:-5] + ".frames.csv"):
        t = [int(x["presented_us"]) for x in csv.DictReader(open(path[:-5] + ".frames.csv"))]
        if len(t) > 1:
            gap = f"{max(b - a for a, b in zip(t, t[1:])) / 1000:.0f}"
    fmt = lambda v: "–" if v is None else f"{v:.0f}"
    rows.append([
        name,
        f"{d['fps_presented']:.0f}",
        f"{fmt(g['p50'])} / {fmt(g['p95'])}",
        f"{fmt(c['p50'])} / {fmt(c['p95'])}",
        f"{d['recv_kbps']:.0f}",
        f"{h['cpu_pct_core']:.0f}",
        f"{h['encode_ms']:.1f}",
        f"{d['frames_lost']} / {d['frames_fec_recovered']} / {d['keyframe_requests']}",
        f"{m.group(1)} / {m.group(2)}" if m else "–",
        gap,
    ])

hdr = ["run", "fps", "glass→present p50/p95 ms", "capture→present p50/p95 ms", "recv kbps",
       "host CPU % of 1 core", "encode ms", "lost / FEC-rebuilt / IDR req", "input send→inject p50/p95 ms", "longest freeze ms"]
print("| " + " | ".join(hdr) + " |")
print("|" + "---|" * len(hdr))
for r in rows:
    print("| " + " | ".join(r) + " |")
