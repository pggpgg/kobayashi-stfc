import type { ChainSecondaryObjective, CrewRecommendation } from "./api";
import {
  BORG_SOLO_ARMADAS_LOOP_ID,
  type LoopGoalId,
  loopIdForSavedTarget,
  SMALLEST_SHIP_MIN_WIN_CI_LOW,
  XINDI_AQUATIC_LOOP_ID,
} from "./loopsCatalog";

/**
 * Schema 2 adds confidence intervals, the run settings that produced a record, and
 * data-version provenance. Records written by schema 1 are *migrated*, not
 * discarded — see [`readWorkspace`].
 *
 * The storage key keeps its `_v1` suffix deliberately: the version lives in the
 * `version` field inside the blob, and renaming the key would orphan every existing
 * record, which is the exact data loss this migration exists to avoid.
 */
const STORAGE_VERSION = 2;
const STORAGE_PREFIX = "kobayashi_loops_workspace_v1";
const PENDING_PREFIX = "kobayashi_loops_pending_v1";
const MAX_PRIOR_BESTS = 5;
/** Most finalists kept per record for the nearby-level (headroom) report. */
export const MAX_LOOP_FINALISTS = 10;

/**
 * How much less sampling a challenger may have and still win an overlapping-CI
 * comparison. At 0.5 a 200-sim run cannot displace a 20,000-sim incumbent on a
 * hair's-breadth point-estimate lead.
 */
const OVERLAP_TRUST_RATIO = 0.5;

export interface LoopRunContext {
  loopId: string;
  /** Snapshot taken at handoff, so an older run cannot repopulate a reset ladder. */
  ladderRevision?: number;
  loopName: string;
  targetId: string;
  targetName: string;
  targetLevel: number;
  goalId: LoopGoalId;
  shipId: string;
  shipTier?: number;
  shipLevel?: number;
  shipPolicy: "required" | "recommended" | "open";
  specialtyShipIds: string[];
}

export interface LoopCrewSnapshot {
  captain: string;
  bridge: string[];
  belowDecks: string[];
}

/**
 * Scenario inputs a run used beyond its ship and target, kept so the nearby-level test replays
 * the same fight. Absent fields mean "the server default" — which is exactly what a climb sends.
 */
export interface LoopRunScenario {
  supportBuffs?: string[];
  enemyType?: string;
  waveDefense?: boolean;
}

/** A measured value with its 95% confidence interval. */
export interface MetricCi {
  value: number;
  ciLow: number;
  ciHigh: number;
}

interface LoopMetrics {
  winRate: number;
  winRateCiLow: number;
  winRateCiHigh: number;
  roundOneKillRate: number;
  roundOneKillRateCiLow: number;
  roundOneKillRateCiHigh: number;
  averageHullRemaining: number;
  averageHullRemainingCiLow: number;
  averageHullRemainingCiHigh: number;
  averageDefenderHullRemaining: number;
  averageDefenderHullRemainingCiLow: number;
  averageDefenderHullRemainingCiHigh: number;
  lootPerKill?: CrewRecommendation["loot_per_kill"];
  lootPerHull?: CrewRecommendation["loot_per_hull"];
  chainSuccessRate?: number;
  chainSuccessRateCiLow?: number;
  chainSuccessRateCiHigh?: number;
  chainHullScore?: number;
  chainHullScoreCiLow?: number;
  chainHullScoreCiHigh?: number;
  chainKillsTarget?: number;
  chainSecondaryObjective?: ChainSecondaryObjective;
  /** Mean ending attacker hull fraction [0, 1] conditional on completing the chain. */
  chainEndingHull?: number;
  /** Mean expected primary farming loot collected per sortie (when `max_expected_loot` ran). */
  chainExpectedLoot?: number;
  chainExpectedLootCiLow?: number;
  chainExpectedLootCiHigh?: number;
  chainLootResourceName?: string;
  chainCargoCapped?: boolean;
  /** Trials performed for the selected crew. Zero means no measured depth. */
  trialsRun?: number;
}

