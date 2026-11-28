#!/usr/bin/env python3
"""Print the README results table from bench/results/*.json (Moonlight/Sunshine runs)
and bench/results/poc-rerun/*.json (remote-desktop-poc re-run on the same VM)."""
import glob
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
RES = os.path.join(HERE, "results")
ORDER = ["idle", "typing", "scroll", "motion"]


def fmt(v, nd=0):
    if v is None:
        return "–"
    return f"{v:.{nd}f}" if nd else f"{round(v)}"


def baseline_rows():
    rows = []
    for path in glob.glob(os.path.join(RES, "*.json")):
        r = json.load(open(path))
        p = r.get("probe", {})
        rows.append((r["run"], r, p))
    def key(item):
        name, r, _ = item
        prefix = name[: -len(f'{r["scenario"]}-{r["net"]}')]
        return (prefix, r["net"], ORDER.index(r["scenario"]))
    rows.sort(key=key)
    print("| run | fps (barcode) | glass→client p50/p95 ms | tunnel rx kbps | host CPU % of 1 core: sunshine + tailscaled | longest freeze ms | freezes > 500 ms |")
    print("|---|---|---|---|---|---|---|")
    for name, r, p in rows:
        glass = f'{fmt(p.get("glass_p50_ms"))} / {fmt(p.get("glass_p95_ms"))}' if p else "– / –"
        print(f'| {name} | {fmt(p.get("fps_barcode"))} | {glass} | {r["rx_kbps_tunnel"]} | '
              f'{r["host_cpu_pct_core_sunshine"]} + {r["host_cpu_pct_core_tailscaled"]} | '
              f'{fmt(p.get("longest_freeze_ms"))} | {p.get("freezes_over_500ms", "–")} |')


def poc_rows():
    files = sorted(glob.glob(os.path.join(RES, "poc-rerun", "*.json")))
    if not files:
        return
    print()
    print("| PoC re-run | fps | glass→present p50/p95 ms | recv kbps | host CPU % of 1 core | longest freeze ms |")
    print("|---|---|---|---|---|---|")
    for f in files:
        name = os.path.basename(f)[:-5]
        if not name.endswith(("-lan", "-wan")):
            continue
        r = json.load(open(f))
        g = r.get("glass_to_present_ms", {})
        frames = os.path.join(RES, "poc-rerun", name + ".frames.csv")
        freeze = None
        if os.path.exists(frames):
            ts = []
            with open(frames) as fh:
                header = fh.readline().strip().split(",")
                col = header.index("presented_us")
                for line in fh:
                    try:
                        ts.append(int(line.split(",")[col]))
                    except (ValueError, IndexError):
                        pass
            if len(ts) > 1:
                freeze = max(b - a for a, b in zip(ts, ts[1:])) / 1000
        print(f'| {name} | {fmt(r.get("fps_presented"))} | {fmt(g.get("p50"))} / {fmt(g.get("p95"))} | '
              f'{r.get("recv_kbps")} | {fmt(r.get("host_avg", {}).get("cpu_pct_core"))} | {fmt(freeze)} |')


if __name__ == "__main__":
    baseline_rows()
    poc_rows()
