import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CrewRecommendation } from "./api";
import type { LoopGoalId } from "./loopsCatalog";
import {
  chooseLoopFinalists,
  getLoopBestRecord,
  getLoopHeadroomCrews,
  getLoopLadderRevision,
  isGenuineImprovement,
  type LoopBestRecord,
  type LoopRunContext,
  listLoopRecords,
  loadPendingLoopRun,
  loopInputFingerprint,
  primaryMetricForGoal,
  resetLoopLadder,
  saveLoopOptimizationResult,
  savePendingLoopRun,
} from "./loopsWorkspaceStorage";

const context: LoopRunContext = {
  loopId: "actian",
  loopName: "Actian",
  targetId: "apex-49",
  targetName: "Actian Apex",
  targetLevel: 49,
  goalId: "one_round",
  shipId: "mantis",
  shipPolicy: "recommended",
  specialtyShipIds: ["mantis"],
};

function recommendation(
  overrides: Partial<CrewRecommendation>,
): CrewRecommendation {
  return {
    captain: "Five of Eleven",
    bridge: ["Khan", "Georgiou"],
    below_decks: ["The Doctor"],
    method_provenance: "exhaustive_mc",
    trials_run: 100,
    win_rate: 0.9,
    win_rate_ci_low: 0.88,
    win_rate_ci_high: 0.92,
    stall_rate: 0,
    stall_rate_ci_low: 0,
    stall_rate_ci_high: 0,
    loss_rate: 0.1,
    loss_rate_ci_low: 0.08,
    loss_rate_ci_high: 0.12,
    r1_kill_rate: 0.4,
    r1_kill_rate_ci_low: 0.38,
    r1_kill_rate_ci_high: 0.42,
    avg_hull_remaining: 0.75,
    avg_hull_remaining_ci_low: 0.72,
    avg_hull_remaining_ci_high: 0.78,
    avg_defender_hull_remaining: 0.02,
    avg_defender_hull_remaining_ci_low: 0.01,
    avg_defender_hull_remaining_ci_high: 0.03,
    ...overrides,
  };
}

