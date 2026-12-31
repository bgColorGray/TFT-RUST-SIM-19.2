#!/usr/bin/env python3
"""Minimal persistent client for `hybrid serve` (Route C+D funnel hill climbing).

Usage (on the machine where hybrid was built):
  FAST_DATA=/path/to/fast_data.json TFT_DATA=/opt/jcc-sim/data python3 funnel_climb_client.py \
      --bin /root/fast_battle/bin/hybrid --spec /path/to/spec.json --budget 2.0 --cpus 0-15 --threads 8

Protocol (one JSON object per line on stdin -> one JSON object per line on stdout):
  request:  {"id": str, "home": [[name, star, r, c, [items]], ...], "away": [...],
             "home_level": 8, "away_level": 9, "stage": 4, "round": 2,
             "candidates": [[cell0, cell1, ...], ...],   # cell = row*7 + col in 0..55 (home half 0..27)
             "mode": "coarse" | "funnel" | "exact",
             "exact_topk": 8, "exact_seeds": 8, "coarse_seeds": 8, "seed_base": 12345}
  response: {"id": str, "ms": float, "n_candidates": int,
             "results": [{"pos": [...], "win": w, "win_draw": wd, "margin": m, "score": s, "verified": bool}, ...]}
"""
import argparse
import json
import math
import os
import random
import subprocess
import time


