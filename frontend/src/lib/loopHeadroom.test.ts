import { describe, expect, it } from "vitest";
import type { HeadroomCell, HeadroomResponse } from "./api";
import {
  analyzeHeadroom,
  buildHeadroomRequest,
  describeClearsThrough,
  HEADROOM_MAX_FIGHTS,
  HEADROOM_MIN_SIMS,
  HEADROOM_PREFERRED_SIMS,
  headroomCellMetric,
  headroomMetricLabel,
  headroomSimsFor,
  headroomWindow,
} from "./loopHeadroom";
import type { LoopBestRecord } from "./loopsWorkspaceStorage";

const ladder = Array.from({ length: 10 }, (_, i) => ({
  id: `h${i}`,
  level: 40 + i,
}));

describe("headroomWindow", () => {
  it("takes two rungs below and three above the target", () => {
    const window = headroomWindow(ladder, "h5");
    expect(window?.rungs.map((r) => r.id)).toEqual([
      "h3",
      "h4",
      "h5",
      "h6",
      "h7",
      "h8",
    ]);
    expect(window?.targetIndex).toBe(2);
  });

  it("shrinks at the bottom and top of the ladder instead of padding", () => {
    expect(headroomWindow(ladder, "h0")?.rungs.map((r) => r.id)).toEqual([
      "h0",
      "h1",
      "h2",
      "h3",
    ]);
    expect(headroomWindow(ladder, "h0")?.targetIndex).toBe(0);

    const top = headroomWindow(ladder, "h9");
    expect(top?.rungs.map((r) => r.id)).toEqual(["h7", "h8", "h9"]);
    expect(top?.targetIndex).toBe(2);
  });

  it("returns null for a target that is not on the ladder", () => {
    expect(headroomWindow(ladder, "missing")).toBeNull();
  });
});

describe("headroomSimsFor", () => {
  it("uses the preferred sims when the budget allows", () => {
    expect(headroomSimsFor(5, 6, null)).toBe(HEADROOM_PREFERRED_SIMS);
  });

  it("charges chain links against the fight budget", () => {
    // 10 crews x 6 rungs x 5 kills = 300 links per sim: 3,000,000 / 300 = 10,000 sims.
    expect(headroomSimsFor(10, 6, 5, 50_000)).toBe(10_000);
    const sims = headroomSimsFor(10, 8, 50, 50_000);
    expect(10 * 8 * 50 * sims).toBeLessThanOrEqual(HEADROOM_MAX_FIGHTS);
    expect(sims).toBeGreaterThanOrEqual(HEADROOM_MIN_SIMS);
  });

  it("never asks for fewer sims than the server minimum", () => {
    expect(headroomSimsFor(10, 8, 50, 1)).toBe(HEADROOM_MIN_SIMS);
  });
});

function record(overrides: Partial<LoopBestRecord> = {}): LoopBestRecord {
  return {
    id: "r1",
    loopId: "loop",
    targetId: "h5",
    targetName: "Target",
    targetLevel: 45,
    goalId: "no_hits",
    shipId: "uss_saladin",
    shipTier: 4,
    shipLevel: 30,
    crew: {
      captain: "Kirk",
      bridge: ["Spock", "Uhura"],
      belowDecks: ["a", "b"],
    },
    winRate: 0.9,
    winRateCiLow: 0.85,
    winRateCiHigh: 0.95,
    roundOneKillRate: 0.1,
    roundOneKillRateCiLow: 0.05,
    roundOneKillRateCiHigh: 0.15,
    averageHullRemaining: 0.5,
    averageHullRemainingCiLow: 0.4,
    averageHullRemainingCiHigh: 0.6,
    averageDefenderHullRemaining: 0,
    averageDefenderHullRemainingCiLow: 0,
    averageDefenderHullRemainingCiHigh: 0,
    recordedAt: "2026-01-01T00:00:00.000Z",
    ...overrides,
  };
}