export interface LoopBestRecord extends LoopMetrics {
  id: string;
  loopId: string;
  targetId: string;
  targetName: string;
  targetLevel: number;
  goalId: LoopGoalId;
  shipId: string;
  shipTier: number;
  shipLevel: number;
  crew: LoopCrewSnapshot;
  /** Requested budget. Older records may have only this value or neither. */
  simsPerCrew?: number;
  strategy?: string;
  maxCandidates?: number | null;
  /** Schema, engine, catalog and profile from the run. Missing on historical records. */
  inputFingerprint?: string;
  /** Catalog versions in force when this record was measured (cf. PresetProvenance). */
  hostileDataVersion?: string | null;
  shipDataVersion?: string | null;
  /**
   * The top crews of the run that produced this record, best first by the goal's own ranking
   * (the record's `crew` is the first). Optional: records saved before the nearby-level test
   * never captured them.
   */
  finalists?: LoopCrewSnapshot[];
  /** Support buffs / engagement the run used (see [`LoopRunScenario`]). */
  scenario?: LoopRunScenario;
  recordedAt: string;
}

/** Schema-1 record shape, retained so the migration is type-checked. */
type LoopBestRecordV1 = Omit<
  LoopBestRecord,
  | "winRateCiLow"
  | "winRateCiHigh"
  | "roundOneKillRateCiLow"
  | "roundOneKillRateCiHigh"
  | "averageHullRemainingCiLow"
  | "averageHullRemainingCiHigh"
  | "averageDefenderHullRemainingCiLow"
  | "averageDefenderHullRemainingCiHigh"
>;

interface LoopsWorkspaceFile {
  version: number;
  records: Record<string, LoopBestRecord[]>;
  ladderRevisions?: Record<string, number>;
}

function profileKey(profileId: string | null): string {
  return profileId?.trim() || "default";
}

export function loopWorkspaceStorageKey(profileId: string | null): string {
  return `${STORAGE_PREFIX}:${profileKey(profileId)}`;
}

function pendingKey(profileId: string | null): string {
  return `${PENDING_PREFIX}:${profileKey(profileId)}`;
}

function emptyWorkspace(): LoopsWorkspaceFile {
  return { version: STORAGE_VERSION, records: {} };
}

/**
 * Lift a schema-1 record to schema 2 with zero-width confidence intervals.
 *
 * Collapsing the interval onto the point estimate is deliberate: a legacy record's
 * true uncertainty is unknowable, and inventing a width would either shield it from
 * being beaten or make it trivially beatable. Zero width means it is exactly as
 * beatable as its raw number implies, and — because `simsPerCrew` stays undefined —
 * it never earns the low-sampling veto.
 */
function migrateV1Record(v1: LoopBestRecordV1): LoopBestRecord {
  return {
    ...v1,
    winRateCiLow: v1.winRate,
    winRateCiHigh: v1.winRate,
    roundOneKillRateCiLow: v1.roundOneKillRate,
    roundOneKillRateCiHigh: v1.roundOneKillRate,
    averageHullRemainingCiLow: v1.averageHullRemaining,
    averageHullRemainingCiHigh: v1.averageHullRemaining,
    averageDefenderHullRemainingCiLow: v1.averageDefenderHullRemaining,
    averageDefenderHullRemainingCiHigh: v1.averageDefenderHullRemaining,
    ...(v1.chainSuccessRate != null
      ? {
          chainSuccessRateCiLow: v1.chainSuccessRate,
          chainSuccessRateCiHigh: v1.chainSuccessRate,
        }
      : {}),
    ...(v1.chainHullScore != null
      ? {
          chainHullScoreCiLow: v1.chainHullScore,
          chainHullScoreCiHigh: v1.chainHullScore,
        }
      : {}),
    hostileDataVersion: v1.hostileDataVersion ?? null,
    shipDataVersion: v1.shipDataVersion ?? null,
  };
}