describe("loops workspace persistence", () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
  });

  const run = {
    profileId: "p1",
    context: { ...context, goalId: "smallest_ship" as const },
    shipId: "mantis",
    shipTier: 5,
    shipLevel: 25,
  };

  it("keeps historical crews without letting their loot scores win a refreshed ladder", () => {
    const v1 = "1:1111111111111111:2222222222222222:3333333333333333";
    const v2 = v1.replace(/2/g, "5");
    const save = (captain: string, payout: number, inputs?: string) =>
      saveLoopOptimizationResult({
        ...run,
        context: { ...context, goalId: "loot_per_hull" },
        reuseFingerprint: inputs && `${inputs}:4444444444444444`,
        recommendations: [
          recommendation({
            captain,
            loot_per_hull: {
              expected_loot_per_hull: payout,
              expected_loot_per_hull_ci_low: payout - 1,
              expected_loot_per_hull_ci_high: payout + 1,
              normalized_score: 1,
              normalized_score_ci_low: 0.9,
              normalized_score_ci_high: 1.1,
              expected_kills_per_hull: 1,
              base_drop_per_kill: 1,
              loot_multiplier: 1,
              cargo_capped: false,
            },
          }),
        ],
      });
    expect(save("Legacy", 3000).saved).toBe(true);
    expect(save("Former", 2400, v1).saved).toBe(true);
    expect(save("Current", 1200, v2).saved).toBe(true);
    expect(save("Worse", 1000, v2).reason).toBe("not_improved");
    const key = ["p1", "actian", "apex-49", "loot_per_hull"] as const;
    expect(getLoopBestRecord(...key)?.crew.captain).toBe("Current");
    expect(getLoopBestRecord(...key, v1)?.crew.captain).toBe("Former");
    expect(getLoopHeadroomCrews(...key)?.crews.map((c) => c.captain)).toEqual([
      "Current",
      "Former",
      "Legacy",
    ]);
    expect(loopInputFingerprint("1:bad:hashes:here:unknown")).toBeUndefined();
  });

  it("saves the best return per attempt and checks clearance with win rate", () => {
    const row = (captain: string, win: number, loot: number) =>
      recommendation({
        captain,
        win_rate: win,
        loot_per_kill: {
          resource_name: "Credits",
          base_drop_per_kill: 100,
          loot_multiplier: loot / 100,
          loot_per_kill: loot,
          expected_loot_per_attempt: win * loot,
          expected_loot_per_attempt_ci_low: (win - 0.1) * loot,
          expected_loot_per_attempt_ci_high: Math.min(1, win + 0.1) * loot,
          cargo_capped: false,
        },
      });
    const recommendations = [
      row("Reliable", 1, 100),
      row("Risky", 0.5, 300),
      row("Winner", 0.8, 200),
    ];
    saveLoopOptimizationResult({
      ...run,
      context: { ...context, goalId: "loot_per_kill" },
      recommendations,
    });
    const best = getLoopBestRecord("p1", "actian", "apex-49", "loot_per_kill");
    expect(best?.crew.captain).toBe("Winner");
    expect(best?.lootPerKill?.expected_loot_per_attempt).toBe(160);
    expect(
      chooseLoopFinalists("loot_per_kill", recommendations)[0].captain,
    ).toBe("Winner");
    if (!best) throw new Error("missing saved payout");
    expect(primaryMetricForGoal("loot_per_kill", best).value).toBe(0.8);
  });

  it("saves the best loot per hull, checks clearance with win rate, and respects its CI on overlaps", () => {
    const row = (
      captain: string,
      win: number,
      lootPerHull: number,
      ciLow: number,
      ciHigh: number,
      trialsRun = 10_000,
    ) =>
      recommendation({
        captain,
        win_rate: win,
        trials_run: trialsRun,
        loot_per_hull: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_per_hull: lootPerHull,
          expected_loot_per_hull_ci_low: ciLow,
          expected_loot_per_hull_ci_high: ciHigh,
          normalized_score: lootPerHull / 20_000_000,
          normalized_score_ci_low: ciLow / 20_000_000,
          normalized_score_ci_high: ciHigh / 20_000_000,
          expected_kills_per_hull: 5,
          base_drop_per_kill: 1_000_000,
          loot_multiplier: 3,
          cargo_capacity: 20_000_000,
          cargo_capped: false,
          loot_sources: ["Five of Eleven (+100% loot)"],
        },
      });
    const recommendations = [
      recommendation({ captain: "MissingSummary", win_rate: 1 }),
      row("LowerLoot", 1, 10_000_000, 9_500_000, 10_500_000),
      row("BestLootPerHull", 0.9, 15_000_000, 14_000_000, 16_000_000),
    ];
    const saved = saveLoopOptimizationResult({
      ...run,
      context: { ...context, goalId: "loot_per_hull" },
      recommendations,
    });
    expect(saved.saved).toBe(true);
    const best = getLoopBestRecord("p1", "actian", "apex-49", "loot_per_hull");
    expect(best?.crew.captain).toBe("BestLootPerHull");
    expect(best?.lootPerHull?.expected_loot_per_hull).toBe(15_000_000);
    expect(
      chooseLoopFinalists("loot_per_hull", recommendations).map(
        (crew) => crew.captain,
      ),
    ).toEqual(["BestLootPerHull", "LowerLoot"]);
    if (!best) throw new Error("missing saved loot_per_hull record");
    expect(primaryMetricForGoal("loot_per_hull", best).value).toBe(0.9);

    // Overlapping CI with far fewer trials cannot displace the deeper incumbent.
    const noisyChallenger = saveLoopOptimizationResult({
      ...run,
      context: { ...context, goalId: "loot_per_hull" },
      recommendations: [
        row("NoisyLead", 0.9, 15_500_000, 13_000_000, 18_000_000, 500),
      ],
    });
    expect(noisyChallenger).toMatchObject({
      saved: false,
      reason: "not_improved",
    });

    // Matching trial depth can displace on a higher expected loot per hull.
    const confirmedLead = saveLoopOptimizationResult({
      ...run,
      context: { ...context, goalId: "loot_per_hull" },
      recommendations: [
        row("ConfirmedLead", 0.9, 15_500_000, 14_500_000, 16_500_000, 10_000),
      ],
    });
    expect(confirmedLead.saved).toBe(true);
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "loot_per_hull")?.crew
        .captain,
    ).toBe("ConfirmedLead");
  });

  it("keeps hull-first and win-first results separate on the same rung", () => {
    const recommendations = [
      recommendation({ captain: "Pike", win_rate: 1, avg_hull_remaining: 0.5 }),
      recommendation({
        captain: "Spock",
        win_rate: 0.9,
        avg_hull_remaining: 0.8,
      }),
    ];
    for (const goalId of ["no_hits", "hull_remaining"] as const) {
      saveLoopOptimizationResult({
        ...run,
        context: { ...context, goalId },
        recommendations,
      });
    }
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "no_hits")?.crew.captain,
    ).toBe("Pike");
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "hull_remaining")?.crew
        .captain,
    ).toBe("Spock");
  });

  it("prefers the lowest viable tier, then level, even at a lower win rate", () => {
    const save = (shipTier: number, shipLevel: number, win: number) =>
      saveLoopOptimizationResult({
        ...run,
        shipTier,
        shipLevel,
        recommendations: [
          recommendation({
            win_rate: win,
            win_rate_ci_low: win - 0.01,
            win_rate_ci_high: win + 0.01,
          }),
        ],
      });
    expect(save(6, 30, 0.95).saved).toBe(true);
    expect(save(4, 20, 0.9).saved).toBe(true);
    expect(save(4, 18, 0.85).saved).toBe(true);
    expect(save(5, 25, 0.99).saved).toBe(false);
    expect(save(4, 19, 0.99).saved).toBe(false);
    expect(save(4, 18, 0.87).saved).toBe(true);
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "smallest_ship"),
    ).toMatchObject({ shipTier: 4, shipLevel: 18, winRate: 0.87 });
  });

  it("uses the ladder clearance bound for viability and ranks contested ships by wins", () => {
    const save = (shipTier: number, win: number, low: number) =>
      saveLoopOptimizationResult({
        ...run,
        shipTier,
        recommendations: [
          recommendation({
            win_rate: win,
            win_rate_ci_low: low,
            win_rate_ci_high: 2 * win - low,
          }),
        ],
      });
    expect(save(2, 0.35, 0.3).saved).toBe(true);
    expect(save(3, 0.55, 0.49).saved).toBe(true);
    expect(save(4, 0.54, 0.5).saved).toBe(true);
    expect(save(1, 0.56, 0.49).saved).toBe(false);
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "smallest_ship")?.shipTier,
    ).toBe(4);
  });

  it("keeps a viable finalist ahead of a higher but uncertain win rate on the same hull", () => {
    const outcome = saveLoopOptimizationResult({
      ...run,
      recommendations: [
        recommendation({
          captain: "Pike",
          win_rate: 0.56,
          win_rate_ci_low: 0.48,
          win_rate_ci_high: 0.64,
        }),
        recommendation({
          win_rate: 0.54,
          win_rate_ci_low: 0.51,
          win_rate_ci_high: 0.57,
        }),
      ],
    });
    expect(outcome.record?.crew.captain).toBe("Five of Eleven");
    expect(outcome.record?.finalists?.[0]).toEqual(outcome.record?.crew);
  });

  it.each([
    undefined,
    20_000,
  ])("checks actual trials with a budget of %s", (simsPerCrew) => {
    const options = {
      ...run,
      context: { ...context, goalId: "no_hits" as const },
    };
    saveLoopOptimizationResult({
      ...options,
      simsPerCrew: 20_000,
      recommendations: [recommendation({ trials_run: 20_000 })],
    });
    const challenger = recommendation({
      captain: "Pike",
      win_rate: 0.91,
      win_rate_ci_low: 0.86,
      win_rate_ci_high: 0.94,
      trials_run: 200,
    });
    const result = saveLoopOptimizationResult({
      ...options,
      simsPerCrew,
      recommendations: [recommendation({ trials_run: 20_000 }), challenger],
    });
    expect(result).toMatchObject({
      saved: false,
      reason: "not_improved",
      record: { trialsRun: 20_000, winRate: 0.9 },
    });
    expect(
      saveLoopOptimizationResult({
        ...options,
        recommendations: [{ ...challenger, trials_run: 10_000 }],
      }).saved,
    ).toBe(true);
  });

  it("keeps an earlier best when a later run is weaker for the selected goal", () => {
    const first = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({ r1_kill_rate: 0.7 })],
    });
    const weaker = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 6,
      shipLevel: 30,
      recommendations: [recommendation({ r1_kill_rate: 0.6 })],
    });

    expect(first.saved).toBe(true);
    expect(weaker.saved).toBe(false);
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "one_round")
        ?.roundOneKillRate,
    ).toBe(0.7);
  });

  it("isolates saved ladders by player profile", () => {
    saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({})],
    });

    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "one_round"),
    ).not.toBeNull();
    expect(
      getLoopBestRecord("p2", "actian", "apex-49", "one_round"),
    ).toBeNull();
  });

  it("clears every goal for one loop and rejects results from before the reset", () => {
    const result = {
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({})],
    };
    saveLoopOptimizationResult(result);
    saveLoopOptimizationResult({
      ...result,
      recommendations: [recommendation({ captain: "Khan", r1_kill_rate: 0.8 })],
    });
    saveLoopOptimizationResult({
      ...result,
      context: { ...context, goalId: "no_hits" },
    });
    const otherLoop = saveLoopOptimizationResult({
      ...result,
      context: { ...context, loopId: "actian-variant" },
    }).record;
    const otherProfile = saveLoopOptimizationResult({
      ...result,
      profileId: "p2",
    }).record;
    savePendingLoopRun("p1", context);

    resetLoopLadder("p1", "actian");

    expect(listLoopRecords("p1")).toEqual([otherLoop]);
    expect(listLoopRecords("p2")).toEqual([otherProfile]);
    expect(loadPendingLoopRun("p1")).toBeNull();
    expect(saveLoopOptimizationResult(result)).toMatchObject({
      saved: false,
      reason: "ladder_reset",
    });
    const ladderRevision = getLoopLadderRevision("p1", "actian");
    expect(
      saveLoopOptimizationResult({
        ...result,
        context: { ...context, ladderRevision },
      }).saved,
    ).toBe(true);
  });

  it("does not record a best set on a ship the loop requires you not to use", () => {
    const outcome = saveLoopOptimizationResult({
      profileId: "p1",
      context: { ...context, shipPolicy: "required" },
      shipId: "uss_enterprise",
      shipTier: 9,
      shipLevel: 45,
      recommendations: [recommendation({ r1_kill_rate: 0.99 })],
    });

    expect(outcome.saved).toBe(false);
    expect(outcome.reason).toBe("off_policy_ship");
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "one_round"),
    ).toBeNull();
  });

  it("discards a pending Enhanced Cruiser run from the old mixed ladder", () => {
    const legacyContext = {
      ...context,
      loopId: "xindi-aquatic",
      targetName: "Xindi-Aquatic Enhanced Cruiser",
    };
    savePendingLoopRun("p1", legacyContext);

    expect(loadPendingLoopRun("p1")).toBeNull();
    expect(
      saveLoopOptimizationResult({
        profileId: "p1",
        context: legacyContext,
        shipId: "mantis",
        shipTier: 5,
        shipLevel: 25,
        recommendations: [recommendation({})],
      }),
    ).toMatchObject({ saved: false, reason: "target_moved" });
    expect(listLoopRecords("p1")).toEqual([]);
  });

  it("discards a pending Borg Type 03 run from the old Borg solo armadas ladder", () => {
    const legacyContext = {
      ...context,
      loopId: "borg-solo-armadas",
      targetId: "125194787",
      targetName: "Borg Type 03.1",
      targetLevel: 44,
    };
    savePendingLoopRun("p1", legacyContext);

    expect(loadPendingLoopRun("p1")).toBeNull();
    expect(
      saveLoopOptimizationResult({
        profileId: "p1",
        context: legacyContext,
        shipId: "ss_revenant",
        shipTier: 6,
        shipLevel: 30,
        recommendations: [recommendation({})],
      }),
    ).toMatchObject({ saved: false, reason: "target_moved" });
    expect(listLoopRecords("p1")).toEqual([]);
  });

  it("discards a pending Borg Polygon run from the old Borg solo armadas ladder", () => {
    const legacyContext = {
      ...context,
      loopId: "borg-solo-armadas",
      targetId: "1063917329",
      targetName: "Borg Polygon 1.2",
      targetLevel: 66,
    };
    savePendingLoopRun("p1", legacyContext);

    expect(loadPendingLoopRun("p1")).toBeNull();
    expect(
      saveLoopOptimizationResult({
        profileId: "p1",
        context: legacyContext,
        shipId: "ss_revenant",
        shipTier: 6,
        shipLevel: 30,
        recommendations: [recommendation({})],
      }),
    ).toMatchObject({ saved: false, reason: "target_moved" });
    expect(listLoopRecords("p1")).toEqual([]);
  });

  it("reports a persistence failure as an improvement that could not be stored", () => {
    saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({ r1_kill_rate: 0.5 })],
    });
    // The test environment may supply an in-memory store without Storage.prototype.
    const setItem = vi.fn(() => {
      throw new Error("QuotaExceededError");
    });
    vi.stubGlobal("localStorage", {
      getItem: localStorage.getItem.bind(localStorage),
      setItem,
    });
    try {
      const outcome = saveLoopOptimizationResult({
        profileId: "p1",
        context,
        shipId: "mantis",
        shipTier: 5,
        shipLevel: 25,
        recommendations: [recommendation({ r1_kill_rate: 0.95 })],
      });
      expect(setItem).toHaveBeenCalledOnce();
      expect(outcome.saved).toBe(false);
      // The distinction that matters: it *was* better, storage just refused it.
      expect(outcome.improved).toBe(true);
      expect(outcome.reason).toBe("storage_failed");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

function record(overrides: Partial<LoopBestRecord> = {}): LoopBestRecord {
  return {
    id: "r1",
    loopId: "actian",
    targetId: "apex-49",
    targetName: "Actian Apex",
    targetLevel: 49,
    goalId: "one_round",
    shipId: "mantis",
    shipTier: 5,
    shipLevel: 25,
    crew: { captain: "Khan", bridge: ["A", "B"], belowDecks: ["C"] },
    winRate: 0.9,
    winRateCiLow: 0.88,
    winRateCiHigh: 0.92,
    roundOneKillRate: 0.5,
    roundOneKillRateCiLow: 0.45,
    roundOneKillRateCiHigh: 0.55,
    averageHullRemaining: 0.7,
    averageHullRemainingCiLow: 0.68,
    averageHullRemainingCiHigh: 0.72,
    averageDefenderHullRemaining: 0.1,
    averageDefenderHullRemainingCiLow: 0.08,
    averageDefenderHullRemainingCiHigh: 0.12,
    recordedAt: "2026-07-24T00:00:00.000Z",
    ...overrides,
  };
}

describe("isGenuineImprovement", () => {
  it("accepts the first record for a rung", () => {
    expect(isGenuineImprovement(record(), null)).toBe(true);
  });

  it("accepts a candidate whose interval sits entirely above the incumbent's", () => {
    const incumbent = record({
      roundOneKillRate: 0.5,
      roundOneKillRateCiLow: 0.45,
      roundOneKillRateCiHigh: 0.55,
    });
    const candidate = record({
      id: "r2",
      roundOneKillRate: 0.8,
      roundOneKillRateCiLow: 0.75,
      roundOneKillRateCiHigh: 0.85,
    });
    expect(isGenuineImprovement(candidate, incumbent)).toBe(true);
  });

  it("rejects a candidate whose interval sits entirely below the incumbent's", () => {
    const incumbent = record({
      roundOneKillRate: 0.8,
      roundOneKillRateCiLow: 0.75,
      roundOneKillRateCiHigh: 0.85,
    });
    const candidate = record({
      id: "r2",
      roundOneKillRate: 0.5,
      roundOneKillRateCiLow: 0.45,
      roundOneKillRateCiHigh: 0.55,
    });
    expect(isGenuineImprovement(candidate, incumbent)).toBe(false);
  });

  it("accepts a better point estimate on overlapping intervals at comparable sampling", () => {
    const incumbent = record({ simsPerCrew: 5000 });
    const candidate = record({
      id: "r2",
      roundOneKillRate: 0.54,
      simsPerCrew: 5000,
    });
    expect(isGenuineImprovement(candidate, incumbent)).toBe(true);
  });

  it("refuses a thinly-sampled challenger that only wins on a noisy point estimate", () => {
    const incumbent = record({ simsPerCrew: 20000 });
    const candidate = record({
      id: "r2",
      roundOneKillRate: 0.54,
      simsPerCrew: 200,
    });
    expect(isGenuineImprovement(candidate, incumbent)).toBe(false);
  });

  it("does not credit a zero-trial row with the requested simulation budget", () => {
    const incumbent = record({ trialsRun: 5000 });
    const candidate = record({
      roundOneKillRate: 0.9,
      roundOneKillRateCiLow: 0.9,
      roundOneKillRateCiHigh: 0.9,
      trialsRun: 0,
      simsPerCrew: 5000,
    });
    expect(isGenuineImprovement(candidate, incumbent)).toBe(false);
  });

  it("uses the goal's tie-breaks and ignores recency when all scores tie", () => {
    const incumbent = record({ simsPerCrew: 5000 });
    const later = {
      ...incumbent,
      id: "r2",
      recordedAt: "2026-08-01T00:00:00.000Z",
    };
    expect(isGenuineImprovement(later, incumbent)).toBe(false);
    expect(isGenuineImprovement({ ...later, winRate: 0.91 }, incumbent)).toBe(
      true,
    );
    expect(
      isGenuineImprovement(
        { ...later, winRate: 0.91, trialsRun: 200 },
        incumbent,
      ),
    ).toBe(false);
  });

  it("lets a rigorous run overturn a lucky low-sim best", () => {
    // The regression this gate exists for: a 200-sim fluke previously locked the
    // rung permanently, because a raw point-estimate comparison had no way to know
    // the new run was better sampled.
    const lucky = record({
      roundOneKillRate: 0.62,
      roundOneKillRateCiLow: 0.4,
      roundOneKillRateCiHigh: 0.84,
      simsPerCrew: 200,
    });
    const rigorous = record({
      id: "r2",
      roundOneKillRate: 0.86,
      roundOneKillRateCiLow: 0.85,
      roundOneKillRateCiHigh: 0.87,
      simsPerCrew: 20000,
    });
    expect(isGenuineImprovement(rigorous, lucky)).toBe(true);
  });
});

describe("primaryMetricForGoal", () => {
  it.each<[LoopGoalId, number]>([
    ["one_round", 0.5],
    ["no_hits", 0.9],
    ["hull_remaining", 0.7],
    ["smallest_ship", 0.9],
    ["damage_dealt", 0.9],
  ])("uses the goal's own metric for %s", (goalId, expected) => {
    expect(primaryMetricForGoal(goalId, record({ goalId })).value).toBeCloseTo(
      expected,
      6,
    );
  });

  it("inverts defender hull for damage dealt, swapping interval bounds", () => {
    const metric = primaryMetricForGoal(
      "damage_dealt",
      record({ goalId: "damage_dealt" }),
    );
    expect(metric.value).toBeCloseTo(0.9, 6);
    expect(metric.ciLow).toBeCloseTo(0.88, 6);
    expect(metric.ciHigh).toBeCloseTo(0.92, 6);
  });

  it("prefers chain success for the grind goal and falls back to win rate", () => {
    const withChain = record({
      goalId: "kills_per_hull",
      chainSuccessRate: 0.42,
      chainSuccessRateCiLow: 0.4,
      chainSuccessRateCiHigh: 0.44,
    });
    expect(primaryMetricForGoal("kills_per_hull", withChain).value).toBeCloseTo(
      0.42,
      6,
    );
    expect(
      primaryMetricForGoal(
        "kills_per_hull",
        record({ goalId: "kills_per_hull" }),
      ).value,
    ).toBeCloseTo(0.9, 6);
  });

  it("#415 saves farming loot metrics and lets higher expected loot replace an equal-survival crew", () => {
    const farmingCtx: LoopRunContext = {
      ...context,
      loopId: "xindi-aquatic",
      loopName: "Xindi-Aquatic",
      targetId: "3919830203",
      targetName: "Xindi-Aquatic Cruiser",
      targetLevel: 62,
      goalId: "farming_loot",
      shipId: "enterprise_nx_01",
      shipPolicy: "required",
      specialtyShipIds: ["enterprise_nx_01"],
    };
    const kangRec = recommendation({
      captain: "Kang",
      win_rate: 1,
      win_rate_ci_low: 0.99,
      win_rate_ci_high: 1,
      avg_hull_remaining: 0.85,
      chain: {
        kills_target: 4,
        secondary_objective: "max_expected_loot",
        primary_success_rate: 1,
        primary_ci_low: 0.99,
        primary_ci_high: 1,
        secondary_mean_given_primary: 4_434_094,
        secondary_ci_low: 4_434_094,
        secondary_ci_high: 4_434_094,
        n_primary_successes: 100,
        ending_hull_mean_given_primary: 0.85,
        loot: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_mean: 4_434_094,
          expected_loot_ci_low: 4_434_094,
          expected_loot_ci_high: 4_434_094,
          base_drop_per_kill: 1_108_523.5,
          loot_multiplier: 1,
          cargo_capacity: 25_000_000,
          cargo_capped: false,
          loot_sources: [],
        },
      },
    });
    const archerRec = recommendation({
      captain: "Jonathan Archer",
      win_rate: 1,
      win_rate_ci_low: 0.99,
      win_rate_ci_high: 1,
      avg_hull_remaining: 0.8,
      chain: {
        kills_target: 4,
        secondary_objective: "max_expected_loot",
        primary_success_rate: 1,
        primary_ci_low: 0.99,
        primary_ci_high: 1,
        secondary_mean_given_primary: 17_736_376,
        secondary_ci_low: 17_736_376,
        secondary_ci_high: 17_736_376,
        n_primary_successes: 100,
        ending_hull_mean_given_primary: 0.8,
        loot: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_mean: 17_736_376,
          expected_loot_ci_low: 17_736_376,
          expected_loot_ci_high: 17_736_376,
          base_drop_per_kill: 1_108_523.5,
          loot_multiplier: 4,
          cargo_capacity: 25_000_000,
          cargo_capped: false,
          loot_sources: ["Jonathan Archer (+300% loot)"],
        },
      },
    });

    const first = saveLoopOptimizationResult({
      profileId: "p1",
      context: farmingCtx,
      shipId: "enterprise_nx_01",
      shipTier: 12,
      shipLevel: 60,
      recommendations: [kangRec],
      simsPerCrew: 500,
    });
    expect(first.saved).toBe(true);
    expect(first.record?.chainLootResourceName).toBe("Tech Module");
    expect(first.record?.chainExpectedLoot).toBeCloseTo(4_434_094, 0);

    const improved = saveLoopOptimizationResult({
      profileId: "p1",
      context: farmingCtx,
      shipId: "enterprise_nx_01",
      shipTier: 12,
      shipLevel: 60,
      recommendations: [archerRec],
      simsPerCrew: 500,
    });
    expect(improved.saved).toBe(true);
    const best = getLoopBestRecord(
      "p1",
      "xindi-aquatic",
      "3919830203",
      "farming_loot",
    );
    expect(best?.crew.captain).toBe("Jonathan Archer");
    expect(best?.chainExpectedLoot).toBeCloseTo(17_736_376, 0);
    expect(best?.chainEndingHull).toBeCloseTo(0.8, 6);
  });
});