describe("buildHeadroomRequest", () => {
  const crews = [
    { captain: "Kirk", bridge: ["Spock", "Uhura"], belowDecks: ["a", "b"] },
    { captain: "Pike", bridge: ["Number One"], belowDecks: ["c"] },
  ];

  it("preserves the mining role with the Squall ability on or off", () => {
    for (const supportBuffs of [[], ["squall_automated_defenses"]]) {
      const body = buildHeadroomRequest({
        record: record({
          loopId: "transogen-epic",
          shipId: "serene_squall",
          scenario: { supportBuffs },
        }),
        crews,
        rungIds: ["52312852"],
      });
      expect(body).toMatchObject({
        game_context: "mining_node",
        attacker_is_defending: true,
      });
      expect(body.support_buffs ?? []).toEqual(supportBuffs);
    }
  });

  it("replays the record's ship, tier and level against the rungs", () => {
    const body = buildHeadroomRequest({
      record: record(),
      crews,
      rungIds: ["h3", "h4", "h5"],
    });
    expect(body).toMatchObject({
      ship: "uss_saladin",
      ship_tier: 4,
      ship_level: 30,
      hostiles: ["h3", "h4", "h5"],
      below_decks_slots: 2,
    });
    expect(body.crews[1]).toEqual({
      captain: "Pike",
      bridge: ["Number One", null],
      below_deck: ["c", null],
    });
    expect(body).not.toHaveProperty("chain");
    expect(body).not.toHaveProperty("support_buffs");
    expect(body).not.toHaveProperty("enemy_type");
    expect(body).not.toHaveProperty("wave_defense");
  });

  it("replays the chain grind the run measured", () => {
    const body = buildHeadroomRequest({
      record: record({
        goalId: "kills_per_hull",
        chainKillsTarget: 7,
        chainSecondaryObjective: "max_expected_loot",
      }),
      crews,
      rungIds: ["h3", "h4", "h5", "h6"],
    });
    expect(body.chain).toEqual({
      enabled: true,
      kills_target: 7,
      secondary: "max_expected_loot",
    });
    // 2 crews x 4 rungs x 7 links per trial stays far inside the budget.
    expect(body.num_sims).toBe(HEADROOM_PREFERRED_SIMS);
  });

  it("replays support buffs and engagement the run used", () => {
    const body = buildHeadroomRequest({
      record: record({
        scenario: {
          supportBuffs: ["cerritos_support"],
          enemyType: "solo_armadas",
          waveDefense: true,
        },
      }),
      crews,
      rungIds: ["h5"],
    });
    expect(body.support_buffs).toEqual(["cerritos_support"]);
    expect(body.enemy_type).toBe("solo_armadas");
    expect(body.wave_defense).toBe(true);
  });

  it("never exceeds the server's crew and rung limits", () => {
    const many = Array.from({ length: 14 }, (_, i) => ({
      captain: `c${i}`,
      bridge: [],
      belowDecks: [],
    }));
    const body = buildHeadroomRequest({
      record: record(),
      crews: many,
      rungIds: ladder.map((r) => r.id),
    });
    expect(body.crews).toHaveLength(10);
    expect(body.hostiles).toHaveLength(8);
  });
});

function cell(overrides: Partial<HeadroomCell> = {}): HeadroomCell {
  return {
    trials: 1000,
    win_rate: 0.9,
    win_rate_ci_low: 0.88,
    win_rate_ci_high: 0.92,
    stall_rate: 0,
    loss_rate: 0.1,
    r1_kill_rate: 0.2,
    r1_kill_rate_ci_low: 0.18,
    r1_kill_rate_ci_high: 0.22,
    avg_hull_remaining: 0.5,
    avg_hull_remaining_ci_low: 0.47,
    avg_hull_remaining_ci_high: 0.53,
    avg_defender_hull_remaining: 0.3,
    avg_defender_hull_remaining_ci_low: 0.28,
    avg_defender_hull_remaining_ci_high: 0.32,
    ...overrides,
  };
}

/** A cell whose win-rate lower bound is exactly `low`. */
function winning(low: number): HeadroomCell {
  return cell({
    win_rate: Math.min(1, low + 0.03),
    win_rate_ci_low: low,
    win_rate_ci_high: Math.min(1, low + 0.06),
  });
}

describe("headroomCellMetric", () => {
  it("reads each goal's own metric", () => {
    const c = cell();
    expect(headroomCellMetric("no_hits", c).value).toBe(0.9);
    expect(headroomCellMetric("hull_remaining", c)).toEqual({
      value: 0.5,
      ciLow: 0.47,
      ciHigh: 0.53,
    });
    expect(headroomCellMetric("kills_per_hull", c).value).toBe(0.9);
    expect(headroomCellMetric("one_round", c)).toEqual({
      value: 0.2,
      ciLow: 0.18,
      ciHigh: 0.22,
    });
    const damage = headroomCellMetric("damage_dealt", c);
    expect(damage.value).toBeCloseTo(0.7);
    // Inverting a hull-remaining interval swaps its bounds.
    expect(damage.ciLow).toBeCloseTo(0.68);
    expect(damage.ciHigh).toBeCloseTo(0.72);
  });

  it("labels chain goals with their kill count", () => {
    expect(headroomMetricLabel("kills_per_hull", 5)).toBe("5-kill chain");
    expect(headroomMetricLabel("no_hits", null)).toBe("Win rate");
    expect(headroomMetricLabel("one_round", null)).toBe("Round-1 kill rate");
  });
});

