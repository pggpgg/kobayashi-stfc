import { describe, expect, it } from "vitest";
import type { LootPerHullSummary } from "./api";
import {
  estimateKillsForClaimedLoot,
  formatKillsForClaimedLoot,
  formatKillsForClaimedLootTooltip,
  formatLootPerHullTooltip,
} from "./lootPerHull";

function makeSummary(
  overrides: Partial<LootPerHullSummary> = {},
): LootPerHullSummary {
  return {
    resource_id: 103783761,
    resource_name: "Tech Module",
    expected_loot_per_hull: 18_500_000,
    expected_loot_per_hull_ci_low: 17_200_000,
    expected_loot_per_hull_ci_high: 19_400_000,
    normalized_score: 0.925,
    normalized_score_ci_low: 0.86,
    normalized_score_ci_high: 0.97,
    expected_kills_per_hull: 12.0,
    base_drop_per_kill: 1_000_000,
    loot_multiplier: 2.0,
    cargo_capacity: 20_000_000,
    cargo_capped: true,
    loot_sources: ["Five of Eleven (+100% loot)"],
    ...overrides,
  };
}

describe("lootPerHull kill estimates", () => {
  it("computes kills needed to reach cargo-capped claimed loot rather than raw hull ceiling", () => {
    const summary = makeSummary();
    expect(estimateKillsForClaimedLoot(summary)).toBeCloseTo(9.25, 6);
    expect(formatKillsForClaimedLoot(9.25)).toBe("~9.3 kills");
    expect(formatKillsForClaimedLootTooltip(summary, 9.25)).toBe(
      "Estimated hostile kills required to reach 18.50M Tech Module (2.00M / kill) · Hull survives ~12 kills",
    );
    expect(formatLootPerHullTooltip(summary)).toContain(
      "Est. kills for claimed loot: ~9.3 kills",
    );
  });

  it("matches hull-limited kills when cargo does not cap the trip", () => {
    const summary = makeSummary({
      expected_loot_per_hull: 12_000_000,
      expected_kills_per_hull: 8.0,
      base_drop_per_kill: 1_000_000,
      loot_multiplier: 1.5,
      cargo_capped: false,
    });
    expect(estimateKillsForClaimedLoot(summary)).toBeCloseTo(8.0, 6);
    expect(formatKillsForClaimedLoot(8.0)).toBe("~8 kills");
    expect(formatKillsForClaimedLootTooltip(summary, 8.0)).toBe(
      "Estimated hostile kills required to reach 12.00M Tech Module (1.50M / kill)",
    );
  });

  it("handles zero, fractional, singular, large, and fallback unit-drop values", () => {
    expect(
      estimateKillsForClaimedLoot(makeSummary({ expected_loot_per_hull: 0 })),
    ).toBe(0);
    expect(formatKillsForClaimedLoot(0)).toBe("0 kills");
    expect(formatKillsForClaimedLoot(0.02)).toBe("<0.1 kills");
    expect(formatKillsForClaimedLoot(0.67)).toBe("~0.7 kills");
    expect(formatKillsForClaimedLoot(1)).toBe("~1 kill");
    expect(formatKillsForClaimedLoot(9.96)).toBe("~10 kills");
    expect(formatKillsForClaimedLoot(1250.4)).toBe("~1,250 kills");

    const unitFallback = makeSummary({
      resource_id: undefined,
      resource_name: undefined,
      expected_loot_per_hull: 25,
      expected_kills_per_hull: 10,
      base_drop_per_kill: 1,
      loot_multiplier: 2.5,
      cargo_capacity: undefined,
      cargo_capped: false,
    });
    expect(estimateKillsForClaimedLoot(unitFallback)).toBeCloseTo(10, 6);
    expect(formatKillsForClaimedLootTooltip(unitFallback, 10)).toBe(
      "Estimated hostile kills required to reach 25.00 base loot (2.50 / kill)",
    );
  });
});