/** Re-key records from former mixed ladders without changing their metrics or timestamps. */
function moveSplitLoopRecords(
  workspace: LoopsWorkspaceFile,
): LoopsWorkspaceFile {
  let records: LoopsWorkspaceFile["records"] | undefined;
  for (const [key, saved] of Object.entries(workspace.records)) {
    if (
      (!key.startsWith(`${XINDI_AQUATIC_LOOP_ID}|`) &&
        !key.startsWith(`${BORG_SOLO_ARMADAS_LOOP_ID}|`)) ||
      !Array.isArray(saved)
    )
      continue;
    const retained: LoopBestRecord[] = [];
    for (const result of saved) {
      const loopId = loopIdForSavedTarget(result.loopId, result.targetName);
      if (loopId === result.loopId) {
        retained.push(result);
        continue;
      }
      records ??= { ...workspace.records };
      const destination = recordKey(loopId, result.targetId, result.goalId);
      const existing = records[destination] ?? [];
      if (!existing.some((record) => record.id === result.id)) {
        records[destination] = [...existing, { ...result, loopId }];
      }
    }
    if (records && retained.length < saved.length) {
      if (retained.length) records[key] = retained;
      else delete records[key];
    }
  }
  return records ? { ...workspace, records } : workspace;
}

function readWorkspace(
  profileId: string | null,
  requireValid = false,
): LoopsWorkspaceFile {
  try {
    const raw = localStorage.getItem(loopWorkspaceStorageKey(profileId));
    if (!raw) return emptyWorkspace();
    const parsed = JSON.parse(raw) as LoopsWorkspaceFile;
    if (
      !parsed.records ||
      typeof parsed.records !== "object" ||
      Array.isArray(parsed.records)
    ) {
      throw new Error("Saved ladder results could not be read.");
    }
    if (parsed.version !== 1 && parsed.version !== STORAGE_VERSION) {
      throw new Error("Saved ladder results use an unsupported format.");
    }
    const upgraded =
      parsed.version === 1
        ? {
            ...parsed,
            version: STORAGE_VERSION,
            records: Object.fromEntries(
              Object.entries(parsed.records).map(([key, list]) => [
                key,
                (list as unknown as LoopBestRecordV1[]).map(migrateV1Record),
              ]),
            ),
          }
        : parsed;
    const migrated = moveSplitLoopRecords(upgraded);
    if (migrated !== parsed) {
      try {
        localStorage.setItem(
          loopWorkspaceStorageKey(profileId),
          JSON.stringify(migrated),
        );
      } catch {
        // The updated view is still usable when migration cannot be persisted.
      }
    }
    return migrated;
  } catch (cause) {
    if (requireValid) throw cause;
    return emptyWorkspace();
  }
}

export function getLoopLadderRevision(
  profileId: string | null,
  loopId: string,
): number {
  return readWorkspace(profileId).ladderRevisions?.[loopId] ?? 0;
}

export function resetLoopLadder(
  profileId: string | null,
  loopId: string,
): void {
  const workspace = readWorkspace(profileId, true);
  const records = Object.fromEntries(
    Object.entries(workspace.records).filter(
      ([key]) => !key.startsWith(`${loopId}|`),
    ),
  );
  const ladderRevisions = {
    ...workspace.ladderRevisions,
    [loopId]: (workspace.ladderRevisions?.[loopId] ?? 0) + 1,
  };
  localStorage.setItem(
    loopWorkspaceStorageKey(profileId),
    JSON.stringify({ ...workspace, records, ladderRevisions }),
  );
}

function recordKey(
  loopId: string,
  targetId: string,
  goalId: LoopGoalId,
): string {
  return `${loopId}|${targetId}|${goalId}`;
}

function asStringArray(value: string | string[]): string[] {
  return Array.isArray(value) ? [...value] : value ? [value] : [];
}

function ci(value: number, low?: number, high?: number): MetricCi {
  return { value, ciLow: low ?? value, ciHigh: high ?? value };
}

/** Invert a rate and its interval (bounds swap). */
function invert(metric: MetricCi): MetricCi {
  return {
    value: 1 - metric.value,
    ciLow: 1 - metric.ciHigh,
    ciHigh: 1 - metric.ciLow,
  };
}

/**
 * The rate used for ladder clearance, with its interval.
 *
 * For single-fight loot goals (`loot_per_kill`, `loot_per_hull`), clearance
 * measures wins. Payout in resource units determines the best crew and has its
 * own confidence interval.
 */
