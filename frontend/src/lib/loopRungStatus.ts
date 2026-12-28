import { type LoopGoalId, SMALLEST_SHIP_MIN_WIN_CI_LOW } from "./loopsCatalog";
import {
  type LoopBestRecord,
  type MetricCi,
  primaryMetricForGoal,
} from "./loopsWorkspaceStorage";

/**
 * Where a rung stands for the player.
 *
 * - `cleared` — measured, and confidently good enough to farm.
 * - `contested` — measured, but not yet convincingly clear.
 * - `stale` — the saved crew needs a new measurement before it can clear the rung.
 * - `untried` — reachable and never run.
 * - `locked` — the rung below is not cleared yet, so this one is likely out of
 *   reach. Advisory only; nothing stops the player running it.
 */
export type RungStatus =
  | "cleared"
  | "contested"
  | "untried"
  | "locked"
  | "stale";

export interface RungStatusInfo {
  status: RungStatus;
  /** The goal's primary metric with its interval, for display. Null when untried. */
  metric: MetricCi | null;
  best: LoopBestRecord | null;
}

/**
 * Bar a rung must clear, applied to the **lower bound** of the goal's primary
 * metric rather than its point estimate — a crew whose interval merely touches the
 * threshold has not demonstrated it can farm the rung repeatably.
 *
 * These thresholds are defaults for the ladder. Win rate and hull remaining
 * both use 70%. Smallest ship measures viability at a lower win rate.
 */
export const RUNG_CLEAR_CI_LOW_THRESHOLD: Record<LoopGoalId, number> = {
  one_round: 0.6,
  damage_dealt: 0.6,
  no_hits: 0.7,
  hull_remaining: 0.7,
  kills_per_hull: 0.6,
  loot_per_hull: 0.7,
  farming_loot: 0.6,
  loot_per_kill: 0.7,
  smallest_ship: SMALLEST_SHIP_MIN_WIN_CI_LOW,
};

export function rungStatus(
  goalId: LoopGoalId,
  best: LoopBestRecord | null,
  reachable: boolean,
): RungStatusInfo {
  if (!best) {
    return {
      status: reachable ? "untried" : "locked",
      metric: null,
      best: null,
    };
  }
  const metric = primaryMetricForGoal(goalId, best);
  const cleared = metric.ciLow >= RUNG_CLEAR_CI_LOW_THRESHOLD[goalId];
  return { status: cleared ? "cleared" : "contested", metric, best };
}

export interface LoopFrontier {
  /** Index of the highest consecutively-cleared rung in climb order; -1 if none. */
  frontierIndex: number;
  /** The rung to attack next, or null when the ladder is fully cleared. */
  nextTargetId: string | null;
  /** Status per target id. */
  statuses: Map<string, RungStatusInfo>;
  clearedCount: number;
}

export interface LoopFrontierOptions {
  /** Null means the current inputs could not be verified. */
  inputFingerprint?: string | null;
  /**
   * When true (e.g. group armadas evaluated solo for damage contribution), a rung
   * does not need to meet the solo-kill clearance bar before climbing onward:
   * all untried rungs stay reachable (never locked) and `frontierIndex` advances
   * across consecutive rungs that have any saved record (`cleared` or `contested`).
   */
  continueOnContested?: boolean;
}

/**
 * Classify a whole ladder and locate the player's frontier.
 *
 * `climbOrderTargetIds` must be **ascending** by level (see
 * `resolveLoopHostilesAscending`) — the display ladder is sorted the other way.
 *
 * Reachability is strictly sequential: a rung counts as reachable only once the one
 * below it is cleared (unless `options.continueOnContested` is true). That is
 * deliberately stricter than reality (a player may well beat rung 5 having skipped
 * rung 4) because its purpose is to answer "where should I spend effort next", and
 * the answer is the first rung that isn't done yet.
 */
export function loopFrontier(
  climbOrderTargetIds: readonly string[],
  bestByTargetId: ReadonlyMap<string, LoopBestRecord | null>,
  goalId: LoopGoalId,
  options?: LoopFrontierOptions,
): LoopFrontier {
  const continueOnContested = options?.continueOnContested === true;
  const statuses = new Map<string, RungStatusInfo>();
  let frontierIndex = -1;
  let reachable = true;
  let clearedCount = 0;

  for (const [index, targetId] of climbOrderTargetIds.entries()) {
    const best = bestByTargetId.get(targetId) ?? null;
    const stale =
      best &&
      options?.inputFingerprint !== undefined &&
      (!options.inputFingerprint ||
        options.inputFingerprint !== best.inputFingerprint);
    const info: RungStatusInfo = stale
      ? { status: "stale", metric: null, best: null }
      : rungStatus(goalId, best, continueOnContested || reachable);
    statuses.set(targetId, info);
    if (info.status === "cleared") {
      clearedCount += 1;
      // Only advance the frontier while the run of cleared rungs is unbroken, so a
      // cleared rung above a contested gap does not overstate progress.
      if (frontierIndex === index - 1) frontierIndex = index;
    } else if (continueOnContested) {
      if (frontierIndex === index - 1 && info.best !== null) {
        frontierIndex = index;
      }
    } else {
      reachable = false;
    }
  }

  const nextTargetId = climbOrderTargetIds[frontierIndex + 1] ?? null;
  return { frontierIndex, nextTargetId, statuses, clearedCount };
}