function response(
  crews: { input_index: number; name: string; lows: number[] }[],
): HeadroomResponse {
  return {
    status: "ok",
    seed: 0,
    num_sims: 3000,
    rungs: [],
    crews: crews.map((crew) => ({
      input_index: crew.input_index,
      captain: crew.name,
      bridge: [],
      below_decks: [],
      cells: crew.lows.map(winning),
    })),
  } as unknown as HeadroomResponse;
}

describe("analyzeHeadroom", () => {
  // Target is index 1 of four rungs (levels 40-43); the bar for no_hits is 0.7.
  const rungs = [40, 41, 42, 43].map((level) => ({
    id: `h${level}`,
    level,
  }));

  it("finds the highest rung cleared in an unbroken run from the target", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        { input_index: 0, name: "A", lows: [0.9, 0.8, 0.75, 0.4] },
      ]),
    });
    const [row] = report.rows;
    expect(row.clearsThroughIndex).toBe(2);
    expect(row.stepsAboveTarget).toBe(1);
    expect(describeClearsThrough(row, rungs)).toBe(
      "Clears up to level 42 (+1 rung)",
    );
    expect(report.threshold).toBe(0.7);
  });

  it("does not credit a rung cleared above a failed one", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        { input_index: 0, name: "A", lows: [0.9, 0.8, 0.5, 0.95] },
      ]),
    });
    expect(report.rows[0].clearsThroughIndex).toBe(1);
    expect(describeClearsThrough(report.rows[0], rungs)).toBe(
      "Clears level 41 only",
    );
  });

  it("reports a crew that misses the target as clearing nothing", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        { input_index: 0, name: "A", lows: [0.9, 0.6, 0.9, 0.9] },
      ]),
    });
    expect(report.rows[0].clearsThroughIndex).toBeNull();
    expect(report.rows[0].stepsAboveTarget).toBeNull();
    expect(describeClearsThrough(report.rows[0], rungs)).toBe(
      "Misses the target level",
    );
  });

  it("treats a lower bound exactly at the bar as cleared, like the ladder badges", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        { input_index: 0, name: "A", lows: [0.7, 0.7, 0.699, 0.7] },
      ]),
    });
    expect(report.rows[0].clearsThroughIndex).toBe(1);
  });

  it("orders crews by margin, not by who wins the target by the most", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        // Barely wins the target and stops there.
        { input_index: 0, name: "narrow", lows: [0.99, 0.99, 0.3, 0.3] },
        // Slightly weaker at the target but holds three rungs higher.
        { input_index: 1, name: "robust", lows: [0.9, 0.9, 0.85, 0.8] },
        // Misses the target.
        { input_index: 2, name: "miss", lows: [0.9, 0.2, 0.9, 0.9] },
      ]),
    });
    expect(report.rows.map((row) => row.captain)).toEqual([
      "robust",
      "narrow",
      "miss",
    ]);
    expect(report.rows[0].stepsAboveTarget).toBe(2);
  });

  it("separates crews that stop at the same rung by comfort", () => {
    const report = analyzeHeadroom({
      goalId: "no_hits",
      rungs,
      targetIndex: 1,
      response: response([
        { input_index: 0, name: "thin", lows: [0.8, 0.72, 0.71, 0.1] },
        { input_index: 1, name: "comfy", lows: [0.99, 0.95, 0.9, 0.1] },
      ]),
    });
    expect(report.rows.map((row) => row.captain)).toEqual(["comfy", "thin"]);
  });

  it("carries through chain size, sims and warnings", () => {
    const base = response([{ input_index: 3, name: "A", lows: [0.9] }]);
    const report = analyzeHeadroom({
      goalId: "kills_per_hull",
      rungs: [rungs[0]],
      targetIndex: 0,
      response: { ...base, chain_kills_target: 5, warnings: ["careful"] },
    });
    expect(report.metricLabel).toBe("5-kill chain");
    expect(report.chainKills).toBe(5);
    expect(report.numSims).toBe(3000);
    expect(report.warnings).toEqual(["careful"]);
    expect(report.rows[0].inputIndex).toBe(3);
    expect(report.rungs[0].isTarget).toBe(true);
  });
});