describe("schema migration", () => {
  const KEY = "kobayashi_loops_workspace_v1:p1";

  function writeV1(): void {
    localStorage.setItem(
      KEY,
      JSON.stringify({
        version: 1,
        records: {
          "actian|apex-49|one_round": [
            {
              id: "old",
              loopId: "actian",
              targetId: "apex-49",
              targetName: "Actian Apex",
              targetLevel: 49,
              goalId: "one_round",
              shipId: "mantis",
              shipTier: 4,
              shipLevel: 20,
              crew: { captain: "Khan", bridge: ["A", "B"], belowDecks: ["C"] },
              winRate: 0.8,
              roundOneKillRate: 0.6,
              averageHullRemaining: 0.5,
              averageDefenderHullRemaining: 0.2,
              recordedAt: "2026-07-01T00:00:00.000Z",
            },
          ],
        },
      }),
    );
  }

  beforeEach(() => {
    localStorage.clear();
  });

  it("keeps schema-1 bests instead of wiping them", () => {
    writeV1();
    const best = getLoopBestRecord("p1", "actian", "apex-49", "one_round");
    expect(best?.id).toBe("old");
    expect(best?.roundOneKillRate).toBe(0.6);
  });

  it("gives migrated records zero-width intervals and unknown sampling", () => {
    writeV1();
    const best = getLoopBestRecord("p1", "actian", "apex-49", "one_round");
    expect(best?.roundOneKillRateCiLow).toBe(0.6);
    expect(best?.roundOneKillRateCiHigh).toBe(0.6);
    // Unknown sampling must not earn the trust veto.
    expect(best?.simsPerCrew).toBeUndefined();
  });

  it("rewrites storage once so later reads need no migration", () => {
    writeV1();
    getLoopBestRecord("p1", "actian", "apex-49", "one_round");
    expect(JSON.parse(localStorage.getItem(KEY) ?? "{}").version).toBe(2);
  });

  it("moves saved Enhanced Cruiser results and resets each ladder independently", () => {
    const regular = record({
      id: "regular",
      loopId: "xindi-aquatic",
      targetId: "cruiser",
      targetName: "Xindi-Aquatic Cruiser",
    });
    const enhanced = record({
      ...regular,
      id: "enhanced",
      targetId: "enhanced",
      targetName: "Xindi-Aquatic Enhanced Cruiser",
    });
    const alternate = record({
      ...enhanced,
      id: "alternate",
      roundOneKillRate: 0.2,
    });
    const grind = record({
      ...enhanced,
      id: "grind",
      goalId: "kills_per_hull",
    });
    const enhancedLoopId = "xindi-aquatic-enhanced";
    const newResult = record({
      ...enhanced,
      loopId: enhancedLoopId,
      id: "new-result",
    });
    const unrelated = record();
    localStorage.setItem(
      KEY,
      JSON.stringify({
        version: 2,
        records: {
          "xindi-aquatic|cruiser|one_round": [regular],
          "xindi-aquatic|enhanced|one_round": [enhanced, alternate],
          "xindi-aquatic|enhanced|kills_per_hull": [grind],
          "xindi-aquatic-enhanced|enhanced|one_round": [newResult],
          "actian|apex-49|one_round": [unrelated],
        },
      }),
    );

    const moved = [enhanced, alternate, grind].map((saved) => ({
      ...saved,
      loopId: enhancedLoopId,
    }));
    expect(listLoopRecords("p1")).toHaveLength(6);
    expect(listLoopRecords("p1")).toEqual(
      expect.arrayContaining([...moved, newResult, regular, unrelated]),
    );
    expect(
      getLoopBestRecord("p1", "xindi-aquatic", "enhanced", "one_round"),
    ).toBeNull();
    expect(
      getLoopBestRecord("p1", enhancedLoopId, "enhanced", "kills_per_hull"),
    ).toEqual(moved[2]);

    const migrated = localStorage.getItem(KEY);
    resetLoopLadder("p1", "xindi-aquatic");
    expect(
      getLoopBestRecord("p1", enhancedLoopId, "enhanced", "kills_per_hull"),
    ).toEqual(moved[2]);
    expect(getLoopLadderRevision("p1", enhancedLoopId)).toBe(0);

    localStorage.setItem(KEY, migrated ?? "");
    resetLoopLadder("p1", enhancedLoopId);
    expect(listLoopRecords("p1")).toEqual([regular, unrelated]);
    expect(getLoopLadderRevision("p1", "xindi-aquatic")).toBe(0);
  });

  it("moves saved Borg Type 03 and Borg Polygon results from BRG Solo Armadas to the QC Continuum loops", () => {
    const sphere = record({
      id: "sphere",
      loopId: "borg-solo-armadas",
      targetId: "3479229573",
      targetName: "Borg Sphere",
      targetLevel: 35,
    });
    const type030 = record({
      id: "type030",
      loopId: "borg-solo-armadas",
      targetId: "709781707",
      targetName: "Borg Type 03.0",
      targetLevel: 42,
    });
    const type031 = record({
      id: "type031",
      loopId: "borg-solo-armadas",
      targetId: "125194787",
      targetName: "Borg Type 03.1",
      targetLevel: 44,
    });
    const type032 = record({
      id: "type032",
      loopId: "borg-solo-armadas",
      targetId: "970413135",
      targetName: "Borg Type 03.2",
      targetLevel: 54,
    });
    const polygon10 = record({
      id: "polygon10",
      loopId: "borg-solo-armadas",
      targetId: "1366188504",
      targetName: "Borg Polygon 1.0",
      targetLevel: 42,
    });
    const polygon11 = record({
      id: "polygon11",
      loopId: "borg-solo-armadas",
      targetId: "349605756",
      targetName: "Borg Polygon 1.1",
      targetLevel: 44,
    });
    const polygon12 = record({
      id: "polygon12",
      loopId: "borg-solo-armadas",
      targetId: "1063917329",
      targetName: "Borg Polygon 1.2",
      targetLevel: 66,
    });
    const soloLoopId = "ss-revenant-q-continuum-solo-armadas";
    const groupLoopId = "qc-continuum-group-armadas";
    localStorage.setItem(
      KEY,
      JSON.stringify({
        version: 2,
        records: {
          "borg-solo-armadas|3479229573|one_round": [sphere],
          "borg-solo-armadas|709781707|one_round": [type030],
          "borg-solo-armadas|125194787|one_round": [type031],
          "borg-solo-armadas|970413135|one_round": [type032],
          "borg-solo-armadas|1366188504|one_round": [polygon10],
          "borg-solo-armadas|349605756|one_round": [polygon11],
          "borg-solo-armadas|1063917329|one_round": [polygon12],
        },
      }),
    );

    expect(
      getLoopBestRecord("p1", "borg-solo-armadas", "3479229573", "one_round"),
    ).toEqual(sphere);
    expect(
      getLoopBestRecord("p1", "borg-solo-armadas", "125194787", "one_round"),
    ).toBeNull();
    expect(
      getLoopBestRecord("p1", "borg-solo-armadas", "1063917329", "one_round"),
    ).toBeNull();
    expect(
      getLoopBestRecord("p1", soloLoopId, "709781707", "one_round"),
    ).toEqual({ ...type030, loopId: soloLoopId });
    expect(
      getLoopBestRecord("p1", soloLoopId, "125194787", "one_round"),
    ).toEqual({ ...type031, loopId: soloLoopId });
    expect(
      getLoopBestRecord("p1", soloLoopId, "970413135", "one_round"),
    ).toEqual({ ...type032, loopId: soloLoopId });
    expect(
      getLoopBestRecord("p1", groupLoopId, "1366188504", "one_round"),
    ).toEqual({ ...polygon10, loopId: groupLoopId });
    expect(
      getLoopBestRecord("p1", groupLoopId, "349605756", "one_round"),
    ).toEqual({ ...polygon11, loopId: groupLoopId });
    expect(
      getLoopBestRecord("p1", groupLoopId, "1063917329", "one_round"),
    ).toEqual({ ...polygon12, loopId: groupLoopId });
  });

  it("falls back to empty for an unrecognised schema rather than guessing", () => {
    localStorage.setItem(KEY, JSON.stringify({ version: 99, records: {} }));
    expect(
      getLoopBestRecord("p1", "actian", "apex-49", "one_round"),
    ).toBeNull();
  });
});

