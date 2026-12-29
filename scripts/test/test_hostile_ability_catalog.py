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


class BorgDefenseProtocolTests(unittest.TestCase):
    ALPHA = (
        "<color=#309BBF>Defense Protocol α</color>\n"
        "On the second weapon of every round the Borg Type 03 fires its "
        "<color=#FFC926>Cutting Beam</color> dealing lethal damage to enemy ships."
    )
    BETA = (
        "\n\n<color=#309BBF>Defense Protocol β</color>\n"
        "On combat start, this Armada increases its Apex Barrier by <color=#40FF60>30,000</color>"
    )
    GAMMA = (
        "\n\n<color=#309BBF>Defense Protocol γ</color>\n"
        "On combat start, this Armada increases its Weapon Shots by <color=#40FF60>400%</color>"
    )

    def test_alpha_only(self):
        row, _bucket = MODULE.classify_hostile_ability(3797564109, self.ALPHA)
        self.assertEqual(row["effect_type"], "hostile_lethal_end_of_round")
        self.assertEqual(row["round_interval"], 1)
        self.assertTrue(row["prevent_when_cutting_beam_suppressed"])

    def test_alpha_beta_and_gamma(self):
        row_b, _ = MODULE.classify_hostile_ability(733487420, self.ALPHA + self.BETA)
        self.assertEqual(row_b["effect_type"], "apex_barrier")
        self.assertEqual(row_b["value_override"], 30000.0)
        self.assertEqual(len(row_b["extra_seats"]), 1)
        self.assertTrue(row_b["extra_seats"][0]["prevent_when_cutting_beam_suppressed"])

        row_g, _ = MODULE.classify_hostile_ability(
            324656870, self.ALPHA + self.BETA + self.GAMMA
        )
        self.assertEqual(row_g["effect_type"], "apex_barrier")
        self.assertEqual(row_g["value_override"], 30000.0)
        self.assertEqual(len(row_g["extra_seats"]), 2)
        self.assertEqual(row_g["extra_seats"][1]["effect_type"], "shots_bonus")
        self.assertEqual(row_g["extra_seats"][1]["value_override"], 4.0)
        self.assertEqual(row_g["extra_seats"][1]["duration_rounds"], 100)


if __name__ == "__main__":
    unittest.main()