export function primaryMetricForGoal(
  goalId: LoopGoalId,
  record: LoopMetrics,
): MetricCi {
  switch (goalId) {
    case "one_round":
      return ci(
        record.roundOneKillRate,
        record.roundOneKillRateCiLow,
        record.roundOneKillRateCiHigh,
      );
    case "damage_dealt":
      return invert(
        ci(
          record.averageDefenderHullRemaining,
          record.averageDefenderHullRemainingCiLow,
          record.averageDefenderHullRemainingCiHigh,
        ),
      );
    case "kills_per_hull":
    case "farming_loot":
      return record.chainSuccessRate != null
        ? ci(
            record.chainSuccessRate,
            record.chainSuccessRateCiLow,
            record.chainSuccessRateCiHigh,
          )
        : ci(record.winRate, record.winRateCiLow, record.winRateCiHigh);
    case "hull_remaining":
      return ci(
        record.averageHullRemaining,
        record.averageHullRemainingCiLow,
        record.averageHullRemainingCiHigh,
      );
    case "no_hits":
    case "loot_per_kill":
    case "loot_per_hull":
    case "smallest_ship":
      return ci(record.winRate, record.winRateCiLow, record.winRateCiHigh);
  }
}

/**
 * A record must rank ahead on its goal. When intervals overlap, also
 * require comparable sampling. Only older records lack per-crew trial counts.
 */
export function isGenuineImprovement(
  candidate: LoopBestRecord,
  incumbent: LoopBestRecord | null,
): boolean {
  if (!incumbent) return true;
  if (compareGoal(candidate, incumbent) >= 0) return false;

  const interval = (row: LoopBestRecord) =>
    row.goalId === "loot_per_kill" && row.lootPerKill
      ? ci(
          row.lootPerKill.expected_loot_per_attempt,
          row.lootPerKill.expected_loot_per_attempt_ci_low,
          row.lootPerKill.expected_loot_per_attempt_ci_high,
        )
      : row.goalId === "loot_per_hull" && row.lootPerHull
        ? ci(
            row.lootPerHull.expected_loot_per_hull,
            row.lootPerHull.expected_loot_per_hull_ci_low,
            row.lootPerHull.expected_loot_per_hull_ci_high,
          )
        : primaryMetricForGoal(row.goalId, row);
  const c = interval(candidate);
  const i = interval(incumbent);
  const candidateTrials = candidate.trialsRun ?? candidate.simsPerCrew;
  const incumbentTrials = incumbent.trialsRun ?? incumbent.simsPerCrew;
  if (candidateTrials == null || incumbentTrials == null) return true;
  if (candidateTrials === 0 && incumbentTrials > 0) return false;
  if (c.ciLow > i.ciHigh || c.ciHigh < i.ciLow) return true;
  return candidateTrials >= incumbentTrials * OVERLAP_TRUST_RATIO;
}

/** Use the same metrics for ranking optimizer rows and persisting the winner. */
function recommendationMetrics(
  recommendation: CrewRecommendation,
): LoopMetrics {
  return {
    winRate: recommendation.win_rate,
    lootPerKill: recommendation.loot_per_kill,
    lootPerHull: recommendation.loot_per_hull,
    winRateCiLow: recommendation.win_rate_ci_low,
    winRateCiHigh: recommendation.win_rate_ci_high,
    roundOneKillRate: recommendation.r1_kill_rate,
    roundOneKillRateCiLow: recommendation.r1_kill_rate_ci_low,
    roundOneKillRateCiHigh: recommendation.r1_kill_rate_ci_high,
    averageHullRemaining: recommendation.avg_hull_remaining,
    averageHullRemainingCiLow: recommendation.avg_hull_remaining_ci_low,
    averageHullRemainingCiHigh: recommendation.avg_hull_remaining_ci_high,
    averageDefenderHullRemaining: recommendation.avg_defender_hull_remaining,
    averageDefenderHullRemainingCiLow:
      recommendation.avg_defender_hull_remaining_ci_low,
    averageDefenderHullRemainingCiHigh:
      recommendation.avg_defender_hull_remaining_ci_high,
    ...(recommendation.chain
      ? {
          chainSuccessRate: recommendation.chain.primary_success_rate,
          chainSuccessRateCiLow: recommendation.chain.primary_ci_low,
          chainSuccessRateCiHigh: recommendation.chain.primary_ci_high,
          chainHullScore: recommendation.chain.secondary_mean_given_primary,
          chainHullScoreCiLow: recommendation.chain.secondary_ci_low,
          chainHullScoreCiHigh: recommendation.chain.secondary_ci_high,
          chainKillsTarget: recommendation.chain.kills_target,
          chainSecondaryObjective: recommendation.chain.secondary_objective,
          ...(recommendation.chain.ending_hull_mean_given_primary != null
            ? {
                chainEndingHull:
                  recommendation.chain.ending_hull_mean_given_primary,
              }
            : {}),
          ...(recommendation.chain.loot
            ? {
                chainExpectedLoot: recommendation.chain.loot.expected_loot_mean,
                chainExpectedLootCiLow:
                  recommendation.chain.loot.expected_loot_ci_low,
                chainExpectedLootCiHigh:
                  recommendation.chain.loot.expected_loot_ci_high,
                chainLootResourceName: recommendation.chain.loot.resource_name,
                chainCargoCapped: recommendation.chain.loot.cargo_capped,
              }
            : {}),
        }
      : {}),
    trialsRun: recommendation.trials_run,
  };
}

