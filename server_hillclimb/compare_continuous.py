"""Budget-matched rolling replay. Lock the recommendation before independent evaluation."""

import argparse, copy, hashlib, json, subprocess, tempfile, time
from pathlib import Path
import continuous as api
from validate_bilateral import heldout, coords, signature

ROOT = api.ROOT
SCENES = [
    "yasuo_vs_jhin",
    "yasuo_vs_jinx",
    "kayle_vs_jhin",
    "jhin_vs_jinx",
    "yasuo_vs_vayne",
]


def replay(binary, clock, coarse):
    api.BIN = binary
    out = {}
    with api.Solver(":memory:") as s:
        for scene in SCENES:
            f = ROOT / "specs" / f"{scene}.json"
            req = api.from_specs([f])
            alt = copy.deepcopy(req)
            for u in alt["opponents"][0]["away"]:
                u[3] = 6 - u[3]
            s.call({"op": "reset"})
            while s.call({"op": "snapshot"})["in_flight"]:
                time.sleep(0.01)
            t = time.monotonic()
            for offset, x in [(0, req), (4, alt), (7, req)]:
                time.sleep(max(0, t + offset - time.monotonic()))
                command = dict(x)
                if clock:
                    command["remaining_ms"] = (10 - offset) * 1000
                if coarse is not None:
                    command["coarse"] = coarse
                s.call(command)
            time.sleep(max(0, t + 10 - time.monotonic()))
            d = s.call({"op": "pause"})
            ms = round((time.monotonic() - t) * 1000, 1)
            assert ms < 10050
            out[scene] = dict(
                coarse_games=d.get("coarse_games", 0),
                ms=ms,
                positions=d["positions"],
                verified=d["verified"],
                games=d["completed"] - sum(a.get("charged", 0) for a in out.values()),
            )
            while (end := s.call({"op": "snapshot"}))["in_flight"]:
                time.sleep(0.01)
            out[scene]["charged"] = end["completed"] - sum(
                a.get("charged", 0) for a in out.values()
            )
            print(scene, out[scene], flush=True)
    return dict(
        coarse=coarse,
        clock=clock,
        sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
        rows=out,
    )


def evaluate(files, binary):
    runs = [json.loads(p.read_text()) for p in files]
    for scene in SCENES:
        f = ROOT / "specs" / f"{scene}.json"
        spec = json.loads(f.read_text())
        rows = [r["rows"][scene] for r in runs]
        positions = [coords(spec["home"])]
        for r in rows:
            if r["positions"] not in positions:
                positions.append(r["positions"])
        # Hold out fresh seeds in both arms. Sample opponent perturbations independently.
        mirror = [(u[2], 6 - u[3]) for u in spec["away"]]
        boards = [spec["away"]] + heldout(spec, {signature(mirror, len(mirror))}, 8)
        with tempfile.TemporaryDirectory() as tmp:
            pos, away, out = [Path(tmp) / x for x in ("p", "a", "o")]
            pos.write_text(json.dumps(positions))
            away.write_text(json.dumps(boards))
            subprocess.run(
                [binary, "evalpos", f, pos, away, "8", "901771113", "8", out, ""],
                check=True,
                timeout=180,
            )
            data = json.loads(out.read_text())
        for row in rows:
            w = data[positions.index(row["positions"])]["per_board_wr"]
            row.update(heldout=w, score=0.35 * w[0] + 0.65 * sum(w[1:]) / 8)
        print(scene, [round(r["score"], 4) for r in rows], flush=True)
    for p, r in zip(files, runs):
        r["mean"] = sum(row["score"] for row in r["rows"].values()) / len(SCENES)
        p.write_text(json.dumps(r, indent=1) + "\n")
        print(p, r["mean"])


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", type=Path, default=api.BIN)
    ap.add_argument("--coarse", action=argparse.BooleanOptionalAction, default=None)
    ap.add_argument("--clock", action="store_true")
    ap.add_argument("--eval", action="store_true")
    ap.add_argument("files", type=Path, nargs="+")
    args = ap.parse_args()
    if args.eval:
        evaluate(args.files, args.bin.resolve())
    else:
        args.files[0].write_text(
            json.dumps(replay(args.bin.resolve(), args.clock, args.coarse), indent=1)
            + "\n"
        )
