"""Run from this directory with python3 -m unittest test_bilateral."""
import json
from pathlib import Path
import unittest

from validate_bilateral import coords, heldout, signature


class Boards(unittest.TestCase):
    def test_invalid(self):
        for p in ([[0, 1], [0, 1]], [[0, 1]], [[0, 1], [0, 7]], [[-1, 0], [1, 1]]):
            with self.assertRaises(ValueError):
                signature(p, 2)

    def test_heldout(self):
        specs = sorted((Path(__file__).parent / "specs").glob("*.json"))
        self.assertGreaterEqual(len(specs), 11)
        for path in specs:
            spec = json.loads(path.read_text())
            n = len(spec["away"])
            original = coords(spec["away"])
            blocked = {signature(coords(b), n) for b in heldout(spec, set(), 48)}
            self.assertEqual(len(blocked), 48)
            first = heldout(spec, blocked)
            self.assertEqual(first, heldout(spec, blocked))
            boards = {signature(coords(b), n) for b in first}
            self.assertEqual(len(boards), 16)
            self.assertFalse(boards & blocked)
            self.assertNotIn(signature(original, n), boards)
            for b in first:
                self.assertEqual([u[:2]+u[4:] for u in b],
                                 [u[:2]+u[4:] for u in spec["away"]])


if __name__ == "__main__":
    unittest.main()
