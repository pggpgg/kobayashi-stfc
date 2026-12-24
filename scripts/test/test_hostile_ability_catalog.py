"""Checks for ability-text parsing in the hostile ability catalog generator."""

import importlib.util
from pathlib import Path
import unittest


SPEC = importlib.util.spec_from_file_location(
    "generate_full_hostile_ability_catalog",
    Path(__file__).resolve().parents[1] / "generate_full_hostile_ability_catalog.py")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)

CORE = ("<color=#309BBF>Krenim Temporal Core</color>\nKrenim Temporal Core provides additional "
        "Isolytic Cascade, Isolytic Defense and Apex Barrier")


def round_limits(text):
    row, _bucket = MODULE.classify_hostile_ability(0, text)
    return row["effect_type"], [
        seat["value_override"] for seat in row.get("extra_seats", [])
        if seat["effect_type"] == "hostile_engagement_round_limit"]


class KrenimRoundLimitTests(unittest.TestCase):
    def test_limit_survives_the_upstream_rename(self):
        for noun in ("Invading Entities", "Squadrons"):
            for state, limit, end in (("Static", 50, "."), ("Charged", 30, "")):
                with self.subTest(noun=noun, state=state):
                    text = f"{CORE}\n\nBattles vs {state} Krenim {noun} only last {limit} rounds{end}"
                    self.assertEqual(round_limits(text), ("isolytic_defense", [limit]))

    def test_core_without_the_sentence_has_no_limit(self):
        self.assertEqual(round_limits(CORE), ("isolytic_defense", []))


if __name__ == "__main__":
    unittest.main()
