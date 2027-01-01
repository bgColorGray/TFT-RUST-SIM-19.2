"""Paired time-budget tests. No access to held-out outcomes before lock."""

import argparse
import copy
import hashlib
import json
import subprocess
import tempfile
import time
from pathlib import Path
from continuous import BIN, ROOT, Solver, demo, from_specs
from check_continuous import wait

OUT = ROOT / "results_data/continuous"


def series(i):
    req = demo()
    req["spec"] = from_specs(
        [
            ROOT
            / "specs"
            / (
                ["yasuo_vs_jhin", "ahri_vs_jhin", "jhin_vs_jinx", "yasuo_vs_vayne"][i]
                + ".json"
            )
        ]
    )["spec"]
    h = req["spec"]
    full = copy.deepcopy(h)
    a, b, c = req["opponents"]
    for o, key in zip([a, b, c], "abc"):
        o.pop("weight")
        o["id"] = key
    for j in range(3):
        if j == 0:
            h.update(
                home=copy.deepcopy(full["home"][:7]),
                home_level=7,
                tank_idx=[k for k in full["tank_idx"] if k < 7],
                home_meta=full["home_meta"][:7],
            )
            h["home"][0][1] = 1
            req["last_met"] = []
        elif j == 1:
            h.update(full)
            h["home"][0][1] = 1
            # Only the fourth sequence combines a star upgrade with a second item change.
            if i == 3:
                h["home"][0][1] = 2
                b["away"][0][4][2] = "DA_Crownguard"
            a["away"][1][4][0] = "DA_GiantSlayer"
            req["last_met"] = [["@home", "a", 1], ["b", "c", 1]]
        else:
            req["opponents"].remove(c)
            req["last_met"] = [["@home", "a", 2], ["@home", "b", 1]]
        h.update(stage=4, round=j + 1)
        initial = copy.deepcopy(req)
        for o in [a, b]:
            for u in o["away"]:
                u[3] = 6 - u[3]
            if o is a:
                early = copy.deepcopy(req)
        yield [(0, initial), (3, early), (8.5, copy.deepcopy(req))]


def run(group, cases, arms, resume=False):
    path = OUT / (group + ".json")
    result = dict(binary=hashlib.sha256(BIN.read_bytes()).hexdigest(), rows=[])
    if resume:
        prior = json.loads(path.read_text())
        assert prior["binary"] == result["binary"]
        result = prior
    if group == "history":
        digest = hashlib.sha256(SOURCE.read_bytes()).hexdigest()
        assert result.setdefault("source_sha256", digest) == digest
    for i, (label, rounds) in enumerate(cases):
        if resume and any(r["case"] == label for r in result["rows"]):
            continue
        rows = [dict(case=label, turn=j, arms={}) for j in range(len(rounds))]
        for arm in arms if i % 2 == 0 else arms[::-1]:
            with Solver(":memory:") as s:
                last = fast = 0
                for events, row in zip(rounds, rows):
                    if arm == "cold":
                        s.call({"op": "reset"})
                        fast = 0
                    t = time.monotonic()
                    times = []

                    def observe_until(offset):
                        while (left := t + offset - time.monotonic()) > 0:
                            time.sleep(min(0.2, left))
                            if left > 0.21:
                                tick = time.monotonic()
                                s.call({"op": "snapshot"})
                                times.append((time.monotonic() - tick) * 1000)

                    for offset, req in events:
                        observe_until(offset)
                        d = s.call(
                            dict(
                                req,
                                remaining_ms=int(1000 * (10 - offset)),
                                coarse=arm == "on",
                            )
                        )
                        if offset == 0:
                            transfer = d["transferred_layouts"]
                            assert d["history_samples"] == 0
                    observe_until(10)
                    d = s.call({"op": "pause"})
                    ms = round((time.monotonic() - t) * 1000, 2)
                    p = d["positions"]
                    assert d["verified"] and ms < 10050 and d["threads"] <= 8, d
                    assert len(p) == len(set(map(tuple, p))) == len(req["spec"]["home"])
                    assert all(0 <= r < 4 and 0 <= c < 7 for r, c in p)
                    end = wait(s, lambda x: not x["in_flight"])
                    row["arms"][arm] = dict(
                        positions=p,
                        ms=ms,
                        p95=round(sorted(times)[int(0.95 * len(times))], 3),
                        games=d["completed"] - last,
                        charged=end["completed"] - last,
                        fast=d["coarse_games"] - fast,
                        transfer=transfer,
                        weights={o["id"]: o["weight"] for o in d["opponents"]},
                    )
                    fast = d["coarse_games"]
                    last = end["completed"]
                    print(label, arm, row["turn"], last, fast, flush=True)
        result["rows"].extend(rows)
        path.write_text(json.dumps(result, indent=1, ensure_ascii=False) + "\n")


