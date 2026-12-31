"""Verify archived comparisons, then produce the report and reweightable HTML."""
import argparse
import json
import math
from pathlib import Path
from statistics import mean, pstdev

from compare_strategies import HARD, SCENES, TRIALS, check_result
from validate_bilateral import coords, heldout, signature

ROOT = Path(__file__).resolve().parent
DEFAULT = ROOT / "results_data/matrix_ab"
VERSIONS = ("v1", "v2")
BUDGETS = {"10s": SCENES, "10k": HARD}


def load(out, sc):
    spec = json.loads((ROOT / f"specs/{sc}.json").read_text())
    audit = json.loads((out / f"{sc}_audit.json").read_text())
    assert audit["scene"] == sc and audit["positions"][0] == coords(spec["home"])
    excluded = set()
    seen = set()
    for r in audit["rows"]:
        trial, version, budget = r["trial"], r["version"], r["budget"]
        key = f"{sc}_{budget}_{version}_{trial}"
        assert key == r["key"] and key not in seen
        seen.add(key)
        d = json.loads((out / f"{key}.json").read_text())
        assert d["engine"] == audit["engine"] and d["id"] == key
        assert d["strategy"] == version and d["trial"] == trial
        assert d["threads"] == (64 if budget == "10s" else 128)
        assert d["cpus"] == ",".join(map(str, range(64, 192, 2 if budget == "10s" else 1)))
        check_result(d, spec, budget)
        assert d["best_pos_list"][0] == audit["positions"][r["position"]]
        assert r["paired"] == d["paired_games"] and r["ms"] == d["client_ms"]
        assert r["final"] == d["final_reranked"]
        assert sum(x["boards"]*x["candidates"]*x["seeds"] for x in d["trace"]) == r["paired"]
        excluded.update(signature(p, len(spec["away"])) for p in d["tested_opponents"])
        r["seeds"] = d["seeds_per_board"]
        if version == "v2":
            game = d["game"]
            for k in ("opponent_mix", "opponent_prior"):
                a = game[k]
                assert len(a) == len(d["opponents"]) and min(a) >= 0 and math.isclose(sum(a), 1)
                assert math.isclose(a[0], 0.35)
            assert math.isclose(sum(p["prob"] for p in game["home_mix"]), 1)
            for p in game["home_mix"]:
                signature(p["pos"], len(spec["home"]))
            r["support"] = len(game["home_mix"])
            if r["final"]:
                assert coords(spec["home"]) in d["best_pos_list"]
    assert seen == {f"{sc}_{b}_{v}_{t}" for b, ss in BUDGETS.items() if sc in ss
                    for t in TRIALS for v in VERSIONS}
    assert len(excluded) == audit["excluded"]
    assert [coords(b) for b in heldout(spec, excluded)] == audit["heldout"]
    assert len(audit["positions"]) == len(audit["scores"])
    for score in audit["scores"]:
        values = score["per_board"]
        assert len(values) == 16 and all(0 <= v <= 1 for v in values)
        assert math.isclose(mean(values), score["moved"])
        assert math.isclose(mean(sorted(values)[:4]), score["worst"])
        assert math.isclose(0.35 * score["fixed"] + 0.65 * score["moved"], score["weighted"])
    audit["name"] = "对".join(spec[k].split()[-1] for k in ("home_name", "away_name"))
    return audit


def summarize(audits, budget):
    rows = []
    for sc in BUDGETS[budget]:
        a = audits[sc]
        row = {"name": a["name"], "default": a["scores"][0]}
        for v in VERSIONS:
            runs = [r for r in a["rows"] if r["version"] == v and r["budget"] == budget]
            runs.sort(key=lambda x: x["trial"])
            assert [r["trial"] for r in runs] == list(TRIALS)
            scores = [a["scores"][r["position"]] for r in runs]
            entry = {key: mean(s[key] for s in scores) for key in ("fixed", "moved", "weighted", "worst")}
            entry.update(low=min(s["weighted"] for s in scores), sd=pstdev(s["weighted"] for s in scores),
                         ms=max(r["ms"] for r in runs), paired=mean(r["paired"] for r in runs),
                         seeds=mean(r["seeds"] for r in runs), complete=sum(r["final"] for r in runs),
                         scores=[[s["fixed"], s["moved"]] for s in scores])
            row[v] = entry
        rows.append(row)
    totals = {}
    for v in ("default", *VERSIONS):
        totals[v] = {key: mean(r[v][key] for r in rows)
                     for key in ("fixed", "moved", "weighted", "worst")}
        if v != "default":
            totals[v].update({k: mean(r[v][k] for r in rows) for k in ("low", "sd", "paired", "seeds")})
            totals[v]["max_ms"] = max(r[v]["ms"] for r in rows)
            totals[v]["complete"] = sum(r[v]["complete"] for r in rows)
    return {"rows": rows, "means": totals}


def decision(data):
    tests = {}
    for budget, summary in data.items():
        m = summary["means"]
        for k in (("weighted", "low", "moved") if budget == "10s" else ("weighted", "low")):
            tests[f"{budget}_{k}"] = m["v2"][k] > m["v1"][k]
    tests["within_time"] = all(data["10s"]["means"][v]["max_ms"] <= 10000 for v in VERSIONS)
    return tests


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("path", type=Path, nargs="?", default=DEFAULT)
    out = parser.parse_args().path
    audits = {sc: load(out, sc) for sc in SCENES}
    assert len({a["engine"] for a in audits.values()}) == 1
    data = {b: summarize(audits, b) for b in BUDGETS}
    tests = decision(data)
    for b, summary in data.items():
        print(b, json.dumps(summary["means"], ensure_ascii=False))
        for row in summary["rows"]:
            print(row["name"], *(f'{row[v]["weighted"]:.1%}' for v in ("default", *VERSIONS)))
    print(tests)
    payload = {"data": data, "tests": tests}
    (out / "summary.json").write_text(json.dumps(payload, ensure_ascii=False, indent=1))
    template = (ROOT / "policy_report.html.in").read_text()
    (out / "双边策略对照.html").write_text(template.replace("/*PAYLOAD*/", json.dumps(
        payload, ensure_ascii=False, separators=(",", ":")).replace("<", r"\u003c")))


if __name__ == "__main__":
    main()
