"""Offline checks on the locked experiments. No simulator or network needed."""

import gzip
import json
import unittest
from replay_quality import OUT, SOURCE, historical, synthetic


class Replay(unittest.TestCase):
    def test_series(self):
        for i, rounds in synthetic():
            first, second, third = [r[0][1] for r in rounds]
            self.assertEqual([len(r[0][1]["opponents"]) for r in rounds], [3, 3, 2])
            self.assertEqual(len(first["spec"]["home"]), 7)
            self.assertGreater(len(second["spec"]["home"]), 7)
            self.assertNotEqual(
                first["opponents"][0]["away"][1][4],
                second["opponents"][0]["away"][1][4],
            )
            if i == 3:
                self.assertEqual(
                    [r[0][1]["spec"]["home"][0][1] for r in rounds], [1, 2, 2]
                )
            for r in rounds:
                self.assertEqual([e[0] for e in r], [0, 3, 8.5])
                for j in (0, 1):
                    self.assertNotEqual(
                        r[j][1]["opponents"][j], r[j + 1][1]["opponents"][j]
                    )
                self.assertEqual(r[0][1]["spec"], r[-1][1]["spec"])

    def test_real_lineups(self):
        cases = historical(112)
        self.assertEqual(len({k for k, _ in cases}), 112)
        wanted = dict(cases)
        with gzip.open(SOURCE) as stream:
            for game in map(json.loads, stream):
                if game["id"] not in wanted:
                    continue
                req = wanted.pop(game["id"])[0][0][1]
                players = sorted(game["players"], key=lambda p: p["placement"])
                self.assertEqual(players[0]["last_round"], players[1]["last_round"])
                self.assertGreater(players[1]["last_round"], players[2]["last_round"])
                for side, entry in [
                    ("home", req["spec"]),
                    ("away", req["opponents"][0]),
                ]:
                    units = entry[side]
                    self.assertEqual(len(units), len({tuple(u[2:4]) for u in units}))
                    self.assertIn(
                        [[u[0], u[1], u[4]] for u in units],
                        [p["units"] for p in players[:2]],
                    )
        self.assertFalse(wanted)

    def test_paired_scores(self):
        for group, count in [("series", 12), ("duel_repeat", 4), ("history", 12)]:
            rows = json.loads((OUT / (group + ".json")).read_text())["rows"]
            self.assertEqual(len(rows), count)
            for row in rows:
                arms = row["arms"]
                self.assertEqual(arms["off"]["fast"], 0)
                for k, a in arms.items():
                    self.assertEqual(a["weights"], arms["off"]["weights"])
                    self.assertLess(a["p95"], 50)
                    self.assertLess(a["ms"], 10050)
                    self.assertTrue(a["games"] <= a["charged"] <= a["games"] + 8)
                    score = 0
                    for o, w in a["weights"].items():
                        v = row["detail"][o][k]
                        score += w * (
                            0.35 * v[0] + 0.65 * sum(v[1:]) / 8
                            if group == "duel_repeat"
                            else sum(v) / len(v)
                        )
                    self.assertAlmostEqual(score, row["scores"][k])
            self.assertGreater(sum(r["arms"]["on"]["fast"] for r in rows), 0)


if __name__ == "__main__":
    unittest.main()