def synthetic():
    return [(i, list(series(i))) for i in range(4)]


def play(spec, unique, boards, seed):
    with tempfile.TemporaryDirectory() as tmp:
        f, p, a, out = [Path(tmp) / x for x in "fpao"]
        for dest, data in [(f, spec), (p, unique), (a, boards)]:
            dest.write_text(json.dumps(data))
        subprocess.run(
            [BIN, "evalpos", f, p, a, "8", str(seed), "8", out, ""],
            check=True,
            timeout=120,
        )
        data = json.loads(out.read_text())
    return data


def evaluate(group, cases):
    cache = {}
    path = OUT / (group + ".json")
    result = json.loads(path.read_text())
    assert result["binary"] == hashlib.sha256(BIN.read_bytes()).hexdigest()
    if group == "history":
        assert (
            result["source_sha256"] == hashlib.sha256(SOURCE.read_bytes()).hexdigest()
        )
    cases = dict(cases)
    assert len(result["rows"]) == sum(map(len, cases.values()))
    for idx, row in enumerate(result["rows"]):
        req = cases[row["case"]][row["turn"]][-1][1]
        arms = row["arms"]
        weights = arms["off"]["weights"]
        assert all(x["weights"] == weights for x in arms.values())
        pos = {"base": [u[2:4] for u in req["spec"]["home"]]}
        pos.update({k: v["positions"] for k, v in arms.items()})
        unique = []
        for p in pos.values():
            if p not in unique:
                unique.append(p)
        if group == "duel_repeat":
            for name in ["p15", "p2"]:
                pos[name] = json.loads((OUT / (name + ".json")).read_text())["rows"][
                    "yasuo_vs_jhin"
                ]["positions"]
                if pos[name] not in unique:
                    unique.append(pos[name])
        row["scores"] = {k: 0 for k in pos}
        row["detail"] = {}
        for j, o in enumerate(req["opponents"]):
            spec = dict(
                req["spec"], **{k: v for k, v in o.items() if k.startswith("away")}
            )
            boards = [o["away"]]
            if group == "history":
                mirror = copy.deepcopy(o["away"])
                for u in mirror:
                    u[3] = 6 - u[3]
                boards.append(mirror)
            if group == "duel_repeat":
                from validate_bilateral import heldout, signature

                mirror = [(u[2], 6 - u[3]) for u in o["away"]]
                boards += heldout(spec, {signature(mirror, len(mirror))}, 8)
            seed = 500000000 + idx * 10000000 + j * 2000000
            if group == "duel_repeat":
                seed = 700000000
            assert all((seed + s * 209458 - 1000003) % 7919 for s in range(8))
            saved = cache.setdefault(json.dumps([spec, boards, seed]), {})
            missing = [p for p in unique if tuple(map(tuple, p)) not in saved]
            if missing:
                outcomes = play(spec, missing, boards, seed)
                for p, data in zip(missing, outcomes):
                    saved[tuple(map(tuple, p))] = data["per_board_wr"]
            scores = {k: saved[tuple(map(tuple, p))] for k, p in pos.items()}
            row["detail"][o["id"]] = scores
            for k, w in scores.items():
                row["scores"][k] += weights[o["id"]] * (
                    0.35 * w[0] + 0.65 * sum(w[1:]) / 8
                    if group == "duel_repeat"
                    else sum(w) / len(w)
                )
        print(row["case"], row["turn"], row["scores"], flush=True)
        path.write_text(json.dumps(result, indent=1, ensure_ascii=False) + "\n")