/** All recommendations in a single run share a ship, so only saved records need its size. */
function score(
  goalId: LoopGoalId,
  record: LoopMetrics & Partial<Pick<LoopBestRecord, "shipTier" | "shipLevel">>,
): readonly number[] {
  const metric = primaryMetricForGoal(goalId, record);
  const primary = metric.value;
  switch (goalId) {
    case "one_round":
      return [primary, record.winRate, record.averageHullRemaining];
    case "damage_dealt":
      return [
        primary,
        record.winRate,
        record.averageHullRemaining,
        record.roundOneKillRate,
      ];
    case "hull_remaining":
      return [primary, record.winRate, record.roundOneKillRate];
    case "no_hits":
      return [primary, record.averageHullRemaining, record.roundOneKillRate];
    case "loot_per_kill":
      return [
        record.lootPerKill?.expected_loot_per_attempt ?? 0,
        record.winRate,
        record.averageHullRemaining,
        record.roundOneKillRate,
      ];
    case "loot_per_hull":
      return [
        record.lootPerHull?.expected_loot_per_hull ?? 0,
        record.winRate,
        record.averageHullRemaining,
        record.roundOneKillRate,
      ];
    case "kills_per_hull":
      return [
        primary,
        record.chainEndingHull ??
          record.chainHullScore ??
          record.averageHullRemaining,
        record.winRate,
      ];
    case "farming_loot":
      return [
        primary,
        record.chainExpectedLoot ?? record.chainHullScore ?? 0,
        record.chainEndingHull ?? record.averageHullRemaining,
        record.winRate,
      ];
    case "smallest_ship":
      // Among contested hulls prioritize getting closer to a win. Once
      // cleared, tier and level take precedence over an extra win-rate gain.
      if (metric.ciLow < SMALLEST_SHIP_MIN_WIN_CI_LOW) {
        return [0, primary, record.averageHullRemaining];
      }
      return [
        1,
        -(record.shipTier ?? 0),
        -(record.shipLevel ?? 0),
        primary,
        record.averageHullRemaining,
      ];
  }
}

/** Negative means the left score ranks first. */
function compareKeys(a: readonly number[], b: readonly number[]): number {
  for (let i = 0; i < a.length; i += 1) {
    const delta = b[i] - a[i];
    if (Math.abs(delta) > 1e-12) return delta;
  }
  return 0;
}

function compareGoal(a: LoopBestRecord, b: LoopBestRecord): number {
  return compareKeys(score(a.goalId, a), score(b.goalId, b));
}

function compareScore(a: LoopBestRecord, b: LoopBestRecord): number {
  // Recency orders historical ties but cannot turn a tie into an improvement.
  return compareGoal(a, b) || b.recordedAt.localeCompare(a.recordedAt);
}

/** Ships and support buffs may compete on one ladder. The matchup-specific
 * segment is deliberately excluded, unlike the optimizer's numerical cache. */
