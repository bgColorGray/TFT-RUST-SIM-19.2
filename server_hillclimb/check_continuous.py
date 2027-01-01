"""End-to-end acceptance against the real engine. Run after cargo build --release."""

import argparse
import copy
import hashlib
import subprocess
import sys
import json
import math
import sqlite3
import statistics
import tempfile
import time
from pathlib import Path

from continuous import Solver, demo, from_specs, ROOT


def wait(s, predicate, timeout=45):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        d = s.call({"op": "snapshot"})
        if predicate(d):
            return d
        time.sleep(0.01)
    raise TimeoutError(d)


def check(d, n):
    assert 0 <= d["in_flight"] <= d["threads"] <= 8
    for item in [d, *d["opponents"]]:
        cells = item["positions"]
        assert len(cells) == len(set(map(tuple, cells))) == n
        assert all(0 <= r < 4 and 0 <= c < 7 for r, c in cells)
        assert item["score"] >= item["baseline"] - 1e-10
    assert math.isclose(
        d["score"],
        sum(
            x["weight"] * x["combined_pick_score"]
            for x in d["opponents"]
            if x["weight"]
        ),
    )


def run(db):
    req = demo()
    home = req["spec"]["home"]
    metrics = {}
    with Solver(db) as s:
        t = time.monotonic()
        assert s.ready["threads"] == 8
        a = s.call(req)
        assert not a["verified"] and a["positions"] == [u[2:4] for u in home]
        assert s.call(req)["revision"] == a["revision"]
        first = wait(s, lambda d: d["verified"])
        check(first, len(home))
        metrics["first_s"] = round(time.monotonic() - t, 3)
        times = []
        while time.monotonic() - t < 10 or len(times) < 300:
            start = time.monotonic()
            d = s.call({"op": "snapshot"})
            times.append(1000 * (time.monotonic() - start))
            check(d, len(home))
            time.sleep(0.02)
        p95 = statistics.quantiles(times, n=100)[94]
        metrics.update(
            snapshots=len(times),
            p95_ms=round(p95, 3),
            games_10s=d["completed"],
            waves=d["wave"],
        )
        assert p95 < 50 and d["wave"] >= 2, metrics
        s.call({"op": "pause"})
        old = wait(s, lambda x: not x["in_flight"])
        time.sleep(0.1)
        assert s.call({"op": "snapshot"})["completed"] == old["completed"]
        assert old["coarse_games"] == old["coarse_proposals"] == 0
        assert any("counter" in o for o in old["opponents"])
        late = s.call(dict(req, remaining_ms=2000))
        assert all(o["stay_weight"] > 0.9 for o in late["opponents"])
        early = s.call(dict(req, remaining_ms=25000))
        assert all(o["stay_weight"] < 0.7 for o in early["opponents"])
        s.call({"op": "pause"})
        old = wait(s, lambda x: not x["in_flight"])
        # Weights alone re-score without waiting for another fight.
        changed = copy.deepcopy(req)
        for i, row in enumerate(changed["opponents"]):
            row["weight"] = int(i == 1)
        hot = s.call(changed)
        assert hot["verified"] and hot["positions"] == old["opponents"][1]["positions"]
        assert hot["revision"] == old["revision"] + 1
        changed["opponents"].reverse()
        assert s.call(changed)["revision"] == hot["revision"]
        # Invalid input must not swap out the active board.
        bad = copy.deepcopy(changed)
        bad["spec"]["home"][0][2:4] = bad["spec"]["home"][1][2:4]
        try:
            s.call(bad)
            raise AssertionError("accepted stacked units")
        except ValueError:
            pass
        assert s.call({"op": "snapshot"})["revision"] == hot["revision"]

        # A -> B -> C -> A within one round. Count completed samples independently.
        def drain():
            s.call({"op": "pause"})
            return wait(s, lambda x: not x["in_flight"])

        drain()
        for row in changed["opponents"]:
            row["weight"] = 1
        original = copy.deepcopy(changed)
        before = drain()
        for i in [1, 2]:
            x = changed["opponents"][1]["away"]
            x[0][2:4], x[i][2:4] = x[i][2:4], x[0][2:4]
            update = s.call(changed)
            assert update["opponents"][1]["changes"] == i
            assert not update["verified"]
            assert [o["verified"] for o in update["opponents"]] == [True, False, True]
            check(wait(s, lambda d: d["verified"] and not d["refreshing"]), len(home))
        drain()
        restored = s.call(original)
        check(restored, len(home))
        assert restored["opponents"][1]["changes"] == 3
        assert restored["history_samples"] >= sum(
            o["samples"] for o in before["opponents"]
        )
        metrics.update(
            restored_samples=restored["history_samples"],
            restore_missing=restored["initial_missing"],
        )
        drain()
        changed = copy.deepcopy(original)
        changed["opponents"][1]["away"][0][4] = ["DA_WarmogsArmor"]
        updated = s.call(changed)
        assert not updated["verified"]
        assert [o["verified"] for o in updated["opponents"]] == [True, False, True]
        assert updated["opponents"][1]["samples"] == 0
        metrics.update(
            retained=updated["cache_hits"], missing=updated["initial_missing"]
        )
        assert (
            updated["cache_hits"] + updated["initial_missing"]
            == 6 * updated["candidates"]
        )
        check(wait(s, lambda d: d["verified"]), len(home))
        # A home change invalidates every column. Reset while battles are still running.
        changed["spec"]["home"][0][1] = 3
        cold = s.call(changed)
        assert all(not o["verified"] for o in cold["opponents"])
        assert not cold["verified"] and cold["cache_hits"] == 0
        assert "positions" not in s.call({"op": "reset"})
        settled = wait(s, lambda d: not d["in_flight"])
        assert not settled["verified"] and not settled["running"]
        s.call(dict(req, coarse=True))
        enabled = wait(s, lambda d: d["coarse_proposals"] > 0)
        assert enabled["coarse_games"] > 0
        s.call({"op": "reset"})
        wait(s, lambda d: not d["in_flight"])
        seven = from_specs([ROOT / "results_data/count_first/seven_synthetic.json"])
        s.call(seven)
        check(wait(s, lambda d: d["verified"]), 7)
        eight = copy.deepcopy(seven)
        spec = eight["spec"]
        occupied = {tuple(u[2:4]) for u in spec["home"]}
        cell = next(
            (r, c) for r in range(4) for c in range(7) if (r, c) not in occupied
        )
        spec["home"].append(["DA_Jhin19", 2, *cell, []])
        spec["home_items_complete"].append(True)
        spec["home_level"] = 8
        spec["round"] = 3
        switched = s.call(eight)
        assert switched["transferred_layouts"] and not switched["verified"]
        assert switched["history_samples"] == 0
        check(wait(s, lambda d: d["verified"]), 8)
        assert s.call({"op": "snapshot"})["coarse_games"] == 0
        metrics["seven_to_eight"] = switched["transferred_layouts"]
        s.call({"op": "pause"})
        total = wait(s, lambda d: not d["in_flight"])["completed"]
    with sqlite3.connect(db) as conn:
        for query in [
            "count(*) from fights",
            "count(*) from samples",
            "sum(n) from payoff",
        ]:
            assert conn.execute("select " + query).fetchone()[0] == total
    with Solver(db) as s:
        restored = s.call(req)
        assert restored["verified"] and restored["completed"] == 0
        check(restored, len(home))
        metrics["restart_samples"] = restored["history_samples"]
        assert restored["history_samples"] >= metrics["restored_samples"]
        assert restored["opponents"][0]["samples"] > first["opponents"][0]["samples"]
        s.call({"op": "pause"})
    print(json.dumps(metrics, indent=2))


