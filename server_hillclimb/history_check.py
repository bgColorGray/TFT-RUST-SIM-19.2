"""Compare unoptimized reconstructions with observed placements on separate finals."""

import gzip
import hashlib
import json
import subprocess
from replay_quality import BIN, ROOT, OUT, SOURCE, historical


def main():
    rows = []
    cases = historical(112)[12:]
    with gzip.open(SOURCE) as stream:
        champions = {
            g["id"]: next(p for p in g["players"] if p["placement"] == 1)
            for g in map(json.loads, stream)
        }
    with subprocess.Popen(
        [BIN, "serve", ROOT / "specs/yasuo_vs_jhin.json", "8", ""],
        stdin=-1,
        stdout=-1,
        text=True,
    ) as proc:
        assert json.loads(proc.stdout.readline())["ready"]
        for i, (label, events) in enumerate(cases):
            req = events[0][0][1]
            a = req["spec"]
            b = req["opponents"][0]
            x = [a["home"], a["home_level"], a["home_gold"]]
            y = [b["away"], b["away_level"], b["away_gold"]]
            if i % 2:
                x, y = y, x

            assert [[k, star, items] for k, star, _, _, items in x[0]] == champions[
                label
            ]["units"]

            def play(home, away):
                spec = dict(
                    home=home[0],
                    home_level=home[1],
                    home_gold=home[2],
                    away=away[0],
                    away_level=away[1],
                    away_gold=away[2],
                    stage=6,
                    round=2,
                )
                print(
                    json.dumps(
                        dict(
                            op="eval",
                            spec=spec,
                            seeds=8,
                            seed_base=800000000 + i * 2000000,
                        )
                    ),
                    file=proc.stdin,
                    flush=True,
                )
                return json.loads(proc.stdout.readline())["win"]

            win = play(x, y)
            reverse = play(y, x)
            rows.append(
                dict(
                    id=label,
                    winner_home=win,
                    runner_up_home=reverse,
                    score=(win + 1 - reverse) / 2,
                )
            )
            if len(rows) % 10 == 0:
                print(len(rows), flush=True)
        proc.stdin.close()
        assert proc.wait() == 0
    result = dict(
        binary=hashlib.sha256(BIN.read_bytes()).hexdigest(),
        source_sha256=hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
        rows=rows,
    )
    (OUT / "history_check.json").write_text(json.dumps(result, indent=1) + "\n")
    print(
        sum(r["score"] > 0.5 for r in rows),
        sum(r["score"] == 0.5 for r in rows),
        sum(r["score"] for r in rows) / len(rows),
    )


if __name__ == "__main__":
    main()