export function loopInputFingerprint(run?: string | null): string | undefined {
  return run?.match(/^(\d+(?::[a-f0-9]{16}){3}):[a-f0-9]{16}$/)?.[1];
}

function sameInputs(a: LoopBestRecord, b: LoopBestRecord): boolean {
  if (a.inputFingerprint || b.inputFingerprint) {
    return a.inputFingerprint === b.inputFingerprint;
  }
  return (
    a.hostileDataVersion === b.hostileDataVersion &&
    a.shipDataVersion === b.shipDataVersion
  );
}

/** Prefer a verified score, falling back to the last saved group for crew seeds only. */
function preferredRecords(records: LoopBestRecord[], current?: string | null) {
  const anchor =
    (current && records.find((r) => r.inputFingerprint === current)) ||
    records[0];
  return records.filter((r) => sameInputs(r, anchor)).sort(compareScore);
}

export function chooseLoopRecommendation(
  goalId: LoopGoalId,
  recommendations: readonly CrewRecommendation[],
): CrewRecommendation | null {
  let best: CrewRecommendation | null = null;
  let bestScore: readonly number[] | null = null;
  for (const candidate of recommendations) {
    if (goalId === "loot_per_kill" && !candidate.loot_per_kill) continue;
    if (goalId === "loot_per_hull" && !candidate.loot_per_hull) continue;
    const key = score(goalId, recommendationMetrics(candidate));
    if (!bestScore || compareKeys(key, bestScore) < 0) {
      best = candidate;
      bestScore = key;
    }
  }
  return best;
}

function crewSignature(crew: LoopCrewSnapshot): string {
  return JSON.stringify([crew.captain, crew.bridge, crew.belowDecks]);
}

function snapshotRecommendation(
  recommendation: CrewRecommendation,
): LoopCrewSnapshot {
  return {
    captain: recommendation.captain,
    bridge: asStringArray(recommendation.bridge),
    belowDecks: asStringArray(recommendation.below_decks),
  };
}

/**
 * The run's top crews for `goalId`, best first, distinct, at most `limit`.
 *
 * Uses the same ordering as [`chooseLoopRecommendation`] so the first finalist is always the
 * crew that becomes the record. This only decides which crews the nearby-level report tests; it
 * does not change how the optimizer ranks anything.
 */
export function chooseLoopFinalists(
  goalId: LoopGoalId,
  recommendations: readonly CrewRecommendation[],
  limit = MAX_LOOP_FINALISTS,
): LoopCrewSnapshot[] {
  const ranked = recommendations
    .filter(
      (r) =>
        (goalId !== "loot_per_kill" || r.loot_per_kill) &&
        (goalId !== "loot_per_hull" || r.loot_per_hull),
    )
    .map((recommendation) => ({
      recommendation,
      key: score(goalId, recommendationMetrics(recommendation)),
    }))
    .sort((a, b) => compareKeys(a.key, b.key));
  const seen = new Set<string>();
  const finalists: LoopCrewSnapshot[] = [];
  for (const { recommendation } of ranked) {
    const crew = snapshotRecommendation(recommendation);
    const signature = crewSignature(crew);
    if (seen.has(signature)) continue;
    seen.add(signature);
    finalists.push(crew);
    if (finalists.length >= limit) break;
  }
  return finalists;
}

export function listLoopRecords(profileId: string | null): LoopBestRecord[] {
  return Object.values(readWorkspace(profileId).records)
    .flat()
    .sort((a, b) => b.recordedAt.localeCompare(a.recordedAt));
}

export function getLoopBestRecord(
  profileId: string | null,
  loopId: string,
  targetId: string,
  goalId: LoopGoalId,
  current?: string | null,
): LoopBestRecord | null {
  const records =
    readWorkspace(profileId).records[recordKey(loopId, targetId, goalId)];
  if (!records?.length) return null;
  return preferredRecords(records, current)[0] ?? null;
}

export interface LoopHeadroomCandidates {
  /** The saved best the report is anchored on; its ship, scenario and chain settings apply. */
  best: LoopBestRecord;
  /** Distinct crews to test, best first, at most `limit`. */
  crews: LoopCrewSnapshot[];
}