def duel():
    req = from_specs([ROOT / "specs/yasuo_vs_jhin.json"])
    alt = copy.deepcopy(req)
    for u in alt["opponents"][0]["away"]:
        u[3] = 6 - u[3]
    return [(i, [[(0, req), (4, alt), (7, req)]]) for i in range(4)]


META = ROOT.parent / "third_party/jcc-meta-data/data/s19"
SOURCE = META / "riot/matches.jsonl.gz"


def historical(count=12):
    import gzip

    ids = json.loads((ROOT.parent / "gwen_win/engine_ids.json").read_text())
    ranges = {
        u["key"]: u["stats"]["range"] or 1
        for u in json.loads((META / "champions.json").read_text())
    }

    def make(player):
        units = player["units"]
        if not 7 <= len(units) <= 10 or player["gold_left"] < 0:
            return
        if not all(
            k in ids["units"]
            and k in ranges
            and 1 <= star <= 4
            and all(x in ids["items"] for x in items)
            for k, star, items in units
        ):
            return
        board = []
        occupied = set()
        for k, star, items in units:
            rows = [3, 2, 1, 0] if ranges[k] < 3 else [0, 1, 2, 3]
            col = [3, 2, 4, 1, 5, 0, 6] if ranges[k] < 3 else [0, 6, 1, 5, 2, 4, 3]
            cell = next((r, c) for r in rows for c in col if (r, c) not in occupied)
            occupied.add(cell)
            board.append([k, star, *cell, items])
        return board

    with gzip.open(SOURCE) as f:
        games = sorted(
            (json.loads(l) for l in f),
            key=lambda g: hashlib.sha256(g["id"].encode()).digest(),
        )
    selected = []
    for game in games:
        a, b, c = sorted(game["players"], key=lambda p: p["placement"])[:3]
        if a["last_round"] != b["last_round"] or c["last_round"] >= b["last_round"]:
            continue
        if len(selected) % 2:
            a, b = b, a
        home, away = make(a), make(b)
        if not home or not away:
            continue
        h = dict(
            home=home,
            home_level=a["level"],
            home_gold=a["gold_left"],
            stage=6,
            round=2,
            scenario_only=True,
            home_meta=[dict(range=ranges[u[0]]) for u in home],
            carry_idx=[
                max(
                    range(len(home)),
                    key=lambda i: (len(home[i][4]), ranges[home[i][0]]),
                )
            ],
        )
        o = dict(
            id="final",
            away=away,
            away_level=b["level"],
            away_gold=b["gold_left"],
            away_meta=[dict(range=ranges[u[0]]) for u in away],
        )
        selected.append((game["id"], [[(0, dict(op="update", spec=h, opponents=[o]))]]))
        if len(selected) == count:
            return selected
    raise ValueError("insufficient eligible finals")


def summary(group):
    rows = json.loads((OUT / (group + ".json")).read_text())["rows"]
    print(group, len(rows))
    for k in rows[0]["scores"]:
        scores = [r["scores"][k] for r in rows]
        delta = [round(v - r["scores"]["off"], 8) for v, r in zip(scores, rows)]
        print(
            k,
            sum(scores) / len(scores),
            sum(d > 0 for d in delta),
            sum(d < 0 for d in delta),
        )
    arms = [a for row in rows for a in row["arms"].values()]
    print(
        "worst p95",
        max(a["p95"] for a in arms),
        "exact",
        sum(a["charged"] for a in arms),
        "fast",
        sum(a["fast"] for a in arms),
    )
    assert all(a["p95"] < 50 for a in arms)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("group", choices=["series", "history", "duel_repeat"])
    parser.add_argument(
        "mode", nargs="?", default="run", choices=["run", "resume", "score", "summary"]
    )
    args = parser.parse_args()
    group = args.group
    if args.mode == "summary":
        summary(group)
        raise SystemExit
    cases = {"series": synthetic, "history": historical, "duel_repeat": duel}[group]()
    if args.mode != "score":
        run(
            group,
            cases,
            ["off", "on", "cold"] if group == "series" else ["off", "on"],
            resume=args.mode == "resume",
        )
    evaluate(group, cases)
    summary(group)
