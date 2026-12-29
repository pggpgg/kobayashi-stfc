import type {
  ChainGrindRequestBody,
  HeadroomCell,
  HeadroomRequest,
  HeadroomResponse,
} from "./api";
import { RUNG_CLEAR_CI_LOW_THRESHOLD } from "./loopRungStatus";
import { isTransogenLoop, type LoopGoalId } from "./loopsCatalog";
import type {
  LoopBestRecord,
  LoopCrewSnapshot,
  MetricCi,
} from "./loopsWorkspaceStorage";
import {
  miningDefenseFields,
  retainSupportBuffsForShip,
  SQUALL_DEFENSES_ID,
} from "./supportBuffs";

/**
 * Nearby-level test ("ladder headroom"): how far up the loop's ladder does each finalist still
 * win? A crew that clears its target rung with margin is less likely to lose in the game, where
 * the simulator has modeling gaps, than one that only just clears it.
 *
 * Everything here is presentation and request construction. The server only evaluates crews;
 * nothing in this module changes how crews are searched or ranked.
 */

/** Default window: two rungs below the target, three above, where they exist. */
export const HEADROOM_RUNGS_BELOW = 2;
export const HEADROOM_RUNGS_ABOVE = 3;

/**
 * Mirrors the server's `MAX_HEADROOM_*` limits in `src/server/api/requests.rs`. The server
 * rejects (HTTP 400) rather than clamps, so the request is sized to fit before it is sent.
 */
export const HEADROOM_MAX_CREWS = 10;
export const HEADROOM_MAX_RUNGS = 8;
export const HEADROOM_MIN_SIMS = 100;
export const HEADROOM_MAX_SIMS = 20_000;
export const HEADROOM_MAX_FIGHTS = 3_000_000;
/** Trials per crew per rung when the budget allows: tighter than a typical optimize run. */
export const HEADROOM_PREFERRED_SIMS = 3_000;

export interface HeadroomRungRef {
  id: string;
  level: number;
}

export interface HeadroomWindow<T extends HeadroomRungRef> {
  rungs: T[];
  /** Index of the target rung within `rungs`. */
  targetIndex: number;
}

/**
 * The target rung and its neighbors, ascending. `ascending` must be in climb order (lowest
 * level first). Returns null when the target is not on the ladder.
 */
export function headroomWindow<T extends HeadroomRungRef>(
  ascending: readonly T[],
  targetId: string,
  below = HEADROOM_RUNGS_BELOW,
  above = HEADROOM_RUNGS_ABOVE,
): HeadroomWindow<T> | null {
  const index = ascending.findIndex((rung) => rung.id === targetId);
  if (index < 0) return null;
  const start = Math.max(0, index - Math.max(0, below));
  const end = Math.min(ascending.length, index + Math.max(0, above) + 1);
  return { rungs: ascending.slice(start, end), targetIndex: index - start };
}

/**
 * Trials per crew per rung that keep the request inside the server's total-fight budget.
 * A chain trial fights up to `chainKills` times, so the budget counts links, not trials.
 */
export function headroomSimsFor(
  crews: number,
  rungs: number,
  chainKills: number | null,
  preferred = HEADROOM_PREFERRED_SIMS,
): number {
  const links = Math.max(1, chainKills ?? 1);
  const cap = Math.floor(
    HEADROOM_MAX_FIGHTS / Math.max(1, crews) / Math.max(1, rungs) / links,
  );
  return Math.max(
    HEADROOM_MIN_SIMS,
    Math.min(preferred, cap, HEADROOM_MAX_SIMS),
  );
}

function crewToRequest(crew: LoopCrewSnapshot, belowDecksSlots: number) {
  return {
    captain: crew.captain,
    bridge: [crew.bridge[0] ?? null, crew.bridge[1] ?? null],
    below_deck: Array.from({ length: belowDecksSlots }, (_, index) => {
      const name = crew.belowDecks[index];
      return name != null && name.trim() !== "" ? name : null;
    }),
  };
}

/**
 * Build the request that replays `record`'s scenario — ship, tier and level, support buffs,
 * engagement, and the chain grind when the goal used one — against `rungIds`.
 *
 * The chain comes from what the record measured (`chainKillsTarget`) rather than from the goal,
 * so a manual run with a non-default kill count is replayed faithfully.
 */
