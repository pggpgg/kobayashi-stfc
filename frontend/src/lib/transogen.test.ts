import { describe, expect, it } from "vitest";
import type { LoopBestRecord } from "./loopsWorkspaceStorage";
import {
  bestTransogenSortie,
  blueprintClaimDays,
  exchangeBalance,
  miningMinutes,
  refineryAtTier,
  squallProgress,
} from "./transogen";

describe("Transogen Refinery", () => {
  it("distinguishes the Epic offers from each other and the graded Strongbox", () => {
    expect(refineryAtTier(1)).toMatchObject({
      raw: 8,
      loot: 6,
      strongbox: { uncommon: 60, rare: 0 },
    });
    expect(refineryAtTier(5)).toMatchObject({
      raw: 25,
      loot: 19,
      strongbox: { uncommon: 132, rare: 90 },
    });
    expect(refineryAtTier(18)).toEqual({
      raw: 113,
      loot: 85,
      strongbox: {
        uncommon: 900,
        rare: 396,
        squallDust: 801,
        forgeDust: 512,
        parts: [{ grade: "6", count: 9800 }],
      },
    });
    for (let tier = 1; tier <= 18; tier++) {
      const offers = refineryAtTier(tier);
      expect(offers?.strongbox.parts).toHaveLength(
        [4, 9, 14, 18].filter((cap) => tier <= cap).length,
      );
      expect(offers?.raw).toBeGreaterThan(offers?.loot ?? 0);
      expect(offers?.strongbox.rare === 0).toBe(tier < 5);
    }
    for (const tier of [0, 1.5, 19]) expect(refineryAtTier(tier)).toBeNull();
  });

  it("uses effective hourly mining rates without applying Haul twice", () => {
    expect(miningMinutes(501, 1000)).toBe(31);
    expect(miningMinutes(0, 1000)).toBe(0);
    expect(miningMinutes(10, 0)).toBeNull();
    expect(miningMinutes(10, Number.NaN)).toBeNull();
  });

  it("keeps level bonuses separate from tier unlocks", () => {
    expect(squallProgress(1, 1)).toEqual({
      mining: 10530,
      manipulators: 50,
      rareOffer: false,
      chapel: false,
    });
    expect(squallProgress(5, 6)).toMatchObject({
      mining: 22680,
      manipulators: 75,
      rareOffer: true,
      chapel: false,
    });
    expect(squallProgress(10, 46).chapel).toBe(true);
    expect(squallProgress(18, 90)).toMatchObject({
      mining: 226800,
      manipulators: 690,
    });
    expect(squallProgress(18, 91).mining).toBeNull();
    expect([0, 1, 199, 200, 201].map(blueprintClaimDays)).toEqual([
      100, 100, 1, 0, 0,
    ]);
  });

  it("uses whole exchanges and never assumes a missing price", () => {
    expect(exchangeBalance(23, 10)).toEqual({
      exchanges: 2,
      remainder: 3,
      shortfall: 0,
    });
    expect(exchangeBalance(8, 10)?.shortfall).toBe(2);
    expect(exchangeBalance(1, 0)).toBeNull();
    expect(exchangeBalance(3.5, 4)).toBeNull();
    expect(exchangeBalance(-1, 2)).toBeNull();
  });

  it("uses only current farming means for the same ship, ladder and currency", () => {
    const ship = {
      id: "serene_squall",
      ship_class: "survey",
      ship_name: "Serene Squall",
      tier: 1,
      level: 1,
    };
    const resource = "3⇵ Transogen Canister";
    const row = {
      inputFingerprint: "fresh",
      goalId: "farming_loot",
      targetId: "a",
      targetLevel: 32,
      shipId: ship.id,
      shipTier: 1,
      shipLevel: 1,
      chainLootResourceName: resource,
      chainExpectedLoot: 400,
      chainKillsTarget: 5,
      scenario: { supportBuffs: ["squall_automated_defenses"] },
    } as LoopBestRecord;
    const mismatches = [
      { inputFingerprint: "old" },
      { shipTier: 2 },
      { shipLevel: 2 },
      { shipId: "other" },
      { targetId: "b" },
      { chainLootResourceName: "4⇵ Transogen Canister" },
      { scenario: undefined },
      { scenario: { ...row.scenario, waveDefense: true } },
      { scenario: { ...row.scenario, enemyType: "group_armadas" } },
      { chainKillsTarget: -1 },
      { chainExpectedLoot: 0 },
    ].map((change) => ({ ...row, chainExpectedLoot: 800, ...change }));
    const best = (rows: LoopBestRecord[]) =>
      bestTransogenSortie(rows, new Set(["a"]), "fresh", ship, resource);
    expect(best(mismatches)).toBeNull();
    expect(best([...mismatches, row])).toEqual({
      level: 32,
      mean: 400,
      kills: 5,
    });
  });
});
