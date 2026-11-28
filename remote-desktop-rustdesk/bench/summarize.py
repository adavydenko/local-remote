#!/usr/bin/env python3
"""Markdown tables for RustDesk results + Sunshine baseline-ref side-by-side.

Reads:
  bench/results/*.json              RustDesk (and rdp-*) runs
  bench/results/baseline-ref/*.json Sunshine/Moonlight reference copied into the tree
"""
from __future__ import annotations

import glob
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
RES = os.path.join(HERE, "results")
BASE = os.path.join(RES, "baseline-ref")
ORDER = ["idle", "typing", "scroll", "motion"]
PATH_ORDER = ["lan-direct", "lan-relay", "wan-direct", "wan-relay", "lan", "wan"]


def fmt(v, nd=0):
    if v is None:
        return "–"
    try:
        return f"{v:.{nd}f}" if nd else f"{round(v)}"
    except (TypeError, ValueError):
        return "–"


def load(path):
    with open(path) as f:
        return json.load(f)


def probe_of(r):
    """Normalize glass→client stats across RustDesk, Sunshine, and PoC JSON shapes."""
    p = r.get("probe") or {}
    gtp = r.get("glass_to_present_ms")
    gtp_p50 = gtp_p95 = None
    if isinstance(gtp, dict):
        gtp_p50, gtp_p95 = gtp.get("p50"), gtp.get("p95")
    fps = r.get("fps_barcode", p.get("fps_barcode"))
    if fps is None and isinstance(r.get("fps"), dict):
        fps = r["fps"].get("mean") or r["fps"].get("p50")
    return {
        "fps": fps,
        "p50": r.get("glass_p50", p.get("glass_p50_ms", gtp_p50)),
        "p95": r.get("glass_p95", p.get("glass_p95_ms", gtp_p95)),
        "freeze": r.get("longest_freeze_ms", p.get("longest_freeze_ms")),
        "freezes": r.get("freezes_over_500ms", p.get("freezes_over_500ms")),
    }


def rustdesk_rows():
    rows = []
    for path in glob.glob(os.path.join(RES, "*.json")):
        name = os.path.basename(path)
        if name in ("soak.json",) or name.startswith("soak."):
            continue
        if not name.endswith(".json"):
            continue
        r = load(path)
        # Skip incomplete RDP stubs that only recorded a path note.
        if r.get("error") and r.get("glass_p50") is None and r.get("scenario") != "idle":
            continue
        rows.append((name[:-5], r, probe_of(r)))

    def key(item):
        name, r, _ = item
        scen = r.get("scenario", "")
        path = r.get("path") or r.get("net") or ""
        prefix = name
        for suffix in (f"-{path}", f"-{r.get('net', '')}"):
            if suffix and name.endswith(suffix):
                prefix = name[: -len(suffix)]
                break
        po = PATH_ORDER.index(path) if path in PATH_ORDER else 99
        so = ORDER.index(scen) if scen in ORDER else 99
        return (prefix, po, so, name)

    rows.sort(key=key)
    print("## RustDesk")
    print()
    print(
        "| run | codec | fps (barcode) | glass→client p50/p95 ms | rx kbps | "
        "host / client CPU % | longest freeze ms | freezes > 500 ms | path |"
    )
    print("|---|---|---|---|---|---|---|---|---|")
    for name, r, p in rows:
        glass = f'{fmt(p["p50"])} / {fmt(p["p95"])}'
        host = r.get("host_cpu", r.get("host_cpu_pct_core_rustdesk", "–"))
        client = r.get("client_cpu", r.get("client_cpu_pct_core_rustdesk", "–"))
        rx = r.get("rx_kbps", r.get("rx_kbps_wire", "–"))
        print(
            f'| {name} | {r.get("codec", "–")} | {fmt(p["fps"])} | {glass} | {rx} | '
            f'{host} / {client} | {fmt(p["freeze"])} | {p["freezes"] if p["freezes"] is not None else "–"} | '
            f'{r.get("path") or r.get("net") or "–"} |'
        )