export function buildHeadroomRequest(args: {
  record: LoopBestRecord;
  crews: readonly LoopCrewSnapshot[];
  rungIds: readonly string[];
}): HeadroomRequest {
  const { record } = args;
  const crews = args.crews.slice(0, HEADROOM_MAX_CREWS);
  const rungIds = args.rungIds.slice(0, HEADROOM_MAX_RUNGS);
  // Match the seat count the optimize run resolved; the saved crews carry it.
  const belowDecksSlots = Math.min(
    7,
    Math.max(0, ...crews.map((crew) => crew.belowDecks.length)),
  );
  const chainKills = record.chainKillsTarget ?? null;
  const chain: ChainGrindRequestBody | undefined =
    chainKills != null && chainKills > 0
      ? {
          enabled: true,
          kills_target: chainKills,
          ...(record.chainSecondaryObjective
            ? { secondary: record.chainSecondaryObjective }
            : {}),
        }
      : undefined;
  const scenario = record.scenario;
  const headroomSupportBuffs = retainSupportBuffsForShip(
    scenario?.supportBuffs ?? [],
    record.shipId,
  );
  return {
    ship: record.shipId,
    ...miningDefenseFields(
      isTransogenLoop(record.loopId) ||
        headroomSupportBuffs.includes(SQUALL_DEFENSES_ID),
    ),
    ship_tier: record.shipTier,
    ship_level: record.shipLevel,
    hostiles: [...rungIds],
    crews: crews.map((crew) => crewToRequest(crew, belowDecksSlots)),
    num_sims: headroomSimsFor(crews.length, rungIds.length, chainKills),
    below_decks_slots: belowDecksSlots,
    ...(chain ? { chain } : {}),
    ...(headroomSupportBuffs.length > 0
      ? { support_buffs: headroomSupportBuffs }
      : {}),
    ...(scenario?.enemyType ? { enemy_type: scenario.enemyType } : {}),
    ...(scenario?.waveDefense ? { wave_defense: true } : {}),
  };
}

function interval(value: number, low: number, high: number): MetricCi {
  return { value, ciLow: low, ciHigh: high };
}

/**
 * The goal's own metric for one cell, with its interval — the same quantity
 * `primaryMetricForGoal` reads off a saved record, so "clears" here means what it means on the
 * ladder. Under a chain grind the server's `win_rate` is the chain success rate.
 */
export function headroomCellMetric(
  goalId: LoopGoalId,
  cell: HeadroomCell,
): MetricCi {
  switch (goalId) {
    case "hull_remaining":
      return interval(
        cell.avg_hull_remaining,
        cell.avg_hull_remaining_ci_low,
        cell.avg_hull_remaining_ci_high,
      );
    case "one_round":
      return interval(
        cell.r1_kill_rate,
        cell.r1_kill_rate_ci_low,
        cell.r1_kill_rate_ci_high,
      );
    case "damage_dealt":
      return interval(
        1 - cell.avg_defender_hull_remaining,
        1 - cell.avg_defender_hull_remaining_ci_high,
        1 - cell.avg_defender_hull_remaining_ci_low,
      );
    default:
      return interval(
        cell.win_rate,
        cell.win_rate_ci_low,
        cell.win_rate_ci_high,
      );
  }
}

/** Column heading for the metric a goal is judged on. */
export function headroomMetricLabel(
  goalId: LoopGoalId,
  chainKills: number | null,
): string {
  switch (goalId) {
    case "hull_remaining":
      return "Hull remaining";
    case "one_round":
      return "Round-1 kill rate";
    case "damage_dealt":
      return "Damage dealt";
    case "kills_per_hull":
    case "farming_loot":
      return chainKills != null ? `${chainKills}-kill chain` : "Chain success";
    default:
      return "Win rate";
  }
}

export interface HeadroomRungView<T extends HeadroomRungRef = HeadroomRungRef> {
  rung: T;
  isTarget: boolean;
}

export interface HeadroomCellView {
  cell: HeadroomCell;
  metric: MetricCi;
  /** Lower confidence bound meets the goal's clearance bar (same bar as the ladder badges). */
  cleared: boolean;
}

