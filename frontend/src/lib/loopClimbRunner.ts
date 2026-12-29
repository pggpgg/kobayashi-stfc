import {
  cancelOptimizeJob,
  fetchDataVersion,
  formatApiError,
  getOptimizeStatus,
  type OptimizerStrategyType,
  optimizeStart,
} from "./api";
import { rungStatus } from "./loopRungStatus";
import type { LoopGoalId } from "./loopsCatalog";
import {
  chainGrindForLoopGoal,
  isTransogenLoop,
  loopGoal,
  loopSupportBuffs,
  movedLoopNameForSavedTarget,
} from "./loopsCatalog";
import {
  getLoopBestRecord,
  getLoopLadderRevision,
  type LoopBestRecord,
  type LoopRunContext,
  loopInputFingerprint,
  saveLoopOptimizationResult,
} from "./loopsWorkspaceStorage";
import { buildWorkspaceOptimizeStartBody } from "./workspaceRequests";

const CLIMB_PREFIX = "kobayashi_loop_climb_v1";
const PLAN_VERSION = 1;

/** Status poll interval. A multi-minute unattended climb does not need finer. */
const POLL_INTERVAL_MS = 500;

/** Default ceiling per rung before the job is cancelled and the rung marked timed out. */
export const DEFAULT_PER_RUNG_TIMEOUT_MS = 10 * 60 * 1000;

export type LoopClimbStopCondition =
  | { type: "first_failure" }
  | { type: "reach_target"; targetId: string }
  | { type: "full_ladder" };

export interface LoopClimbSettings {
  simsPerCrew: number;
  maxCandidates: number | null;
  strategy: OptimizerStrategyType;
  stopCondition: LoopClimbStopCondition;
  perRungTimeoutMs: number;
  /** Start from the bottom rather than resuming at the frontier. */
  restartFromBottom?: boolean;
}

export type LoopClimbRungOutcome =
  | "cleared"
  | "contested"
  | "error"
  | "timed_out"
  | "interrupted";

export interface LoopClimbRungResult {
  targetId: string;
  targetName: string;
  targetLevel: number;
  outcome: LoopClimbRungOutcome;
  record: LoopBestRecord | null;
  error?: string;
}

export interface LoopClimbRung {
  targetId: string;
  targetName: string;
  targetLevel: number;
}

export interface LoopClimbPlan {
  version: number;
  /** Shared inputs used to decide which levels we can skip. */
  inputFingerprint?: string | null;
  profileId: string | null;
  loopId: string;
  ladderRevision?: number;
  loopName: string;
  goalId: LoopGoalId;
  shipId: string;
  shipPolicy: LoopRunContext["shipPolicy"];
  specialtyShipIds: string[];
  shipTier: number;
  shipLevel: number;
  settings: LoopClimbSettings;
  /** Frozen at plan creation, ascending by level. */
  rungs: LoopClimbRung[];
  cursor: number;
  results: LoopClimbRungResult[];
  activeJobId: string | null;
  startedAt: string;
  status: "running" | "cancelled" | "done";
}

function climbKey(profileId: string | null): string {
  return `${CLIMB_PREFIX}:${profileId?.trim() || "default"}`;
}

/**
 * The plan is resumption bookkeeping, not results.
 *
 * `sessionStorage` is sufficient — and its own key, deliberately not the pending-run
 * or active-job keys, because `useWorkspace`'s resume effects watch those and would
 * otherwise adopt a climb's job as a manual single run. Every rung's result is
 * written durably by `saveLoopOptimizationResult` the moment it completes, so losing
 * the plan costs nothing but a re-click: the frontier is recomputed from the durable
 * records.
 */
export function saveLoopClimbPlan(plan: LoopClimbPlan): void {
  try {
    sessionStorage.setItem(climbKey(plan.profileId), JSON.stringify(plan));
  } catch {}
}