def baseline_rows():
    files = sorted(glob.glob(os.path.join(BASE, "*.json")))
    if not files:
        print()
        print("_No baseline-ref JSON under bench/results/baseline-ref/_")
        return
    print()
    print("## Sunshine / Moonlight baseline-ref (same VM)")
    print()
    print(
        "| run | fps (barcode) | glass→client p50/p95 ms | tunnel rx kbps | "
        "sunshine + tailscaled CPU % | longest freeze ms | freezes > 500 ms |"
    )
    print("|---|---|---|---|---|---|---|")
    for f in files:
        name = os.path.basename(f)[:-5]
        if name.startswith(("poc-", "5m-", "enc-", "yuv", "derp")):
            continue
        r = load(f)
        p = probe_of(r)
        glass = f'{fmt(p["p50"])} / {fmt(p["p95"])}'
        print(
            f'| {name} | {fmt(p["fps"])} | {glass} | {r.get("rx_kbps_tunnel", "–")} | '
            f'{r.get("host_cpu_pct_core_sunshine", "–")} + {r.get("host_cpu_pct_core_tailscaled", "–")} | '
            f'{fmt(p["freeze"])} | {p["freezes"] if p["freezes"] is not None else "–"} |'
        )


def _prefer_vp8(existing, name, r, p):
    """Keep VP8 (or unnamed) over av1-/codec-prefixed variants for the same key."""
    if existing is None:
        return (name, r, p)
    old_name, old_r, _ = existing
    old_codec = (old_r.get("codec") or "").lower()
    new_codec = (r.get("codec") or "").lower()
    if new_codec == "vp8" and old_codec != "vp8":
        return (name, r, p)
    if old_codec == "vp8" and new_codec != "vp8":
        return existing
    if name.startswith("av1-") and not old_name.startswith("av1-"):
        return existing
    if old_name.startswith("av1-") and not name.startswith("av1-"):
        return (name, r, p)
    return existing


def side_by_side():
    """Match scenario + lan/wan where possible (VP8 preferred for RustDesk)."""
    rd = {}
    for path in glob.glob(os.path.join(RES, "*.json")):
        name = os.path.basename(path)[:-5]
        if name.startswith(("soak", "rdp-")):
            continue
        r = load(path)
        scen = r.get("scenario")
        pth = r.get("path") or ""
        if not scen or not pth.endswith("direct"):
            continue
        net = "lan" if "lan" in pth else ("wan" if "wan" in pth else None)
        if not net:
            continue
        key = (scen, net)
        rd[key] = _prefer_vp8(rd.get(key), name, r, probe_of(r))
    bl = {}
    for path in glob.glob(os.path.join(BASE, "*.json")):
        r = load(path)
        scen = r.get("scenario")
        net = r.get("net")
        name = os.path.basename(path)[:-5]
        # Sunshine primary rows are bare scenario-net; skip poc-/5m-/enc-/…
        if scen in ORDER and net in ("lan", "wan"):
            key = (scen, net)
            if name.startswith(("poc-", "5m-", "enc-", "yuv", "derp")):
                continue
            bl[key] = (name, r, probe_of(r))
    if not rd or not bl:
        return
    print()
    print("## Side-by-side (RustDesk lan/wan-direct VP8 vs Sunshine lan/wan)")
    print()
    print(
        "| scenario / net | RustDesk fps / p50 / rx / freeze | Sunshine fps / p50 / rx / freeze |"
    )
    print("|---|---|---|")
    for scen in ORDER:
        for net in ("lan", "wan"):
            a = rd.get((scen, net))
            b = bl.get((scen, net))
            if not a and not b:
                continue

            def cell(item):
                if not item:
                    return "–"
                _name, r, p = item
                rx = r.get("rx_kbps", r.get("rx_kbps_tunnel", "–"))
                return (
                    f'{fmt(p["fps"])} / {fmt(p["p50"])} ms / {rx} kbps / {fmt(p["freeze"])} ms'
                )

            print(f"| {scen}-{net} | {cell(a)} | {cell(b)} |")


def poc_rows():
    files = sorted(glob.glob(os.path.join(BASE, "poc-*.json")))
    if not files:
        return
    print()
    print("## Custom PoC (same-VM re-run, glass_to_present_ms)")
    print()
    print("| run | fps | glass→present p50/p95 ms | note |")
    print("|---|---|---|---|")
    for f in files:
        name = os.path.basename(f)[:-5]
        r = load(f)
        p = probe_of(r)
        glass = f'{fmt(p["p50"])} / {fmt(p["p95"])}'
        print(f'| {name} | {fmt(p["fps"])} | {glass} | {r.get("note", "–")} |')


if __name__ == "__main__":
    rustdesk_rows()
    baseline_rows()
    poc_rows()
    side_by_side()