/**
 * The crews worth testing against neighboring rungs: the saved best, the finalists of the run
 * that produced it, then the other saved alternates for this rung.
 *
 * Only crews measured on the best record's ship are included, because one headroom request has
 * one ship. Older records without finalists still work — they contribute the best and any saved
 * alternates.
 */
export function getLoopHeadroomCrews(
  profileId: string | null,
  loopId: string,
  targetId: string,
  goalId: LoopGoalId,
  limit = MAX_LOOP_FINALISTS,
  current?: string | null,
): LoopHeadroomCandidates | null {
  const records =
    readWorkspace(profileId).records[recordKey(loopId, targetId, goalId)];
  if (!records?.length) return null;
  const best = preferredRecords(records, current)[0];
  const sameShip = records.filter(
    (record) =>
      record.shipId === best.shipId &&
      record.shipTier === best.shipTier &&
      record.shipLevel === best.shipLevel,
  );
  const seen = new Set<string>();
  const crews: LoopCrewSnapshot[] = [];
  const add = (crew: LoopCrewSnapshot | undefined) => {
    if (!crew?.captain) return;
    const normalized: LoopCrewSnapshot = {
      captain: crew.captain,
      bridge: [...(crew.bridge ?? [])],
      belowDecks: [...(crew.belowDecks ?? [])],
    };
    const signature = crewSignature(normalized);
    if (seen.has(signature)) return;
    seen.add(signature);
    crews.push(normalized);
  };
  add(best.crew);
  for (const crew of best.finalists ?? []) add(crew);
  for (const record of sameShip) add(record.crew);
  return { best, crews: crews.slice(0, limit) };
}

/** Why a result was not recorded, so callers can say something true about it. */
export type LoopSaveRejection =
  | "no_recommendation"
  | "ladder_reset"
  | "target_moved"
  | "off_policy_ship"
  | "not_improved"
  | "storage_failed";

export interface LoopSaveOutcome {
  saved: boolean;
  improved: boolean;
  record: LoopBestRecord | null;
  reason?: LoopSaveRejection;
}

/** Drop empty fields so a default-scenario run stores nothing extra. */
function normalizeRunScenario(
  scenario: LoopRunScenario | undefined,
): LoopRunScenario | undefined {
  if (!scenario) return undefined;
  const supportBuffs = scenario.supportBuffs?.filter((id) => id.trim() !== "");
  const out: LoopRunScenario = {
    ...(supportBuffs && supportBuffs.length > 0 ? { supportBuffs } : {}),
    ...(scenario.enemyType ? { enemyType: scenario.enemyType } : {}),
    ...(scenario.waveDefense ? { waveDefense: true } : {}),
  };
  return Object.keys(out).length > 0 ? out : undefined;
}