export function loadLoopClimbPlan(
  profileId: string | null,
): LoopClimbPlan | null {
  try {
    const raw = sessionStorage.getItem(climbKey(profileId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as LoopClimbPlan;
    if (parsed.version !== PLAN_VERSION || !Array.isArray(parsed.rungs)) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

export function clearLoopClimbPlan(profileId: string | null): void {
  try {
    sessionStorage.removeItem(climbKey(profileId));
  } catch {}
}

export interface LoopClimbCallbacks {
  /** An unmounted/replaced UI owner must not overwrite another climb's bookkeeping. */
  shouldPersist?: () => boolean;
  /** Called whenever the plan changes so the UI can re-render. */
  onPlan: (plan: LoopClimbPlan) => void;
  /** Live per-rung progress from the job status stream. */
  onProgress?: (info: {
    targetId: string;
    progress: number;
    phase?: string;
    etaSeconds?: number;
  }) => void;
}

interface RunnerDeps {
  now: () => number;
  sleep: (ms: number) => Promise<void>;
}

const defaultDeps: RunnerDeps = {
  now: () => Date.now(),
  sleep: (ms) =>
    new Promise((resolve) => {
      setTimeout(resolve, ms);
    }),
};

function isTerminal(status: string): boolean {
  return status === "done" || status === "error";
}

/** Linear evaluation only estimates damage and cannot run a loop's Monte Carlo objective. */
export function resolveClimbStrategy(
  plan: LoopClimbPlan,
): OptimizerStrategyType {
  return plan.settings.strategy === "linear_eval"
    ? "portfolio"
    : plan.settings.strategy;
}

function stopAfter(
  plan: LoopClimbPlan,
  outcome: LoopClimbRungOutcome,
  targetId: string,
): boolean {
  if (outcome === "interrupted") return true;
  switch (plan.settings.stopCondition.type) {
    case "first_failure":
      return outcome !== "cleared";
    case "reach_target":
      return plan.settings.stopCondition.targetId === targetId;
    case "full_ladder":
      return false;
  }
}

/**
 * Climb a ladder one rung at a time.
 *
 * **Strictly sequential by construction, and that is not a stylistic choice.** The
 * server takes its CPU permit *inside* the optimize/start handler before returning a
 * job id, and holds it for the job's whole life, with a default of one permit. A
 * second start issued while one is running does not queue — the HTTP request hangs.
 * So the next rung is only ever launched from the previous rung's terminal status.
 *
 * Polling rather than SSE: resuming after a refresh is a single status call, and an
 * unattended background climb has no use for sub-second progress fidelity.
 */
export async function runLoopClimb(
  initial: LoopClimbPlan,
  callbacks: LoopClimbCallbacks,
  isCancelled: () => boolean,
  deps: RunnerDeps = defaultDeps,
): Promise<LoopClimbPlan> {
  let plan = initial;
  const shouldStop = () =>
    isCancelled() ||
    getLoopLadderRevision(initial.profileId, initial.loopId) !==
      (initial.ladderRevision ?? 0);

  const publish = () => {
    if (callbacks.shouldPersist?.() !== false) saveLoopClimbPlan(plan);
    callbacks.onPlan(plan);
  };

  // A sync or buff expiry can invalidate the frontier while the page stays open.
  if (plan.cursor > 0 && !shouldStop()) {
    const current = await fetchDataVersion(plan.profileId)
      .then((data) => data.optimize_input_fingerprint)
      .catch(() => undefined);
    if (!current || current !== plan.inputFingerprint) {
      plan = { ...plan, cursor: 0, inputFingerprint: current };
      publish();
    }
  }

  while (plan.status === "running" && plan.cursor < plan.rungs.length) {
    if (shouldStop()) {
      plan = { ...plan, status: "cancelled", activeJobId: null };
      publish();
      return plan;
    }

    const rung = plan.rungs[plan.cursor];

    // Adjacent rungs want similar crews, so seed from the rung below plus this
    // rung's own prior best when re-climbing. Both are only seeds — the optimizer
    // still decides what wins.
    const warmStartCrews = [
      plan.cursor > 0
        ? getLoopBestRecord(
            plan.profileId,
            plan.loopId,
            plan.rungs[plan.cursor - 1].targetId,
            plan.goalId,
            plan.inputFingerprint,
          )
        : null,
      getLoopBestRecord(
        plan.profileId,
        plan.loopId,
        rung.targetId,
        plan.goalId,
        plan.inputFingerprint,
      ),
    ]
      .filter((record): record is LoopBestRecord => record != null)
      .map((record) => ({
        captain: record.crew.captain,
        bridge: record.crew.bridge,
        below_decks: record.crew.belowDecks,
      }));

    const body = buildWorkspaceOptimizeStartBody({
      shipId: plan.shipId,
      scenarioId: rung.targetId,
      simsPerCrew: plan.settings.simsPerCrew,
      maxCandidates: plan.settings.maxCandidates,
      optimizerStrategy: resolveClimbStrategy(plan),
      objective: loopGoal(plan.goalId).objective,
      belowDecksPoolMode: "strict",
      selectedSeeds: [],
      heuristicsOnly: false,
      belowDecksStrategy: "ordered",
      shipTier: plan.shipTier,
      shipLevel: plan.shipLevel,
      miningDefense: isTransogenLoop(plan.loopId),
      supportBuffs: loopSupportBuffs(plan.loopId, plan.shipId),
      warmStartCrews: warmStartCrews.length > 0 ? warmStartCrews : undefined,
      chainGrind: chainGrindForLoopGoal(plan.goalId),
    });

    let jobId: string;
    try {
      const started = await optimizeStart(body, plan.profileId);
      jobId = started.job_id;
    } catch (cause) {
      plan = {
        ...plan,
        status: "done",
        activeJobId: null,
        results: [
          ...plan.results,
          {
            targetId: rung.targetId,
            targetName: rung.targetName,
            targetLevel: rung.targetLevel,
            outcome: "error",
            record: null,
            error: formatApiError(cause),
          },
        ],
      };
      publish();
      return plan;
    }

    plan = { ...plan, activeJobId: jobId };
    publish();

    const result = await awaitRung(
      plan,
      jobId,
      rung,
      callbacks,
      shouldStop,
      deps,
    );
    plan = { ...plan, activeJobId: null, results: [...plan.results, result] };
    if (plan.cursor === 0 && result.record) {
      plan.inputFingerprint = result.record.inputFingerprint;
    }

    if (result.outcome === "interrupted" && shouldStop()) {
      plan = { ...plan, status: "cancelled" };
      publish();
      return plan;
    }

    if (stopAfter(plan, result.outcome, rung.targetId)) {
      plan = { ...plan, status: "done" };
      publish();
      return plan;
    }

    plan = { ...plan, cursor: plan.cursor + 1 };
    publish();
  }

  plan = { ...plan, status: "done", activeJobId: null };
  publish();
  return plan;
}

/**
 * Poll one rung's job to completion and record its result.
 *
 * Note the server has no "cancelled" status: a cancelled job reports
 * `status: "error"` with `cancellation_point` set.
 */
async function awaitRung(
  plan: LoopClimbPlan,
  jobId: string,
  rung: LoopClimbRung,
  callbacks: LoopClimbCallbacks,
  isCancelled: () => boolean,
  deps: RunnerDeps,
): Promise<LoopClimbRungResult> {
  const startedAt = deps.now();
  const base = {
    targetId: rung.targetId,
    targetName: rung.targetName,
    targetLevel: rung.targetLevel,
  };

  for (;;) {
    if (isCancelled()) {
      await cancelOptimizeJob(jobId).catch(() => {});
      return { ...base, outcome: "interrupted", record: null };
    }
    if (deps.now() - startedAt > plan.settings.perRungTimeoutMs) {
      await cancelOptimizeJob(jobId).catch(() => {});
      return {
        ...base,
        outcome: "timed_out",
        record: null,
        error: "Rung exceeded its time budget",
      };
    }

    let status: Awaited<ReturnType<typeof getOptimizeStatus>>;
    try {
      status = await getOptimizeStatus(jobId);
    } catch (cause) {
      // A vanished job (server restart) leaves this rung's outcome genuinely
      // unknown. Say so and stop rather than skipping it as if it had been tried.
      return {
        ...base,
        outcome: "interrupted",
        record: null,
        error: formatApiError(cause),
      };
    }

    callbacks.onProgress?.({
      targetId: rung.targetId,
      progress: status.progress ?? 0,
      phase: status.phase,
      etaSeconds: status.eta_seconds,
    });

    if (!isTerminal(status.status)) {
      await deps.sleep(POLL_INTERVAL_MS);
      continue;
    }

    if (status.status === "error" || !status.result) {
      return {
        ...base,
        outcome: "error",
        record: null,
        error:
          status.error ??
          (status.cancellation_point
            ? `Cancelled during ${status.cancellation_point}`
            : "Optimization failed"),
      };
    }

    const recommendations = status.result.recommendations ?? [];
    if (recommendations.length === 0) {
      return {
        ...base,
        outcome: "error",
        record: null,
        error:
          "The optimizer found no eligible crews. Check the selected profile’s roster.",
      };
    }

    const fingerprint = status.result.scenario?.optimize_reuse_fingerprint;
    if (!loopInputFingerprint(fingerprint)) {
      return {
        ...base,
        outcome: "interrupted",
        record: null,
        error:
          "The optimizer did not identify the inputs for this run. Recheck the level before continuing.",
      };
    }

    const context: LoopRunContext = {
      loopId: plan.loopId,
      ladderRevision: plan.ladderRevision,
      loopName: plan.loopName,
      targetId: rung.targetId,
      targetName: rung.targetName,
      targetLevel: rung.targetLevel,
      goalId: plan.goalId,
      shipId: plan.shipId,
      shipPolicy: plan.shipPolicy,
      specialtyShipIds: plan.specialtyShipIds,
    };
    const saved = saveLoopOptimizationResult({
      profileId: plan.profileId,
      context,
      shipId: plan.shipId,
      shipTier: plan.shipTier,
      shipLevel: plan.shipLevel,
      recommendations,
      ...(isTransogenLoop(plan.loopId)
        ? {
            scenario: {
              supportBuffs: loopSupportBuffs(plan.loopId, plan.shipId),
            },
          }
        : {}),
      reuseFingerprint: fingerprint,
      simsPerCrew: status.result.scenario?.sims ?? plan.settings.simsPerCrew,
      strategy:
        status.result.scenario?.effective_strategy ??
        resolveClimbStrategy(plan),
      maxCandidates: plan.settings.maxCandidates,
    });

    if (saved.reason === "target_moved") {
      const movedTo = movedLoopNameForSavedTarget(plan.loopId, rung.targetName);
      return {
        ...base,
        outcome: "interrupted",
        record: null,
        error: movedTo
          ? `This target moved to the ${movedTo} ladder. Start a new climb from that loop.`
          : "This target moved to another ladder. Start a new climb from that loop.",
      };
    }
    if (saved.reason === "ladder_reset") {
      return { ...base, outcome: "interrupted", record: null };
    }

    // Only a measurement from this run's inputs can justify continuing.
    const best = saved.record;
    if (!best) {
      return {
        ...base,
        outcome: "error",
        record: null,
        error: "No result matched this ladder goal.",
      };
    }
    if (
      plan.cursor > 0 &&
      plan.inputFingerprint &&
      best.inputFingerprint !== plan.inputFingerprint
    ) {
      return {
        ...base,
        outcome: "interrupted",
        record: best,
        error:
          "Inputs changed during the climb. Start again to recheck earlier levels.",
      };
    }
    const status_ = rungStatus(plan.goalId, best, true);
    return {
      ...base,
      outcome: status_.status === "cleared" ? "cleared" : "contested",
      record: best,
    };
  }
}

/** Build a fresh plan. `rungs` must be ascending by level. */
export function createLoopClimbPlan(args: {
  inputFingerprint?: string | null;
  profileId: string | null;
  loopId: string;
  loopName: string;
  goalId: LoopGoalId;
  shipId: string;
  shipPolicy: LoopRunContext["shipPolicy"];
  specialtyShipIds: string[];
  shipTier: number;
  shipLevel: number;
  rungs: LoopClimbRung[];
  settings: LoopClimbSettings;
  startAtIndex: number;
  startedAt: string;
}): LoopClimbPlan {
  return {
    version: PLAN_VERSION,
    inputFingerprint: args.inputFingerprint,
    profileId: args.profileId,
    loopId: args.loopId,
    ladderRevision: getLoopLadderRevision(args.profileId, args.loopId),
    loopName: args.loopName,
    goalId: args.goalId,
    shipId: args.shipId,
    shipPolicy: args.shipPolicy,
    specialtyShipIds: args.specialtyShipIds,
    shipTier: args.shipTier,
    shipLevel: args.shipLevel,
    settings: args.settings,
    rungs: args.rungs,
    cursor: args.settings.restartFromBottom ? 0 : args.startAtIndex,
    results: [],
    activeJobId: null,
    startedAt: args.startedAt,
    status: "running",
  };
}
