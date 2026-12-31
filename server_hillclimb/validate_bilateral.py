"""Compare the first actually returned layout using paired, unseen seeds and opponents."""
import argparse
import hashlib
import json
import os
import random
import statistics
import subprocess
from pathlib import Path

SCENES = ("yasuo_vs_jhin", "yasuo_vs_jinx", "jhin_vs_vayne", "kayle_vs_jhin", "ahri_vs_vayne")
FIXED_SEED = 999999937
MOVE_SEED = 555777999


def coords(board):
    return [u[2:4] for u in board]


def signature(pos, size):
    cells = tuple(tuple(c) for c in pos)
    if (len(cells) != size or len(set(cells)) != size or
            any(not (0 <= r < 4 and 0 <= c < 7) for r, c in cells)):
        raise ValueError(f"Illegal formation {pos}")
    return cells


def heldout(spec, excluded, count=16):
    """Alternate carry-side moves, cover changes, single swaps and two swaps.
    Generate independently, excluding the union of ALL search boards, not only survivors.
    """
    base = coords(spec["away"])
    n = len(base)
    carry = spec["away_main_carry"]
    front = [i for i, (r, _) in enumerate(base) if r >= 2] or list(range(n))
    seen = set(excluded) | {signature(base, n)}
    rng = random.Random(991337777)
    rows = []
    for step in range(5000):
        p = list(base)
        if step % 4 < 2:
            i = carry if step % 4 == 0 else rng.choice(front)
            to = [rng.randrange(2) + 2 * (step % 4), rng.randrange(7)]
            if to in p:
                p[p.index(to)] = p[i]
            p[i] = to
        else:
            for _ in range(1 + step % 2):
                i, j = rng.sample(range(n), 2)
                p[i], p[j] = p[j], p[i]
        sig = signature(p, n)
        if sig in seen:
            continue
        seen.add(sig)
        rows.append([u[:2] + cell + u[4:] for u, cell in zip(spec["away"], p)])
        if len(rows) == count:
            return rows
    raise ValueError("not enough distinct held-out boards")


def load_search(path, spec):
    d = json.loads(path.read_text())
    if not d["verified"] or not d["paired_games"] or not d["final_reranked"]:
        raise ValueError(f"No complete final comparison in {path}")
    for key in ("best_pos_list", "best_pos_list_robust", "best_pos_list_fixed"):
        for p in d[key]:
            signature(p, len(spec["home"]))
    tested = {signature(p, len(spec["away"])) for p in d["tested_opponents"]}
    return d, tested


def save(path, data):
    tmp = path.with_suffix(".writing")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=1))
    tmp.replace(path)


def evaluate(args, specfile, pos, boards, seeds, base):
    # Cache only identical engine + spec + complete task inputs. Separate from search.
    digest = hashlib.sha256(args.engine_hash + specfile.read_bytes() +
                            json.dumps([pos, boards, seeds, base]).encode()).hexdigest()
    stem = args.out / "eval" / digest
    out = stem.with_suffix(".json")
    if not out.exists():
        pfile, bfile = stem.with_suffix(".pos"), stem.with_suffix(".boards")
        save(pfile, pos)
        save(bfile, boards)
        cpus = ",".join(map(str, args.cpus))
        subprocess.run(["taskset", "-c", cpus, args.bin, "evalpos", specfile, pfile, bfile,
                        str(seeds), str(base), str(len(args.cpus)), out, cpus], check=True, timeout=1200,
                       env=dict(os.environ, TFT_DATA=str(Path("src/data").resolve()),
                                LD_PRELOAD="/usr/lib/x86_64-linux-gnu/libjemalloc.so.2",
                                MALLOC_CONF="dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always"))
    rows = json.loads(out.read_text())
    if (len(rows) != len(pos) or any(r["i"] != i or len(r["per_board_wr"]) != len(boards)
                                     for i, r in enumerate(rows))):
        raise ValueError(f"Invalid output {out}")
    return [r["per_board_wr"] for r in rows]


