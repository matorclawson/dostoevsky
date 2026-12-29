#!/usr/bin/env python3
"""Turn results of bench.py into docs/benchmarks-public.json and the two charts drawn from it.

    python3 benchmarks/ranked/report.py MAIN/summary.json SWEEP/summary.json
"""

import json
import sys
from pathlib import Path

DOCS = Path(__file__).resolve().parents[2] / "docs"
COLOR = {"default": "#257de0", "paged": "#f47230"}
LABEL = {"default": "default format", "paged": "paged format (opt-in)"}
WIDTH, LEFT, BAR = 720, 190, 18
INK, MUTED, GRID = "#191919", "#666666", "#e5e5e5"


def text(x, y, s, fill=INK, size=13, anchor="start", weight="normal"):
    s = s.replace("&", "&amp;").replace("<", "&lt;")
    return f'<text x="{x:.1f}" y="{y:.1f}" fill="{fill}" font-size="{size}" text-anchor="{anchor}" font-weight="{weight}">{s}</text>'


def bar(x, y, w, fill):
    """Square at the baseline, rounded at the data end."""
    r = min(4, w)
    return f'<path d="M{x} {y}h{w - r:.1f}a{r} {r} 0 0 1 {r} {r}v{BAR - 2 * r}a{r} {r} 0 0 1 -{r} {r}h-{w - r:.1f}z" fill="{fill}"/>'


def chart(title, note, groups, limit=None):
    """`groups` is [(group label, [(arm, median, p95)])]; bars are medians, a tick marks the p95."""
    top = 84
    height = top + sum(len(g[1]) * (BAR + 6) + 22 for g in groups) + 28
    largest = max(max(p95 for _, _, p95 in g[1]) for g in groups)
    scale = (WIDTH - LEFT - 150) / max(largest, limit or 0)
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" width="{WIDTH}" height="{height}" '
        'font-family="system-ui, -apple-system, Segoe UI, sans-serif" role="img">',
        f"<title>{title}</title>",
        f'<rect width="{WIDTH}" height="{height}" fill="#ffffff"/>',
        text(16, 24, title, size=15, weight="600"),
        text(16, 44, note, fill=MUTED, size=12),
    ]
    x = 16
    for arm in COLOR:
        out += [f'<rect x="{x}" y="56" width="12" height="12" rx="3" fill="{COLOR[arm]}"/>', text(x + 18, 66, LABEL[arm], size=12)]
        x += 170
    y = top
    for label, bars in groups:
        out.append(text(LEFT - 10, y + len(bars) * (BAR + 6) / 2 + 2, label, anchor="end"))
        for arm, median, p95 in bars:
            out.append(bar(LEFT, y, median * scale, COLOR[arm]))
            out.append(f'<path d="M{LEFT + p95 * scale:.1f} {y}v{BAR}" stroke="{INK}" stroke-width="2"/>')
            out.append(text(LEFT + p95 * scale + 8, y + 13, f"{median:.1f} ms  (p95 {p95:.1f})", size=12))
            y += BAR + 6
        y += 22
    if limit:
        lx = LEFT + limit * scale
        out.append(f'<path d="M{lx:.1f} {top - 8}V{y - 16}" stroke="{MUTED}" stroke-dasharray="4 4"/>')
        out.append(text(lx, y - 2, f"{limit:g} ms", fill=MUTED, size=12, anchor="middle"))
    out.append(f'<path d="M{LEFT} {top - 8}V{y - 16}" stroke="{GRID}"/>')
    out.append("</svg>")
    return "\n".join(out) + "\n"


def main():
    main_run, sweep = (json.loads(Path(p).read_text()) for p in sys.argv[1:3])
    for key in ("commit", "module", "dataset", "hits_sha256"):
        if main_run[key] != sweep[key]:
            sys.exit(f"the two runs differ in {key}: they are not of the same build on the same data")
    # One venue labels both charts, so what the label and the reader rely on must agree. Two machines of one kind
    # agree on all of it: nothing here tells them apart. Load differs from run to run and is recorded with each.
    for key in ("system", "release", "machine", "cpu", "python"):
        if main_run["venue"][key] != sweep["venue"][key]:
            sys.exit(f"the two runs differ in {key}: their venue descriptions do not match")
    (DOCS / "benchmarks-public.json").write_text(
        json.dumps(dict(schema="dostoevsky.benchmarks/1", open_and_first_query=main_run, commit_count=sweep), indent=2)
        + "\n"
    )
    venue = f'{main_run["venue"]["cpu"]}, {main_run["venue"]["system"]} {main_run["venue"]["machine"]}'
    note = f'{venue}, commit {main_run["commit"][:8]}. Bar: median. Black tick: 95th percentile. Lower is better.'
    bars = lambda arms: [(a, arms[a]["open_first_ms_p50"], arms[a]["open_first_ms_p95"]) for a in COLOR]
    first = main_run["results"][0]
    (DOCS / "img" / "ranked-open.svg").write_text(
        chart("Open a compartment and answer the first query", note,
              [(f'{first["documents"]:,} documents', bars(first["arms"]))], limit=15.0)
    )
    (DOCS / "img" / "ranked-commits.svg").write_text(
        chart("The same, by the number of commits in the log", note,
              [(f'{r["commits"]:,} commits', bars(r["arms"])) for r in sweep["results"]])
    )


if __name__ == "__main__":
    main()