describe("finalists for the nearby-level test", () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
  });

  const crewNamed = (captain: string, r1: number) =>
    recommendation({ captain, r1_kill_rate: r1, bridge: ["B1", "B2"] });

  it("ranks finalists by the goal, best first, with the saved crew leading", () => {
    const recommendations = [
      crewNamed("low", 0.2),
      crewNamed("high", 0.9),
      crewNamed("mid", 0.5),
    ];
    const finalists = chooseLoopFinalists("one_round", recommendations);
    expect(finalists.map((crew) => crew.captain)).toEqual([
      "high",
      "mid",
      "low",
    ]);

    const saved = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations,
    });
    expect(saved.record?.crew.captain).toBe("high");
    expect(saved.record?.finalists?.[0]).toEqual({
      captain: "high",
      bridge: ["B1", "B2"],
      belowDecks: ["The Doctor"],
    });
  });

  it("keeps distinct finalists only, capped at ten", () => {
    const recommendations = [
      ...Array.from({ length: 14 }, (_, i) =>
        crewNamed(`crew-${i}`, 0.9 - i * 0.01),
      ),
      crewNamed("crew-0", 0.9),
    ];
    const finalists = chooseLoopFinalists("one_round", recommendations);
    expect(finalists).toHaveLength(10);
    expect(new Set(finalists.map((crew) => crew.captain)).size).toBe(10);
  });

  it("stores the run's scenario only when it is not the default", () => {
    const withScenario = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({ r1_kill_rate: 0.7 })],
      scenario: {
        supportBuffs: ["cerritos_support", " "],
        enemyType: "solo_armadas",
        waveDefense: false,
      },
    });
    expect(withScenario.record?.scenario).toEqual({
      supportBuffs: ["cerritos_support"],
      enemyType: "solo_armadas",
    });

    localStorage.clear();
    const plain = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [recommendation({ r1_kill_rate: 0.7 })],
      scenario: { supportBuffs: [], waveDefense: false },
    });
    expect(plain.record).not.toHaveProperty("scenario");
  });

  it("offers the saved best, then its finalists, then other alternates on the same ship", () => {
    saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [crewNamed("older", 0.6)],
    });
    saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 5,
      shipLevel: 25,
      recommendations: [crewNamed("best", 0.95), crewNamed("runner", 0.9)],
    });
    // Same crew name on a different hull must not be tested on this ship.
    const otherShip = saveLoopOptimizationResult({
      profileId: "p1",
      context,
      shipId: "mantis",
      shipTier: 6,
      shipLevel: 30,
      recommendations: [crewNamed("other-hull", 0.4)],
    });
    expect(otherShip.saved).toBe(false);

    const candidates = getLoopHeadroomCrews(
      "p1",
      context.loopId,
      context.targetId,
      context.goalId,
    );
    expect(candidates?.best.crew.captain).toBe("best");
    expect(candidates?.crews.map((crew) => crew.captain)).toEqual([
      "best",
      "runner",
      "older",
    ]);
  });

  it("works for records that predate finalists", () => {
    localStorage.setItem(
      "kobayashi_loops_workspace_v1:p1",
      JSON.stringify({
        version: 2,
        records: {
          "actian|apex-49|one_round": [
            {
              id: "legacy",
              loopId: "actian",
              targetId: "apex-49",
              targetName: "Actian Apex",
              targetLevel: 49,
              goalId: "one_round",
              shipId: "mantis",
              shipTier: 5,
              shipLevel: 25,
              crew: { captain: "Khan", bridge: ["A", "B"], belowDecks: [] },
              winRate: 1,
              winRateCiLow: 1,
              winRateCiHigh: 1,
              roundOneKillRate: 0.8,
              roundOneKillRateCiLow: 0.8,
              roundOneKillRateCiHigh: 0.8,
              averageHullRemaining: 0.9,
              averageHullRemainingCiLow: 0.9,
              averageHullRemainingCiHigh: 0.9,
              averageDefenderHullRemaining: 0,
              averageDefenderHullRemainingCiLow: 0,
              averageDefenderHullRemainingCiHigh: 0,
              recordedAt: "2026-11-20T00:00:00Z",
            },
          ],
        },
      }),
    );
    const candidates = getLoopHeadroomCrews(
      "p1",
      "actian",
      "apex-49",
      "one_round",
    );
    expect(candidates?.crews).toEqual([
      { captain: "Khan", bridge: ["A", "B"], belowDecks: [] },
    ]);
  });

  it("returns null for a rung with no saved result", () => {
    expect(
      getLoopHeadroomCrews("p1", "actian", "apex-49", "one_round"),
    ).toBeNull();
  });
});
