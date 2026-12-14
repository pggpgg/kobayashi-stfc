import { describe, expect, it } from "vitest";
import { buildOptimizeWarmStartKey } from "./optimizeWarmStart";

const baseArgs = {
  profileId: "p1",
  shipId: "saladin",
  scenarioId: "2918121098",
  shipTier: 5,
  shipLevel: 40,
  maxCandidates: 100 as number | null,
  constraintsFingerprint: "a\u001fb",
};

describe("buildOptimizeWarmStartKey", () => {
  it("isolates objectives while preserving the original Balanced key", () => {
    const key = buildOptimizeWarmStartKey(baseArgs);
    expect(
      buildOptimizeWarmStartKey({ ...baseArgs, objective: "balanced" }),
    ).toBe(key);
    const keys = (
      [
        "balanced",
        "win_rate",
        "hull_remaining",
        "damage_dealt",
        "round_one",
      ] as const
    ).map((objective) => buildOptimizeWarmStartKey({ ...baseArgs, objective }));
    expect(new Set(keys).size).toBe(5);
  });
  it("escapes constraint separators so the server accepts its cache namespace", () => {
    const key = buildOptimizeWarmStartKey(baseArgs);
    expect(key).not.toMatch(/\p{Cc}/u);
    expect(new TextEncoder().encode(key).byteLength).toBeLessThanOrEqual(512);
  });

  it("accepts malformed surrogate input without throwing during encoding", () => {
    expect(() =>
      buildOptimizeWarmStartKey({
        ...baseArgs,
        constraintsFingerprint: "\ud800",
      }),
    ).not.toThrow();
  });

  it("distinguishes delimiters inside components from component boundaries", () => {
    const first = buildOptimizeWarmStartKey({
      ...baseArgs,
      profileId: "a|b",
      shipId: "c",
    });
    const second = buildOptimizeWarmStartKey({
      ...baseArgs,
      profileId: "a",
      shipId: "b|c",
    });
    expect(first).not.toBe(second);
  });

  it("changes when support buff selection changes", () => {
    const a = buildOptimizeWarmStartKey({
      ...baseArgs,
      supportBuffIds: ["cerritos_support"],
    });
    const b = buildOptimizeWarmStartKey({
      ...baseArgs,
      supportBuffIds: ["cerritos_support", "defiant_reinforce"],
    });
    expect(a).not.toBe(b);
  });

  it("is stable for same support buff ids in different order", () => {
    const a = buildOptimizeWarmStartKey({
      ...baseArgs,
      supportBuffIds: ["defiant_reinforce", "cerritos_support"],
    });
    const b = buildOptimizeWarmStartKey({
      ...baseArgs,
      supportBuffIds: ["cerritos_support", "defiant_reinforce"],
    });
    expect(a).toBe(b);
  });

  it("changes when chain grind toggles", () => {
    const off = buildOptimizeWarmStartKey({
      ...baseArgs,
      chainGrindEnabled: false,
    });
    const on = buildOptimizeWarmStartKey({
      ...baseArgs,
      chainGrindEnabled: true,
      chainKillsTarget: 3,
      chainSecondary: "min_hull_damage",
    });
    expect(off).not.toBe(on);
  });

  it("changes when below-decks slot count changes", () => {
    const three = buildOptimizeWarmStartKey({
      ...baseArgs,
      belowDecksSlots: 3,
    });
    const four = buildOptimizeWarmStartKey({
      ...baseArgs,
      belowDecksSlots: 4,
    });
    expect(three).not.toBe(four);
  });

  it("changes when enemyType or waveDefense changes", () => {
    const autoKey = buildOptimizeWarmStartKey({
      ...baseArgs,
      enemyType: "",
      waveDefense: false,
    });
    const soloKey = buildOptimizeWarmStartKey({
      ...baseArgs,
      enemyType: "solo_armadas",
      waveDefense: false,
    });
    const waveKey = buildOptimizeWarmStartKey({
      ...baseArgs,
      enemyType: "",
      waveDefense: true,
    });
    expect(autoKey).not.toBe(soloKey);
    expect(autoKey).not.toBe(waveKey);
    expect(soloKey).not.toBe(waveKey);
  });
});
