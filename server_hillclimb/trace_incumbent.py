"""Diagnose the archived Yasuo/Jhin outlier. Never inject its pick into search."""

import json
import sqlite3
import tempfile
import time
from pathlib import Path

from replay_quality import OUT, Solver, duel, wait


def trace(offset):
    pos = json.loads((OUT / "p15.json").read_text())["rows"]["yasuo_vs_jhin"][
        "positions"
    ]
    target = bytes(7 * r + c for r, c in pos).ljust(28, b"\0")
    events = duel()[0][1][0]
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "trace.sqlite"
        with Solver(path) as s:
            conn = sqlite3.connect(path)
            start = time.monotonic()
            for t, req in events + [(10, None)]:
                if t == 4:
                    t += offset
                time.sleep(max(0, start + t - time.monotonic()))
                d = s.call(
                    dict(req, coarse=True, remaining_ms=round((10 - t) * 1000))
                    if req
                    else {"op": "pause"}
                )
                rows.append(
                    dict(
                        t=t,
                        wave=d["wave"],
                        completed=d["completed"],
                        fast=d["coarse_games"],
                        positions=d["positions"],
                    )
                )
            wait(s, lambda d: not d["in_flight"])
            n = conn.execute("select count(distinct home) from payoff").fetchone()[0]
            hits = conn.execute(
                "select hex(away),n,win from payoff where home=?", (target,)
            ).fetchall()
            conn.close()
    return dict(offset=offset, events=rows, layouts=n, p15_samples=hits)


if __name__ == "__main__":
    results = [trace(t) for t in [0, -0.5, 0.5]]
    (OUT / "trace.json").write_text(json.dumps(results, indent=1) + "\n")
    print(results)