def counter_test(args, specfile, spec, pos, choices):
    # The attacker sees each final recommendation. Search 48 alternatives on
    # four seeds, then confirm its strongest reply using independent seeds.
    # Familiar legal moves are intentionally allowed in this stress test.
    attacks = heldout(spec, set(), 48)
    probe = evaluate(args, specfile, pos, attacks, 4, 600000001)
    picks = [min(range(len(row)), key=row.__getitem__) for row in probe]
    replies = sorted(set(picks))
    confirmed = evaluate(args, specfile, pos, [attacks[i] for i in replies], 60, 700000001)
    return {tag: dict(away=coords(attacks[picks[pos.index(p)]]),
                      win=confirmed[pos.index(p)][replies.index(picks[pos.index(p)])])
            for tag, p in choices.items()}


def run(args, sc):
    specfile = Path("specs") / (sc + ".json")
    spec = json.loads(specfile.read_text())
    excluded = set()
    choices = {"default": coords(spec["home"])}
    stats = {}
    for budget in args.budgets:
        d, tested = load_search(args.out / f"{sc}_{budget}.json", spec)
        excluded.update(tested)
        choices[str(budget)] = d["best_pos_list_robust"][0]
        stats[str(budget)] = {k: d[k] for k in ("actual_search_wall_ms", "startup_sec", "threads",
                              "paired_games", "generations", "home_archive_size", "seeds_per_board")}
    # Group the short-run evaluation separately so adding the long-run result reuses it.
    pos = []
    for p in choices.values():
        if p not in pos:
            pos.append(p)
    groups = [pos[:2]] + ([pos[2:]] if len(pos) > 2 else [])
    fx = [row[0] for group in groups for row in evaluate(args, specfile, group, [spec["away"]], 300, FIXED_SEED)]
    report = dict(scene=sc, engine=args.engine_hash.hex(), stats=stats, positions=choices,
                  fixed_seeds=300, fixed_seed_base=FIXED_SEED, excluded_boards=len(excluded),
                  fixed={tag: fx[pos.index(p)] for tag, p in choices.items()})
    save(args.out / f"{sc}_fixed.json", report)
    print(sc, "fixed", report["fixed"], flush=True)
    if args.fixed_only:
        return
    hv = heldout(spec, excluded)
    if any(signature(coords(b), len(spec["away"])) in excluded for b in hv):
        raise AssertionError("training overlap")
    by_board = evaluate(args, specfile, pos, hv, 30, MOVE_SEED)
    report.update(heldout=[coords(b) for b in hv], move_seeds=30, move_seed_base=MOVE_SEED, scores={})
    for name, p in choices.items():
        idx = pos.index(p)
        row = by_board[idx]
        avg = statistics.mean(row)
        report["scores"][name] = dict(fixed=fx[idx], moved=avg, worst_quarter=statistics.mean(sorted(row)[:4]),
                                      weighted=0.35 * fx[idx] + 0.65 * avg, per_board=row)
        print(sc, name, "moved", round(avg, 4), "weighted", round(report["scores"][name]["weighted"], 4), flush=True)
    report["counter"] = counter_test(args, specfile, spec, pos, choices)
    print(sc, "response", {k: v["win"] for k, v in report["counter"].items()}, flush=True)
    save(args.out / f"{sc}_validation.json", report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", type=Path, default=Path("bin/duel_v2"))
    parser.add_argument("--out", type=Path, default=Path("results/duel_v2"))
    parser.add_argument("--budgets", nargs="+", type=int, default=[10, 1000])
    parser.add_argument("--scenes", nargs="+", default=SCENES)
    parser.add_argument("--fixed-only", action="store_true")
    parser.add_argument("--cpus", type=str, default=",".join(map(str, range(16, 192, 2))))
    args = parser.parse_args()
    args.cpus = [int(i) for i in args.cpus.split(",")]
    if not args.cpus or min(args.cpus) < 16 or max(args.cpus) >= 192:
        parser.error("CPUs must be in 16..191")
    args.engine_hash = hashlib.sha256(args.bin.read_bytes()).digest()
    (args.out / "eval").mkdir(parents=True, exist_ok=True)
    for scene in args.scenes:
        run(args, scene)