class HybridServer:
    def __init__(self, bin_path, threads=8, cpus="0-15", env=None):
        cmd = ["taskset", "-c", cpus, bin_path, "serve", str(threads), cpus]
        self.p = subprocess.Popen(
            cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, bufsize=1, env=env or os.environ.copy(),
        )
        self._id = 0

    def query(self, payload, timeout_s=30.0):
        self._id += 1
        payload = dict(payload, id=f"req_{self._id}")
        self.p.stdin.write(json.dumps(payload) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError(f"hybrid server closed stdout; rc={self.p.poll()}")
        return json.loads(line)

    def close(self):
        if self.p.stdin:
            self.p.stdin.close()
        self.p.wait(timeout=15)


def mutate(pos, rng):
    p = list(pos)
    n = len(p)
    kind = rng.randrange(3)
    if kind == 0:  # single unit to random neighbor cell on home half (0..27)
        i = rng.randrange(n)
        r, c = divmod(p[i], 7)
        nb = []
        for dr, dc in ((-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (-1, 1), (1, -1), (1, 1)):
            nr, nc = r + dr, c + dc
            if 0 <= nr < 4 and 0 <= nc < 7 and (nr * 7 + nc) not in p:
                nb.append(nr * 7 + nc)
        if nb:
            p[i] = rng.choice(nb)
    elif kind == 1:  # swap two units
        i, j = rng.sample(range(n), 2) if n >= 2 else (0, 0)
        p[i], p[j] = p[j], p[i]
    else:  # random reposition
        i = rng.randrange(n)
        free = [c for c in range(28) if c not in p]
        if free:
            p[i] = rng.choice(free)
    return p


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--spec", required=True)
    ap.add_argument("--budget", type=float, default=2.0, help="coarse+funnel search wall seconds")
    ap.add_argument("--threads", type=int, default=8)
    ap.add_argument("--cpus", default="0-15")
    ap.add_argument("--topk", type=int, default=8)
    ap.add_argument("--val-seeds", type=int, default=32, help="independent holdout seeds for fight_full verification")
    args = ap.parse_args()

    sp = json.load(open(args.spec))
    home = sp["home"]
    away = sp["away"]
    hl = sp.get("home_level", 8)
    al = sp.get("away_level", 8)
    stage = sp.get("stage", 4)
    rnd = sp.get("round", 2)

    def pos_of(board):
        out = []
        for u in board:
            if len(u) >= 4 and isinstance(u[2], int) and isinstance(u[3], int):
                out.append(int(u[2]) * 7 + int(u[3]))
            elif len(u) == 3 and isinstance(u[2], int):
                out.append(int(u[2]))
        return out[:len(home)]

    base_pos = pos_of(home)
    if len(base_pos) != len(home):
        base_pos = [i for i in range(len(home))]

    srv = HybridServer(args.bin, args.threads, args.cpus)
    try:
        # Trigger one-time EngineFight global table prewarm BEFORE starting the search clock.
        srv.query({
            "home": home, "away": away, "home_level": hl, "away_level": al,
            "stage": stage, "round": rnd, "candidates": [base_pos], "mode": "coarse",
            "coarse_seeds": 2, "seed_base": 999,
        })

        t0 = time.time()
        seed_rng = random.Random(20261231)
        pool = [base_pos]
        for _ in range(63):
            pool.append(mutate(pool[-1] if seed_rng.random() < 0.5 else base_pos, seed_rng))

        coarse_res = srv.query({
            "home": home, "away": away, "home_level": hl, "away_level": al,
            "stage": stage, "round": rnd, "candidates": pool, "mode": "coarse",
            "coarse_seeds": 8, "seed_base": 5_000_000,
        })
        coarse_ms = coarse_res["ms"]
        ranked = sorted(coarse_res["results"], key=lambda r: -r["score"])
        cur_best = ranked[0]["pos"]
        verified_pool = []
        round_no = 0
        while round_no < 4 and (round_no == 0 or time.time() - t0 < args.budget):
            round_no += 1
            cset = {tuple(r["pos"]) for r in ranked[:args.topk * 3]}
            cset.add(tuple(cur_best))
            for _ in range(24):
                cset.add(tuple(mutate(cur_best if seed_rng.random() < 0.7 else base_pos, seed_rng)))
            cand = [list(c) for c in cset]
            resp = srv.query({
                "home": home, "away": away, "home_level": hl, "away_level": al,
                "stage": stage, "round": rnd, "candidates": cand, "mode": "funnel",
                "exact_topk": min(args.topk, len(cand)), "exact_seeds": 8, "coarse_seeds": 8,
                "seed_base": 5_000_000 + round_no * 100_003,
            })
            vr = [r for r in resp["results"] if r.get("verified")]
            vr.sort(key=lambda r: -r["score"])
            for r in vr:
                verified_pool.append(r)
            if vr:
                cur_best = vr[0]["pos"]
            ranked = sorted(resp["results"], key=lambda r: -r["score"])[:args.topk] + ranked[:args.topk]

        uniq = {}
        for r in verified_pool:
            k = tuple(r["pos"])
            if k not in uniq or r["score"] > uniq[k]["score"]:
                uniq[k] = r
        elites = sorted(uniq.values(), key=lambda r: -r["score"])[:args.topk]
        check_cands = [base_pos] + [e["pos"] for e in elites]
        holdout = srv.query({
            "home": home, "away": away, "home_level": hl, "away_level": al,
            "stage": stage, "round": rnd, "candidates": check_cands, "mode": "exact",
            "exact_topk": len(check_cands), "exact_seeds": args.val_seeds, "seed_base": 99_000_000,
        })["results"]
        pick_holdout = max(holdout[1:], key=lambda r: r["win"]) if len(holdout) > 1 else None
        print(json.dumps({
            "search_wall_s": round(time.time() - t0, 3),
            "rounds_done": round_no,
            "coarse_first_pass_ms": round(coarse_ms, 1),
            "n_distinct_verified": len(uniq),
            "base_holdout_win": round(holdout[0]["win"], 4),
            "base_holdout_margin": round(holdout[0]["margin"], 4),
            "best_verified_pick_holdout_win": round(pick_holdout["win"], 4) if pick_holdout else None,
            "best_verified_pick_holdout_margin": round(pick_holdout["margin"], 4) if pick_holdout else None,
            "best_verified_pick_pos": pick_holdout["pos"] if pick_holdout else None,
        }, ensure_ascii=False, indent=2))
    finally:
        srv.close()


if __name__ == "__main__":
    main()