export interface HeadroomRowView {
  /** Position in the request's `crews`; lets the caller map back to the saved crew. */
  inputIndex: number;
  captain: string;
  bridge: string[];
  belowDecks: string[];
  cells: HeadroomCellView[];
  /**
   * Highest rung cleared **continuously from the target upward**; null when the target itself
   * is missed. A crew that fails a middle rung but clears one above it is not credited with the
   * higher one: the claim is "wins through here", not "won once somewhere up there".
   */
  clearsThroughIndex: number | null;
  /** Rungs above the target cleared in that unbroken run (0 = clears the target only). */
  stepsAboveTarget: number | null;
}

export interface HeadroomReport<T extends HeadroomRungRef = HeadroomRungRef> {
  rungs: HeadroomRungView<T>[];
  targetIndex: number;
  goalId: LoopGoalId;
  metricLabel: string;
  /** Lower-bound bar a cell must meet to count as cleared. */
  threshold: number;
  /** Most margin first. */
  rows: HeadroomRowView[];
  numSims: number;
  chainKills: number | null;
  warnings: string[];
}

/**
 * Turn the server's crew × rung matrix into per-crew rows, ordered by margin.
 *
 * Order: clears the target, then rungs cleared above it, then the mean metric from the target
 * up (so two crews that stop at the same rung are separated by how comfortably they get
 * there), then the target's lower bound.
 */
export function analyzeHeadroom<T extends HeadroomRungRef>(args: {
  goalId: LoopGoalId;
  response: HeadroomResponse;
  rungs: readonly T[];
  targetIndex: number;
}): HeadroomReport<T> {
  const { goalId, response, rungs, targetIndex } = args;
  const threshold = RUNG_CLEAR_CI_LOW_THRESHOLD[goalId];
  const rows: HeadroomRowView[] = response.crews.map((crew) => {
    const cells: HeadroomCellView[] = rungs.map((_, rungIndex) => {
      const cell = crew.cells[rungIndex];
      const metric = headroomCellMetric(goalId, cell);
      return { cell, metric, cleared: metric.ciLow >= threshold };
    });
    let clearsThroughIndex: number | null = null;
    if (cells[targetIndex]?.cleared) {
      let top = targetIndex;
      while (cells[top + 1]?.cleared) top += 1;
      clearsThroughIndex = top;
    }
    return {
      inputIndex: crew.input_index,
      captain: crew.captain,
      bridge: crew.bridge,
      belowDecks: crew.below_decks,
      cells,
      clearsThroughIndex,
      stepsAboveTarget:
        clearsThroughIndex == null ? null : clearsThroughIndex - targetIndex,
    };
  });

  const margin = (row: HeadroomRowView): number => {
    const upper = row.cells.slice(targetIndex);
    return upper.length === 0
      ? 0
      : upper.reduce((sum, c) => sum + c.metric.value, 0) / upper.length;
  };
  rows.sort(
    (a, b) =>
      Number(b.clearsThroughIndex != null) -
        Number(a.clearsThroughIndex != null) ||
      (b.stepsAboveTarget ?? -1) - (a.stepsAboveTarget ?? -1) ||
      margin(b) - margin(a) ||
      (b.cells[targetIndex]?.metric.ciLow ?? 0) -
        (a.cells[targetIndex]?.metric.ciLow ?? 0) ||
      a.inputIndex - b.inputIndex,
  );

  return {
    rungs: rungs.map((rung, index) => ({
      rung,
      isTarget: index === targetIndex,
    })),
    targetIndex,
    goalId,
    metricLabel: headroomMetricLabel(
      goalId,
      response.chain_kills_target ?? null,
    ),
    threshold,
    rows,
    numSims: response.num_sims,
    chainKills: response.chain_kills_target ?? null,
    warnings: response.warnings ?? [],
  };
}

/** "Clears up to level 44 (+2 rungs)" / "Misses the target level". */
export function describeClearsThrough(
  row: HeadroomRowView,
  rungs: readonly HeadroomRungRef[],
): string {
  if (row.clearsThroughIndex == null) return "Misses the target level";
  const level = rungs[row.clearsThroughIndex]?.level;
  const steps = row.stepsAboveTarget ?? 0;
  if (steps === 0) return `Clears level ${level} only`;
  return `Clears up to level ${level} (+${steps} ${steps === 1 ? "rung" : "rungs"})`;
}
