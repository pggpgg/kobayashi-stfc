import assert from "node:assert/strict";
import test from "node:test";

import {
  allowlistCategoryForEntry,
  categorizeBuildingBuffDescription,
  isAllowlistCandidate,
} from "../lib/building_buff_categorize.mjs";

// Upstream starbase_module_buff_description rows 97101-97105 (Polaron Squadron Command).
const SLOT_ROWS = [
  "Increases the maximum number of ships that can take part in your <color=#40FF60>Solo Squadrons</color> against FKR Solo Squadron targets.",
  "Increases the maximum number of ships that can take part in your <color=#40FF60>Polaron Raid Squadron</color> attacks on Hostile targets.",
];
const CREDIT_ROWS = ["Uncommon", "Rare", "Epic"].map(
  (tier) =>
    `Increases your base quantity of <color=#40FF60>${tier} Squadron Credits</color> gained.`,
);

test("Polaron Squadron Command slot and credit buffs are allowlisted meta rows", () => {
  for (const [rows, expected] of [
    [SLOT_ROWS, "armada_slot_meta"],
    [CREDIT_ROWS, "reward_meta"],
  ]) {
    for (const text of rows) {
      const category = categorizeBuildingBuffDescription(text);
      assert.equal(category, expected, text);
      assert.equal(isAllowlistCandidate(category, text), true, text);
      assert.equal(allowlistCategoryForEntry(category), expected, text);
    }
  }
});

test("Squadron combat bonuses stay actionable", () => {
  for (const text of [
    "Increases Weapon Damage of ships that take part in your Solo Squadrons.",
    "Increases Polaron Mitigation and Hull Health against FKR Solo Squadrons.",
  ]) {
    const category = categorizeBuildingBuffDescription(text);
    assert.equal(isAllowlistCandidate(category, text), false, `${category}: ${text}`);
  }
});