def watch(folder):
    path = folder / "board.json"
    out = folder / "pick.json"

    def write(data):
        tmp = folder / "tmp"
        tmp.write_text(json.dumps(data))
        tmp.replace(path)
        return hashlib.sha256(path.read_bytes()).hexdigest()

    def read(pred):
        end = time.monotonic() + 20
        while time.monotonic() < end:
            if out.exists():
                item = json.loads(out.read_text())
                if pred(item):
                    return item
            time.sleep(0.05)
        raise TimeoutError("watch update")

    data = demo()
    digest = write(data)
    proc = subprocess.Popen(
        [
            sys.executable,
            ROOT / "continuous.py",
            "--watch",
            path,
            "--cache",
            folder / "watch.sqlite",
            "--output",
            out,
            "--seconds",
            "10",
        ],
        stdout=subprocess.DEVNULL,
    )
    try:
        first = read(lambda x: x.get("input_sha256") == digest and x["verified"])
        check(first, 8)
        write({})
        read(lambda x: "error" in x and not x["verified"] and "positions" not in x)
        data["opponents"] = data["opponents"][:1]
        updated = write(data)
        new = read(lambda x: x.get("input_sha256") == updated and x["verified"])
        check(new, 8)
        assert len(new["opponents"]) == 1
        print("watch: valid -> invalid -> single opponent OK")
    finally:
        assert proc.wait(timeout=25) == 0


def seven_opponents(db):
    """Stress the full player count, including successive changes during refresh."""
    req = from_specs(sorted((ROOT / "specs").glob("yasuo_vs_*.json")))
    for name in ("ahri_vs_jhin", "jhin_vs_vayne"):
        data = json.loads((ROOT / "specs" / f"{name}.json").read_text())
        req["opponents"].append(
            dict(id=name, away=data["home"], away_level=data["home_level"])
        )
    with Solver(db) as solver:
        start = time.monotonic()
        for row in req["opponents"]:
            row.pop("weight", None)
        req["last_met"] = [["@home", req["opponents"][0]["id"], 1]]
        pred = solver.call(req)
        assert pred["weight_source"] == "matchmaking"
        weights = {x["id"]: x["weight"] for x in pred["opponents"]}
        assert (
            math.isclose(sum(weights.values()), 1)
            and weights[req["opponents"][0]["id"]] == 0
        )
        req.pop("last_met")
        solver.call(req)
        times = []
        first = None
        while time.monotonic() - start < 60:
            t = time.monotonic()
            d = solver.call({"op": "snapshot"})
            times.append((time.monotonic() - t) * 1000)
            if d["verified"]:
                check(d, 8)
                if first is None:
                    first = time.monotonic() - start
            time.sleep(0.05)
        p95 = statistics.quantiles(times, n=100)[94]
        print(
            dict(
                first_s=first,
                games_60s=d["completed"],
                waves=d["wave"],
                queries=len(times),
                p95_ms=p95,
            )
        )
        assert d["wave"] >= 4 and len(d["opponents"]) == 7 and p95 < 50
        for i in range(3):
            x = req["opponents"][i]["away"]
            x[0][2:4], x[1][2:4] = x[1][2:4], x[0][2:4]
            a = solver.call(req)
            assert (
                not a["verified"]
                and sum(o["verified"] for o in a["opponents"]) == 6 - i
            )
        req["opponents"] = req["opponents"][-1:]
        a = solver.call(req)
        assert a["verified"] and a["positions"] == a["opponents"][0]["positions"]
        print("three consecutive changes and reducing to one opponent OK")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--seven",
        action="store_true",
        help="also run a 60-second seven-opponent stress test",
    )
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        run(Path(temp) / "test.sqlite")
        watch(Path(temp))
        if args.seven:
            seven_opponents(Path(temp) / "seven.sqlite")
