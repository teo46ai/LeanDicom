"""Prints the numbers of `--stream-bench` as a Markdown table.  python tools/14b/table.py bench.json"""
import json
import sys

data = json.load(open(sys.argv[1], encoding="utf-8"))
rows = {}
for name, value in data["numbers"].items() if isinstance(data["numbers"], dict) else data["numbers"]:
    series, title = name[:2], name[3:]
    if not series.isdigit():
        continue
    for syntax in ("Native", "JPEG-LS .80", "JPEG-LS .81", "JPEG 2000 .90", "JPEG 2000 .91"):
        if title.startswith(syntax):
            rows.setdefault((series, syntax), {})[title[len(syntax):].split("_", 1)[1]] = value
COLUMNS = [("first ms", "first_frame_ms", 1), ("cold p50", "cold_p50_ms", 1), ("cold p95", "cold_p95_ms", 1),
           ("warm p50", "warm_p50_ms", 1), ("20 requests, last ms", "burst20_last_ms", 1), ("fps (target 30)", "play_fps", 1),
           ("gap p95 ms", "play_gap_p95_ms", 1), ("skipped", "play_skipped", 1),
           ("reserved MiB", "peak_reserved_bytes", 1 << 20), ("process MiB", "private_bytes", 1 << 20)]
print("| series | " + " | ".join(c[0] for c in COLUMNS) + " |")
print("|---" * (len(COLUMNS) + 1) + "|")
for (series, syntax), v in rows.items():
    cells = [f"{v[k] / d:.0f}" if k in v and (d > 1 or k == "play_skipped") else f"{v[k]:.1f}" if k in v else "–" for _, k, d in COLUMNS]
    print(f"| {series} {syntax} | " + " | ".join(cells) + " |")
