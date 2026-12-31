"""Paired resident search benchmark on the project's dedicated EPYC.
Run from /root/sim_hc. Search results are immutable per run directory.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess

from check_resident import send
from validate_bilateral import coords, evaluate, heldout, save, signature

HARD = ('yasuo_vs_jhin', 'yasuo_vs_jinx', 'kayle_vs_jhin')
SCENES = HARD + ('jhin_vs_vayne', 'ahri_vs_vayne', 'ahri_vs_jhin', 'jhin_vs_jinx',
                 'vayne_vs_viego', 'yasuo_vs_kayle', 'yasuo_vs_vayne', 'yasuo_vs_viego')
TRIALS = (0, 1, 2)
PHYSICAL = list(range(64, 192, 2))


def check_result(d, spec, budget):
    assert d["verified"] and d["paired_games"] > 0
    assert d["early_stopped_fights"] == 0
    if budget == "10k":
        assert d["paired_games"] == d["games_done"] == 10000 and d["final_reranked"]
    for key in ("best_pos_list", "best_pos_list_robust", "best_pos_list_fixed", "tested_opponents"):
        for p in d[key]:
            signature(p, len(spec["away" if key == "tested_opponents" else "home"]))
    assert d["best_pos_list"][0] == d["best_pos_list_robust"][0]


def search(args):
    cpu = ",".join(map(str, args.cpus))
    hash_id = hashlib.sha256(args.bin.read_bytes()).hexdigest()
    cmd = ["taskset", "-c", cpu, args.bin, "serve", "specs/yasuo_vs_jhin.json", str(len(args.cpus)), cpu]
    env = dict(os.environ, TFT_DATA=str(Path("src/data").resolve()),
               LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
               MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as engine:
        ready = json.loads(engine.stdout.readline())
        assert ready["ready"]
        for sc in args.scenes:
            spec = json.loads(Path(f"specs/{sc}.json").read_text())
            for trial in TRIALS:
                versions = args.versions if trial % 2 == 0 else args.versions[::-1]
                for v in versions:
                    path = args.out / f"{sc}_{args.budget}_{v}_{trial}.json"
                    if path.exists():
                        old = json.loads(path.read_text())
                        assert old["engine"] == hash_id and old["trial"] == trial
                        check_result(old, spec, args.budget)
                        continue
                    limit = {"games": 10000} if args.budget == "10k" else {"seconds": 10}
                    job = dict(spec=spec, id=path.stem, strategy=v, trial=trial, **limit)
                    d = send(engine, **job)
                    assert d.get("id") == job["id"], d.get("error")
                    assert d.get("strategy", "v1") == v
                    check_result(d, spec, args.budget)
                    d.update(engine=hash_id, strategy=v, cpus=cpu, warmup_sec=ready["warmup_sec"])
                    save(path, d)
                    print(path.stem, d["paired_games"], d["client_ms"], d["final_reranked"], flush=True)
        engine.stdin.close()
        assert engine.wait(timeout=30) == 0


def validate(args):
    """One common set of novel boards per matchup, excluding *both* budgets and methods."""
    args.engine_hash = hashlib.sha256(args.bin.read_bytes()).digest()
    (args.out / "eval").mkdir(exist_ok=True)
    for sc in args.scenes:
        specfile = Path("specs") / f"{sc}.json"
        spec = json.loads(specfile.read_text())
        excluded, rows = set(), []
        positions = [coords(spec["home"])]
        for budget in (("10s", "10k") if sc in HARD else ("10s",)):
            for trial in TRIALS:
                for version in ("v1", "v2"):
                    key = f"{sc}_{budget}_{version}_{trial}"
                    d = json.loads((args.out / f"{key}.json").read_text())
                    assert d["engine"] == args.engine_hash.hex() and d["id"] == key
                    check_result(d, spec, budget)
                    excluded.update(signature(p, len(spec["away"])) for p in d["tested_opponents"])
                    p = d["best_pos_list"][0]
                    if p not in positions:
                        positions.append(p)
                    rows.append(dict(key=key, version=version, trial=trial, budget=budget,
                                     position=positions.index(p), ms=d["client_ms"],
                                     paired=d["paired_games"], final=d["final_reranked"]))
        boards = heldout(spec, excluded)
        hv = [coords(b) for b in boards]
        assert not {signature(p, len(spec["away"])) for p in hv} & excluded
        fx = evaluate(args, specfile, positions, [spec["away"]], 96, 335577991)
        moves = evaluate(args, specfile, positions, boards, 12, 113355779)
        scores = []
        for f, m in zip(fx, moves):
            avg = statistics.mean(m)
            scores.append(dict(fixed=f[0], moved=avg, worst=statistics.mean(sorted(m)[:4]),
                               weighted=0.35*f[0]+0.65*avg, per_board=m))
        result = dict(scene=sc, excluded=len(excluded), engine=args.engine_hash.hex(),
                      rows=rows, positions=positions, heldout=hv, scores=scores)
        save(args.out / f"{sc}_audit.json", result)
        print(sc, len(positions), "complete", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["search", "validate"])
    ap.add_argument("--out", type=Path, default=Path("results/matrix_ab"))
    ap.add_argument("--bin", type=Path, default=Path("bin/duel_policy2"))
    ap.add_argument("--budget", choices=["10s","10k"], default="10s")
    ap.add_argument("--versions", nargs="+", choices=["v1","v2"], default=["v1","v2"])
    ap.add_argument("--scenes", nargs="+", choices=SCENES)
    ap.add_argument("--cpus", default=",".join(map(str, PHYSICAL)))
    args = ap.parse_args()
    args.cpus = list(map(int, args.cpus.split(",")))
    assert args.cpus and len(set(args.cpus)) == len(args.cpus)
    assert all(c // 2 * 2 in PHYSICAL for c in args.cpus)
    args.out.mkdir(parents=True, exist_ok=True)
    if not args.scenes:
        args.scenes = SCENES if args.budget == "10s" else HARD
    if args.mode == "search":
        search(args)
    else:
        validate(args)


if __name__ == "__main__":
    main()