export function saveLoopOptimizationResult(args: {
  profileId: string | null;
  context: LoopRunContext;
  shipId: string;
  shipTier: number;
  shipLevel: number;
  recommendations: readonly CrewRecommendation[];
  simsPerCrew?: number;
  strategy?: string;
  maxCandidates?: number | null;
  reuseFingerprint?: string;
  hostileDataVersion?: string | null;
  shipDataVersion?: string | null;
  /** Support buffs / engagement the run used, for the nearby-level test. */
  scenario?: LoopRunScenario;
}): LoopSaveOutcome {
  const recommendation = chooseLoopRecommendation(
    args.context.goalId,
    args.recommendations,
  );
  if (!recommendation)
    return {
      saved: false,
      improved: false,
      record: null,
      reason: "no_recommendation",
    };

  // A loop that mandates a specific hull must not accept a best set on another
  // one. The ship picker is disabled in the Loops page, but the run itself happens
  // on the Workspace page where the ship dropdown is an ordinary control, so
  // without this check a post-handoff ship change is recorded silently.
  if (
    args.context.shipPolicy === "required" &&
    args.context.specialtyShipIds.length > 0 &&
    !args.context.specialtyShipIds.includes(args.shipId)
  ) {
    return {
      saved: false,
      improved: false,
      record: null,
      reason: "off_policy_ship",
    };
  }

  if (
    loopIdForSavedTarget(args.context.loopId, args.context.targetName) !==
    args.context.loopId
  ) {
    return {
      saved: false,
      improved: false,
      record: null,
      reason: "target_moved",
    };
  }

  const workspace = readWorkspace(args.profileId);
  if (
    (workspace.ladderRevisions?.[args.context.loopId] ?? 0) !==
    (args.context.ladderRevision ?? 0)
  ) {
    return {
      saved: false,
      improved: false,
      record: null,
      reason: "ladder_reset",
    };
  }
  const key = recordKey(
    args.context.loopId,
    args.context.targetId,
    args.context.goalId,
  );
  const previous = workspace.records[key] ?? [];
  const record: LoopBestRecord = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
    loopId: args.context.loopId,
    targetId: args.context.targetId,
    targetName: args.context.targetName,
    targetLevel: args.context.targetLevel,
    goalId: args.context.goalId,
    shipId: args.shipId,
    shipTier: args.shipTier,
    shipLevel: args.shipLevel,
    crew: snapshotRecommendation(recommendation),
    ...recommendationMetrics(recommendation),
    simsPerCrew: args.simsPerCrew,
    strategy: args.strategy,
    maxCandidates: args.maxCandidates ?? null,
    inputFingerprint: loopInputFingerprint(args.reuseFingerprint),
    hostileDataVersion: args.hostileDataVersion ?? null,
    shipDataVersion: args.shipDataVersion ?? null,
    finalists: chooseLoopFinalists(args.context.goalId, args.recommendations),
    ...(normalizeRunScenario(args.scenario)
      ? { scenario: normalizeRunScenario(args.scenario) }
      : {}),
    recordedAt: new Date().toISOString(),
  };

  // Never let an obsolete high score veto a lower measurement after a refresh.
  const comparable = previous.filter((r) => sameInputs(record, r));
  const incumbent = comparable.sort(compareScore)[0] ?? null;
  if (!isGenuineImprovement(record, incumbent)) {
    return {
      saved: false,
      improved: false,
      record: incumbent,
      reason: "not_improved",
    };
  }
  const ranked = [
    record,
    ...comparable,
    ...previous.filter((r) => !sameInputs(record, r)),
  ];

  const deduped = ranked.filter((candidate, index, all) => {
    const signature = JSON.stringify([
      candidate.shipId,
      candidate.shipTier,
      candidate.shipLevel,
      candidate.crew,
    ]);
    return (
      all.findIndex(
        (other) =>
          sameInputs(candidate, other) &&
          JSON.stringify([
            other.shipId,
            other.shipTier,
            other.shipLevel,
            other.crew,
          ]) === signature,
      ) === index
    );
  });
  workspace.records[key] = deduped.slice(0, MAX_PRIOR_BESTS);
  try {
    localStorage.setItem(
      loopWorkspaceStorageKey(args.profileId),
      JSON.stringify(workspace),
    );
    return { saved: true, improved: true, record };
  } catch {
    // The crew *was* an improvement; only persistence failed (quota, private
    // mode). Reporting this as "not improved" — the previous behaviour — tells the
    // player the opposite of what happened.
    return {
      saved: false,
      improved: true,
      record,
      reason: "storage_failed",
    };
  }
}

export function savePendingLoopRun(
  profileId: string | null,
  context: LoopRunContext,
): void {
  try {
    sessionStorage.setItem(pendingKey(profileId), JSON.stringify(context));
  } catch {}
}

export function loadPendingLoopRun(
  profileId: string | null,
): LoopRunContext | null {
  try {
    const raw = sessionStorage.getItem(pendingKey(profileId));
    if (!raw) return null;
    const context = JSON.parse(raw) as LoopRunContext;
    if (
      loopIdForSavedTarget(context.loopId, context.targetName) !==
      context.loopId
    ) {
      clearPendingLoopRun(profileId);
      return null;
    }
    if (
      (context.ladderRevision ?? 0) !==
      getLoopLadderRevision(profileId, context.loopId)
    ) {
      clearPendingLoopRun(profileId);
      return null;
    }
    return context;
  } catch {
    return null;
  }
}

export function clearPendingLoopRun(profileId: string | null): void {
  try {
    sessionStorage.removeItem(pendingKey(profileId));
  } catch {}
}
