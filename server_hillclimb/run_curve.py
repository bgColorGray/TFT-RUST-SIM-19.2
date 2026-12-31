"""Run count-limited and timed resident trajectories, then score locked first picks."""
import argparse
import hashlib
import json
import os
from pathlib import Path
from statistics import mean
import subprocess

from check_resident import send
from compare_strategies import HARD, TRIALS
from validate_bilateral import coords, evaluate, heldout, save, signature

CAPS = (100, 250, 500, 1000, 2000, 5000, 10000)
SCENES = ("seven_synthetic",) + HARD
FIXED_SEED = 15485863
MOVE_SEED = 32452843


def make_scenario(source, meta):
    # Explicit assumptions for a symmetric diagnostic only. Do not change the observations.
    loadout = [[], [], ["DA_GargoyleStoneplate"], ["DA_JeweledGauntlet", "DA_ArchangelsStaff"],
               [], ["DA_Bloodthirster"], ["DA_Bloodthirster", "DA_TitansResolve"]]
    assert len(source["home"]) == len(loadout) == 7
    board = []
    for unit, items in zip(source["home"], loadout):
        assert set(unit[4] or []) <= set(items)
        board.append(unit[:4] + [items])
    spec = dict(stage=4, round=2, name="seven_synthetic", home_name="七人假设", away_name="镜像",
                scenario_only=True, carry_idx=[3, 6], tank_idx=[2, 4], away_main_carry=3)
    for side in ("home", "away"):
        spec.update({side: board, side+"_level": 7, side+"_gold": 50, side+"_health": 100,
                     side+"_items_complete": [True]*7, side+"_augments": ["DA_GroupHugII"],
                     side+"_charms": [], side+"_meta": [meta[u[0]] for u in board]})
    return spec


def key(sc, mode, version, trial):
    return f"{sc}_{mode}_{version}_{trial}"


def check(d, spec, timed):
    assert d["verified"] and d["early_stopped_fights"] == 0
    assert d["total_games"] == d["explore_games"] + d["select_games"]
    assert d["paired_games"] <= d["games_done"] <= d["total_games"] <= 10000
    assert d["extra_response_games"] == 0
    assert sum(t["charged"] for t in d["trace"]) == d["total_games"]
    assert sum(t["paired"] for t in d["trace"]) == d["paired_games"]
    assert len(d["trace"]) == d["waves"]
    assert [c["total_games"] for c in d["checkpoints"]] == list(CAPS[:len(d["checkpoints"])])
    if not timed:
        assert d["completed_budget"] and d["paired_games"] == 10000
        assert len(d["checkpoints"]) == len(CAPS)
    for c in d["checkpoints"]:
        signature(c["best"], len(spec["home"]))
        assert c["total_games"] == c["paired_games"] == c["explore_games"] + c["select_games"]
        assert c["total_games"] == sum(t["paired"] for t in d["trace"][:c["waves"]])
    assert d["best_pos_list"][0] == d["checkpoints"][-1]["best"]


def search(args, timed, pace=False):
    mode = "paced" if pace else ("timed" if timed else "curve")
    cpus = list(range(64, 192, 2 if timed else 1))
    cpu = ",".join(map(str, cpus))
    cmd = ["taskset", "-c", cpu, args.bin, "serve", "specs/yasuo_vs_jhin.json", str(len(cpus)), cpu]
    env = dict(os.environ, TFT_DATA=str(Path("src/data").resolve()),
               LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
               MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always")
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as p:
        ready = json.loads(p.stdout.readline())
        assert ready["warmup_games"] == len(cpus)+1
        print("warmup", mode, ready, flush=True)
        for sc in SCENES:
            spec = json.loads(Path(f"specs/{sc}.json").read_text())
            for trial in TRIALS:
                for v in (("v1", "v2") if trial % 2 == 0 else ("v2", "v1")):
                    tag = key(sc, mode, v, trial)
                    path = args.out / (tag + ".json")
                    if path.exists():
                        old = json.loads(path.read_text())
                        assert old["engine"] == args.engine_hash.hex() and old["spec"] == spec
                        check(old, spec, timed)
                        continue
                    opts = {"seconds": 10, "pace": pace} if timed else {}
                    d = send(p, op="curve", id=tag, games=10000, strategy=v, trial=trial, spec=spec, **opts)
                    assert d.get("id") == tag, d.get("error")
                    d.update(engine=args.engine_hash.hex(), spec=spec, cpus=cpu)
                    check(d, spec, timed)
                    save(path, d)
                    print(tag, d["total_games"], d["paired_games"], d["checkpoints"][-1]["total_games"],
                          d["client_ms"], flush=True)
        p.stdin.close()
        assert p.wait(timeout=30) == 0


def audit(args, sc):
    specfile = Path(f"specs/{sc}.json")
    spec = json.loads(specfile.read_text())
    excluded = set()
    choices = []
    pool = [coords(spec["home"])]
    for mode in ("curve", "timed"):
        for v in ("v1", "v2"):
            for t in TRIALS:
                tag = key(sc, mode, v, t)
                d = json.loads((args.out/(tag+".json")).read_text())
                assert d["id"] == tag and d["spec"] == spec and d["engine"] == args.engine_hash.hex()
                check(d, spec, mode == "timed")
                excluded.update(signature(p, len(spec["away"])) for p in d["tested_opponents"])
                for c in d["checkpoints"] if mode == "curve" else d["checkpoints"][-1:]:
                    if c["best"] not in pool:
                        pool.append(c["best"])
                    costs = d if mode == "timed" else c
                    choices.append(dict(tag=tag, v=v, trial=t, budget="10s" if mode == "timed" else c["total_games"],
                                        position=pool.index(c["best"]), charged=costs["total_games"],
                                        paired=costs["paired_games"], chosen_at=c["total_games"],
                                        waves=costs["waves"], ms=d["client_ms"] if mode=="timed" else c["ms"]))
    boards = heldout(spec, excluded)
    assert not {signature(coords(b),len(spec["away"])) for b in boards} & excluded
    fx = evaluate(args, specfile, pool, [spec["away"]], 96, FIXED_SEED)
    mv = evaluate(args, specfile, pool, boards, 12, MOVE_SEED)
    scores = [dict(fixed=f[0], moved=mean(m), worst=mean(sorted(m)[:4]),
                   score=.35*f[0]+.65*mean(m), per_board=m) for f,m in zip(fx,mv)]
    save(args.out / f"{sc}_audit.json", dict(engine=args.engine_hash.hex(), scene=sc,
         heldout=[coords(b) for b in boards], positions=pool, scores=scores, choices=choices,
         validation_games=len(pool)*(96+16*12), excluded=len(excluded)))
    print("audited",sc,len(pool),flush=True)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", type=Path, default=Path("bin/duel_pace"))
    ap.add_argument("--out", type=Path, default=Path("results/count_first"))
    ap.add_argument("--pace-only", action="store_true")
    args = ap.parse_args()
    args.engine_hash = hashlib.sha256(args.bin.read_bytes()).digest()
    args.cpus=list(range(64,192))
    (args.out/"eval").mkdir(parents=True,exist_ok=True)
    if args.pace_only:
        search(args, True, pace=True)
    else:
        search(args,True)
        search(args,False)
        for scene in SCENES:
            audit(args,scene)
    print("ALL COMPLETE")
