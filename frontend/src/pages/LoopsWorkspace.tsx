import { useEffect, useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { LoopHeadroomPanel } from "../components/LoopHeadroomPanel";
import { RungStatusBadge } from "../components/RungStatusBadge";
import { TransogenRefinery } from "../components/TransogenRefinery";
import { useProfile } from "../contexts/ProfileContext";
import {
  fetchDataVersion,
  fetchHostiles,
  fetchShips,
  formatApiError,
  type HostileListItem,
  type ShipListItem,
} from "../lib/api";
import { headroomWindow } from "../lib/loopHeadroom";
import { loopFrontier } from "../lib/loopRungStatus";
import {
  defaultLoopVariantId,
  EPIC_TRANSOGEN_LOOP_ID,
  hostileLabel,
  isTransogenLoop,
  LOOP_CATALOG,
  LOOP_GOALS,
  type LoopDefinition,
  type LoopGoalId,
  loopGoal,
  resolveLoopHostilesAscendingForVariant,
  resolveLoopHostilesForVariant,
  resolveLoopVariant,
  splitLoopName,
} from "../lib/loopsCatalog";
import {
  getLoopBestRecord,
  getLoopHeadroomCrews,
  getLoopLadderRevision,
  type LoopBestRecord,
  type LoopRunContext,
  listLoopRecords,
  loopWorkspaceStorageKey,
  resetLoopLadder,
  savePendingLoopRun,
} from "../lib/loopsWorkspaceStorage";
import {
  estimateKillsForClaimedLoot,
  formatCompactLoot,
  formatKillsForClaimedLoot,
  formatKillsForClaimedLootTooltip,
  formatLootPerHullTooltip,
  formatLootPerHullValue,
} from "../lib/lootPerHull";
import { payoutAmount, payoutDetails } from "../lib/lootPerKill";
import { useLoopClimb } from "../lib/useLoopClimb";

const SELECTED_LOOP_KEY = "kobayashi_loops_selected";
const SELECTED_LOOP_VARIANTS_KEY = "kobayashi_loops_selected_variants";
const SELECTED_LOOP_GOALS_KEY = "kobayashi_loops_selected_goals";
const SELECTED_LOOP_SHIPS_KEY = "kobayashi_loops_selected_ships";
const SORTED_LOOPS = [...LOOP_CATALOG].sort((a, b) =>
  a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
);

function loadStoredStringMap(key: string): Record<string, string> {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      const out: Record<string, string> = {};
      for (const [k, v] of Object.entries(parsed)) {
        if (typeof v === "string") out[k] = v;
      }
      return out;
    }
  } catch {}
  return {};
}

function saveStoredStringMap(key: string, map: Record<string, string>): void {
  try {
    localStorage.setItem(key, JSON.stringify(map));
  } catch {}
}

function defaultGoalForLoop(loop: LoopDefinition): LoopGoalId {
  if (loop.defaultGoalId && loop.goals.includes(loop.defaultGoalId)) {
    return loop.defaultGoalId;
  }
  return loop.goals.includes("kills_per_hull")
    ? "kills_per_hull"
    : loop.goals[0];
}

function initialLoop(): LoopDefinition {
  try {
    const stored = localStorage.getItem(SELECTED_LOOP_KEY);
    const match = stored
      ? LOOP_CATALOG.find((loop) => loop.id === stored)
      : undefined;
    if (match) return match;
  } catch {}
  return SORTED_LOOPS[0];
}

function percent(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `${Math.round(value * 100)}%`;
}

function classLabel(value: string): string {
  return value ? value[0].toLocaleUpperCase() + value.slice(1) : "Unknown";
}

function policyLabel(policy: "required" | "recommended" | "open"): string {
  switch (policy) {
    case "required":
      return "Specialty ship required";
    case "recommended":
      return "Specialty ship encouraged";
    case "open":
      return "Open ship choice";
  }
}

function LoopName({ loop }: { loop: LoopDefinition }) {
  const { speciesTag, remainder } = splitLoopName(loop);
  if (!speciesTag) return <>{remainder}</>;
  return (
    <>
      <span className="loop-species-tag">{speciesTag}</span>
      {remainder}
    </>
  );
}

function BestCrewSummary({
  record,
  historical,
}: {
  record: LoopBestRecord;
  historical: boolean;
}) {
  const payout = record.lootPerKill;
  const lootPerHull = record.lootPerHull;
  const lootPerHullKills = lootPerHull
    ? estimateKillsForClaimedLoot(lootPerHull)
    : null;
  const isChain = record.chainSuccessRate != null;
  const hasFarmingLoot =
    isChain &&
    record.chainExpectedLoot != null &&
    Boolean(record.chainLootResourceName);
  const endingHull =
    record.chainEndingHull ??
    (record.chainSecondaryObjective !== "max_loot_per_hull_proxy" &&
    record.averageHullRemaining <= 1
      ? record.averageHullRemaining
      : null);
  return (
    <div className="loop-best">
      <div className="loop-best__heading">
        {historical ? "Previous result" : "Saved best"}
      </div>
      {historical && (
        <small>
          Re-optimize to check this crew against the current profile, game data
          and simulator.
        </small>
      )}
      <div className="loop-best__crew">
        {record.crew.captain}
        {record.crew.bridge.length > 0
          ? ` · ${record.crew.bridge.join(" · ")}`
          : ""}
      </div>
      {record.crew.belowDecks && record.crew.belowDecks.length > 0 && (
        <div className="loop-best__below-decks">
          <span className="loop-best__below-decks-label">Below decks:</span>{" "}
          {record.crew.belowDecks.join(" · ")}
        </div>
      )}
      <div className="loop-best__metrics">
        {hasFarmingLoot ? (
          <>
            <span
              title={`Chance of completing ${record.chainKillsTarget ?? "N"} consecutive kills`}
            >
              {percent(record.chainSuccessRate ?? 0)} P(
              {record.chainKillsTarget ?? "N"}-kill)
            </span>
            <span
              title={
                record.chainCargoCapped
                  ? `Expected ${record.chainLootResourceName} per sortie (cargo hold full)`
                  : `Expected ${record.chainLootResourceName} per sortie`
              }
            >
              {formatCompactLoot(record.chainExpectedLoot ?? 0)}{" "}
              {record.chainLootResourceName}
              {record.chainCargoCapped ? " (cargo full)" : ""}
            </span>
            {endingHull != null && (
              <span title="Mean ending attacker hull after completing the chain">
                {percent(endingHull)} hull
              </span>
            )}
          </>
        ) : isChain ? (
          <>
            <span
              title={`Chance of completing ${record.chainKillsTarget ?? "N"} consecutive kills`}
            >
              {percent(record.chainSuccessRate ?? 0)} chain
              {record.chainKillsTarget ? ` ×${record.chainKillsTarget}` : ""}
            </span>
            {endingHull != null && (
              <span title="Mean ending attacker hull after completing the chain">
                {percent(endingHull)} hull
              </span>
            )}
            <span>{percent(record.roundOneKillRate)} R1</span>
          </>
        ) : (
          <>
            {payout && (
              <span title={payoutDetails(payout)}>
                {payoutAmount(payout, payout.expected_loot_per_attempt)}{" "}
                {payout.resource_name ?? "base loot"} / attempt ·{" "}
                {payoutAmount(payout, payout.loot_per_kill)} / kill
                {payout.cargo_capped ? " (cargo full)" : ""}
              </span>
            )}
            {lootPerHull && (
              <>
                <span title={formatLootPerHullTooltip(lootPerHull)}>
                  {formatLootPerHullValue(lootPerHull)}{" "}
                  {lootPerHull.resource_name ?? "base loot"} / hull
                  {lootPerHull.cargo_capped ? " (cargo full)" : ""}
                </span>
                {lootPerHullKills != null && (
                  <span
                    title={formatKillsForClaimedLootTooltip(
                      lootPerHull,
                      lootPerHullKills,
                    )}
                  >
                    {formatKillsForClaimedLoot(lootPerHullKills)}
                  </span>
                )}
              </>
            )}
            {record.goalId === "damage_dealt" && (
              <span title="Mean defender hull removed per solo fight">
                {((1 - record.averageDefenderHullRemaining) * 100).toFixed(1)}%
                dmg
              </span>
            )}
            <span>{percent(record.winRate)} wins</span>
            <span>{percent(record.roundOneKillRate)} R1</span>
            <span title="Mean attacker hull remaining">
              {percent(record.averageHullRemaining)} hull
            </span>
          </>
        )}
      </div>
      <div className="loop-best__ship">
        {record.shipId} · T{record.shipTier} L{record.shipLevel}
      </div>
    </div>
  );
}

function ClimbControls({
  climb,
  onStart,
  nextTargetId,
  totalRungs,
  ready,
  loopId,
  ladderRevision,
  onReset,
  hasRecords,
  continueOnContested,
}: {
  climb: ReturnType<typeof useLoopClimb>;
  onStart: () => void;
  nextTargetId: string | null;
  totalRungs: number;
  ready: boolean;
  loopId: string;
  ladderRevision: number;
  onReset: () => void;
  hasRecords: boolean;
  continueOnContested: boolean;
}) {
  const { progress, isClimbing } = climb;
  const plan =
    climb.plan?.loopId === loopId &&
    (climb.plan.ladderRevision ?? 0) === ladderRevision
      ? climb.plan
      : null;
  const done = plan?.results.length ?? 0;
  const current = plan?.rungs[plan.cursor];
  const last = plan?.results[done - 1];

  if (isClimbing) {
    return (
      <div className="loop-climb loop-climb--running">
        <span role="status">
          Climbing {current ? `level ${current.targetLevel}` : "…"} · rung{" "}
          {(plan?.cursor ?? 0) + 1} of {plan?.rungs.length ?? totalRungs}
          {progress && progress.targetId === current?.targetId
            ? ` · ${Math.round(progress.progress)}%`
            : " · Starting optimizer…"}
        </span>
        <button type="button" onClick={climb.cancel}>
          Cancel climb
        </button>
      </div>
    );
  }

  const summary =
    plan && plan.status !== "running" && done > 0
      ? continueOnContested
        ? `Last climb: ${done} of ${plan.rungs.length} rungs recorded${
            plan.status === "cancelled" ? " (cancelled)" : ""
          }`
        : `Last climb: ${plan.results.filter((r) => r.outcome === "cleared").length} cleared of ${done} attempted${
            plan.status === "cancelled" ? " (cancelled)" : ""
          }`
      : null;

  const canClimb = Boolean(nextTargetId) || continueOnContested;

  return (
    <div className="loop-climb">
      <button
        type="button"
        onClick={onStart}
        disabled={!ready || totalRungs === 0 || !canClimb}
        title={
          !ready
            ? "Waiting for the selected profile’s ship data"
            : continueOnContested
              ? "Run each rung in turn for individual damage contribution, continuing even when a solo kill is not possible"
              : nextTargetId
                ? "Run each rung in turn from your frontier upward, warm-starting from the rung below"
                : "Every rung on this ladder is already cleared"
        }
      >
        {totalRungs === 0
          ? "Climb this loop"
          : nextTargetId
            ? "Climb this loop"
            : continueOnContested
              ? "Re-climb this loop"
              : "Ladder cleared"}
      </button>
      <button
        type="button"
        onClick={onReset}
        disabled={!hasRecords && !summary}
      >
        Reset ladder
      </button>
      {summary && <small>{summary}</small>}
      {last?.error && (
        <small role="alert">
          Stopped at level {last.targetLevel}. {last.error}
        </small>
      )}
      {last?.outcome === "contested" && !last.error && !continueOnContested && (
        <small role="status">
          Level {last.targetLevel} missed the clearance threshold.
        </small>
      )}
    </div>
  );
}

export default function LoopsWorkspace() {
  const navigate = useNavigate();
  const { activeProfileId } = useProfile();
  const [selectedLoopId, setSelectedLoopId] = useState(() => initialLoop().id);
  const [selectedVariantByLoop, setSelectedVariantByLoop] = useState<
    Record<string, string>
  >(() => loadStoredStringMap(SELECTED_LOOP_VARIANTS_KEY));
  const [selectedGoalByLoop, setSelectedGoalByLoop] = useState<
    Record<string, string>
  >(() => loadStoredStringMap(SELECTED_LOOP_GOALS_KEY));
  const [selectedShipByLoop, setSelectedShipByLoop] = useState<
    Record<string, string>
  >(() => loadStoredStringMap(SELECTED_LOOP_SHIPS_KEY));
  const [hostiles, setHostiles] = useState<HostileListItem[]>([]);
  const [ships, setShips] = useState<ShipListItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadedProfileId, setLoadedProfileId] = useState<string | null>(null);
  const [inputs, setInputs] = useState<{
    profileId: string;
    fingerprint: string | null;
  } | null>(null);
  const inputFingerprint =
    inputs?.profileId === activeProfileId ? inputs.fingerprint : null;
  const [checking, setChecking] = useState(false);
  const climbReady =
    activeProfileId !== null &&
    loadedProfileId === activeProfileId &&
    !loading &&
    !checking &&
    inputs?.profileId === activeProfileId;
  const [error, setError] = useState<string | null>(null);
  const [recordsRevision, setRecordsRevision] = useState(0);
  const [resetNotice, setResetNotice] = useState<string | null>(null);
  const climb = useLoopClimb(activeProfileId);

  const selectedLoop =
    LOOP_CATALOG.find((loop) => loop.id === selectedLoopId) ?? LOOP_CATALOG[0];
  const selectedVariant = resolveLoopVariant(
    selectedLoop,
    selectedVariantByLoop[selectedLoop.id] ??
      defaultLoopVariantId(selectedLoop),
  );
  const selectedVariantId = selectedVariant?.id ?? null;
  const storedGoal = selectedGoalByLoop[selectedLoop.id];
  const goalId: LoopGoalId =
    storedGoal && selectedLoop.goals.includes(storedGoal as LoopGoalId)
      ? (storedGoal as LoopGoalId)
      : defaultGoalForLoop(selectedLoop);
  const specialtyShip = selectedLoop.specialtyShipIds.find((id) =>
    ships.some((ship) => ship.id === id),
  );
  const storedShip = selectedShipByLoop[selectedLoop.id];
  const selectedShipId =
    selectedLoop.shipPolicy === "required"
      ? (specialtyShip ?? selectedLoop.specialtyShipIds[0] ?? "")
      : storedShip &&
          (ships.length === 0 || ships.some((ship) => ship.id === storedShip))
        ? storedShip
        : (specialtyShip ?? ships[0]?.id ?? "");

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadedProfileId(null);
    setError(null);
    setResetNotice(null);
    Promise.all([
      fetchHostiles(),
      fetchShips(false, activeProfileId),
      fetchShips(true, activeProfileId),
    ])
      .then(([hostileList, allShips, ownedShips]) => {
        if (cancelled) return;
        setHostiles(hostileList);
        setLoadedProfileId(activeProfileId);
        if (ownedShips.length === 0) {
          setShips(allShips);
          return;
        }
        const available = [...ownedShips];
        const availableIds = new Set(available.map((ship) => ship.id));
        const specialtyIds = new Set(
          LOOP_CATALOG.flatMap((loop) => loop.specialtyShipIds),
        );
        for (const ship of allShips) {
          if (specialtyIds.has(ship.id) && !availableIds.has(ship.id)) {
            available.push(ship);
          }
        }
        setShips(available);
      })
      .catch((cause) => {
        if (!cancelled) setError(formatApiError(cause));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [activeProfileId]);

  useEffect(() => {
    try {
      localStorage.setItem(SELECTED_LOOP_KEY, selectedLoop.id);
    } catch {}
  }, [selectedLoop.id]);

  useEffect(() => {
    if (!activeProfileId || climb.isClimbing) return;
    let checkId = 0;
    const refresh = () => {
      setRecordsRevision((revision) => revision + 1);
      const id = ++checkId;
      setChecking(true);
      fetchDataVersion(activeProfileId)
        .then((data) => data.optimize_input_fingerprint ?? null)
        .catch(() => null)
        .then((fingerprint) => {
          if (id !== checkId) return;
          setInputs({ profileId: activeProfileId, fingerprint });
          setChecking(false);
        });
    };
    refresh();
    const refreshStorage = (event: StorageEvent) => {
      if (
        event.key === loopWorkspaceStorageKey(activeProfileId) ||
        event.key === null
      ) {
        refresh();
      }
    };
    window.addEventListener("focus", refresh);
    window.addEventListener("storage", refreshStorage);
    return () => {
      checkId++;
      window.removeEventListener("focus", refresh);
      window.removeEventListener("storage", refreshStorage);
    };
  }, [activeProfileId, climb.isClimbing]);

  const loopHostiles = useMemo(
    () =>
      resolveLoopHostilesForVariant(hostiles, selectedLoop, selectedVariantId),
    [hostiles, selectedLoop, selectedVariantId],
  );
  /** Climb order (lowest level first); neighbors for the nearby-level test come from here. */
  const ascendingHostiles = useMemo(
    () =>
      resolveLoopHostilesAscendingForVariant(
        hostiles,
        selectedLoop,
        selectedVariantId,
      ),
    [hostiles, selectedLoop, selectedVariantId],
  );
  const levels = useMemo(() => {
    const grouped = new Map<number, HostileListItem[]>();
    for (const hostile of loopHostiles) {
      const level = grouped.get(hostile.level) ?? [];
      level.push(hostile);
      grouped.set(hostile.level, level);
    }
    return [...grouped.entries()].sort(([a], [b]) => b - a);
  }, [loopHostiles]);
  const allRecords = useMemo(
    () => listLoopRecords(activeProfileId),
    [activeProfileId, recordsRevision],
  );
  /**
   * Rung status for the selected goal, plus which rung to attack next. Computed over
   * the *ascending* ladder because progression runs bottom-up, while `levels` above
   * is sorted for display with the hardest target first.
   */
  const frontier = useMemo(() => {
    const ascending = resolveLoopHostilesAscendingForVariant(
      hostiles,
      selectedLoop,
      selectedVariantId,
    );
    const bestByTargetId = new Map(
      ascending.map((hostile) => [
        hostile.id,
        getLoopBestRecord(
          activeProfileId,
          selectedLoop.id,
          hostile.id,
          goalId,
          inputFingerprint,
        ),
      ]),
    );
    return loopFrontier(
      ascending.map((hostile) => hostile.id),
      bestByTargetId,
      goalId,
      {
        continueOnContested: selectedLoop.climbContinuesOnContested,
        inputFingerprint,
      },
    );
  }, [
    hostiles,
    selectedLoop,
    selectedVariantId,
    activeProfileId,
    goalId,
    recordsRevision,
    inputFingerprint,
  ]);
  const visibleTargetIds = useMemo(
    () => new Set(loopHostiles.map((hostile) => hostile.id)),
    [loopHostiles],
  );
  const loopRecords = allRecords.filter(
    (record) => record.loopId === selectedLoop.id,
  );
  const completedTargets = new Set(
    loopRecords
      .filter((record) => visibleTargetIds.has(record.targetId))
      .map((record) => record.targetId),
  );

  const ladderRevision = getLoopLadderRevision(
    activeProfileId,
    selectedLoop.id,
  );

  // Refresh the ladder as each rung completes so badges track the climb live.
  useEffect(() => {
    if (climb.plan) setRecordsRevision((revision) => revision + 1);
  }, [climb.plan]);

  const selectLoop = (id: string) => {
    if (climb.isClimbing) return;
    setSelectedLoopId(id);
    setResetNotice(null);
  };

  const selectVariant = (variantId: string) => {
    if (climb.isClimbing) return;
    setSelectedVariantByLoop((prev) => {
      const next = { ...prev, [selectedLoop.id]: variantId };
      saveStoredStringMap(SELECTED_LOOP_VARIANTS_KEY, next);
      return next;
    });
  };

  const selectGoal = (nextGoalId: LoopGoalId) => {
    setSelectedGoalByLoop((prev) => {
      const next = { ...prev, [selectedLoop.id]: nextGoalId };
      saveStoredStringMap(SELECTED_LOOP_GOALS_KEY, next);
      return next;
    });
  };

  const selectShip = (nextShipId: string) => {
    setSelectedShipByLoop((prev) => {
      const next = { ...prev, [selectedLoop.id]: nextShipId };
      saveStoredStringMap(SELECTED_LOOP_SHIPS_KEY, next);
      return next;
    });
  };

  const resetLadder = () => {
    if (
      climb.isClimbing ||
      !window.confirm(
        `Reset the ${selectedLoop.name} ladder? This deletes its saved results for every goal on the active profile.`,
      )
    ) {
      return;
    }
    try {
      resetLoopLadder(activeProfileId, selectedLoop.id);
      setRecordsRevision((revision) => revision + 1);
      setError(null);
      setResetNotice(`${selectedLoop.name} ladder reset.`);
    } catch (cause) {
      setResetNotice(null);
      setError(`Could not reset the ladder. ${formatApiError(cause)}`);
    }
  };

  const startClimb = () => {
    if (!climbReady || !activeProfileId) return;
    const shipId = selectedShipId;
    if (!shipId) {
      setError("Choose a ship before climbing this loop.");
      return;
    }
    const ascending = resolveLoopHostilesAscendingForVariant(
      hostiles,
      selectedLoop,
      selectedVariantId,
    );
    if (ascending.length === 0) return;
    const ship = ships.find((candidate) => candidate.id === shipId);
    climb.start({
      inputFingerprint,
      loopId: selectedLoop.id,
      loopName: selectedLoop.name,
      goalId,
      shipId,
      shipPolicy: selectedLoop.shipPolicy,
      specialtyShipIds: [...selectedLoop.specialtyShipIds],
      shipTier: ship?.tier ?? 1,
      shipLevel: ship?.level ?? 1,
      rungs: ascending.map((hostile) => ({
        targetId: hostile.id,
        targetName: hostileLabel(hostile),
        targetLevel: hostile.level,
      })),
      // Resume above the frontier rather than re-proving rungs already cleared.
      startAtIndex:
        selectedLoop.climbContinuesOnContested && frontier.nextTargetId === null
          ? 0
          : frontier.frontierIndex + 1,
      ...(selectedLoop.climbContinuesOnContested
        ? {
            settings: {
              stopCondition: { type: "full_ladder" as const },
              ...(frontier.nextTargetId === null
                ? { restartFromBottom: true }
                : {}),
            },
          }
        : {}),
    });
  };

  const openOptimizer = (
    hostile: HostileListItem,
    best: LoopBestRecord | null,
  ) => {
    const shipId = selectedShipId || best?.shipId;
    if (!shipId) {
      setError("Choose a ship before opening this ladder rung.");
      return;
    }
    const ownedShip = ships.find((candidate) => candidate.id === shipId);
    const shipTier =
      ownedShip?.tier ?? (best?.shipId === shipId ? best.shipTier : 1);
    const shipLevel =
      ownedShip?.level ?? (best?.shipId === shipId ? best.shipLevel : 1);
    const context: LoopRunContext = {
      loopId: selectedLoop.id,
      ladderRevision: getLoopLadderRevision(activeProfileId, selectedLoop.id),
      loopName: selectedLoop.name,
      targetId: hostile.id,
      targetName: hostileLabel(hostile),
      targetLevel: hostile.level,
      goalId,
      shipId,
      ...(shipTier != null ? { shipTier } : {}),
      ...(shipLevel != null ? { shipLevel } : {}),
      shipPolicy: selectedLoop.shipPolicy,
      specialtyShipIds: [...selectedLoop.specialtyShipIds],
    };
    savePendingLoopRun(activeProfileId, context);
    navigate("/", {
      state: {
        loopRun: context,
        preset: {
          id: `loop-${selectedLoop.id}-${hostile.id}`,
          name: `${selectedLoop.name} L${hostile.level}`,
          ship: shipId,
          scenario: hostile.id,
          crew: best
            ? {
                captain: best.crew.captain,
                bridge: best.crew.bridge,
                below_deck: best.crew.belowDecks,
              }
            : {},
          schema_version: 2,
          provenance: {
            saved_at: best?.recordedAt ?? new Date().toISOString(),
            kobayashi_version: "loops-workspace",
            source: "loops_workspace",
          },
        },
      },
    });
  };

  /**
   * Nearby-level test for a rung's saved crews. Keyed by the saved best's id so a new record
   * resets any stale report, and unavailable mid-climb because the server has one CPU permit.
   */
  const renderHeadroom = (hostile: HostileListItem) => {
    const candidates = getLoopHeadroomCrews(
      activeProfileId,
      selectedLoop.id,
      hostile.id,
      goalId,
      undefined,
      inputFingerprint,
    );
    const neighbors = headroomWindow(ascendingHostiles, hostile.id);
    if (!candidates || !neighbors) return null;
    return (
      <LoopHeadroomPanel
        key={`${candidates.best.id}|${hostile.id}|${inputFingerprint}`}
        profileId={activeProfileId}
        goalId={goalId}
        record={candidates.best}
        crews={candidates.crews}
        rungs={neighbors.rungs.map((rung) => ({
          id: rung.id,
          level: rung.level,
          name: hostileLabel(rung),
        }))}
        targetIndex={neighbors.targetIndex}
        disabledReason={
          climb.isClimbing
            ? "Unavailable while this loop is climbing"
            : undefined
        }
      />
    );
  };

  const availableGoals = LOOP_GOALS.filter((goal) =>
    selectedLoop.goals.includes(goal.id),
  );
  const selectedGoal = loopGoal(goalId);
  const requiredShip = selectedLoop.specialtyShipIds[0];

  return (
    <div className="loops-page">
      <header className="loops-hero">
        <div>
          <div className="loops-eyebrow">Persistent progression</div>
          <h1>Loops workspace</h1>
          <p>
            Keep the best crew you have found at every rung, then challenge it
            again as your officers, research, buildings, and ships improve.
          </p>
        </div>
        <div className="loops-profile-note">
          <strong>{allRecords.length}</strong>
          <span>saved best results</span>
          <small>Stored on this device for the active profile</small>
        </div>
      </header>

      <div className="loops-layout">
        <aside className="loops-catalog" aria-label="Gameplay loops">
          <div className="loops-catalog__heading">Choose a loop</div>
          {SORTED_LOOPS.map((loop) => {
            const count = allRecords.filter(
              (record) => record.loopId === loop.id,
            ).length;
            return (
              <button
                key={loop.id}
                type="button"
                className={
                  loop.id === selectedLoop.id
                    ? "loop-picker loop-picker--active"
                    : "loop-picker"
                }
                onClick={() => selectLoop(loop.id)}
                disabled={climb.isClimbing}
              >
                <span className="loop-picker__name">
                  <LoopName loop={loop} />
                </span>
                {count > 0 && <small>{count} saved</small>}
              </button>
            );
          })}
        </aside>

        <section className="loops-main">
          <div className="loop-overview">
            <div className="loop-overview__copy">
              <div className="loop-badges">
                <span>{policyLabel(selectedLoop.shipPolicy)}</span>
                <span>{selectedLoop.engagement.replace("_", " ")}</span>
                {selectedLoop.minOps && <span>Ops {selectedLoop.minOps}+</span>}
              </div>
              <h2>
                <LoopName loop={selectedLoop} />
              </h2>
              <p>{selectedLoop.summary}</p>
              <div className="loop-progression">
                <strong>Feeds:</strong> {selectedLoop.progression}
              </div>
              <div className="loop-ship-guidance">
                <strong>Ship rule:</strong> {selectedLoop.specialtyShipLabel}
              </div>
              {selectedLoop.research && (
                <div className="loop-progression">
                  <strong>Research</strong> {selectedLoop.research}
                </div>
              )}
            </div>

            <div className="loop-controls">
              {selectedLoop.hostileVariants &&
                selectedLoop.hostileVariants.length > 0 &&
                selectedVariant && (
                  <>
                    <label>
                      Target hostile
                      <select
                        value={selectedVariant.id}
                        disabled={climb.isClimbing}
                        onChange={(event) => selectVariant(event.target.value)}
                      >
                        {selectedLoop.hostileVariants.map((variant) => (
                          <option key={variant.id} value={variant.id}>
                            {variant.label}
                          </option>
                        ))}
                      </select>
                    </label>
                    {selectedVariant.description && (
                      <small>{selectedVariant.description}</small>
                    )}
                  </>
                )}
              <label>
                Rank crews by
                <select
                  value={goalId}
                  onChange={(event) =>
                    selectGoal(event.target.value as LoopGoalId)
                  }
                >
                  {availableGoals.map((goal) => (
                    <option key={goal.id} value={goal.id}>
                      {goal.label}
                    </option>
                  ))}
                </select>
              </label>
              <small>{selectedGoal.description}</small>
              <label>
                Ship to test
                <select
                  value={selectedShipId}
                  disabled={selectedLoop.shipPolicy === "required"}
                  onChange={(event) => selectShip(event.target.value)}
                >
                  {requiredShip &&
                    !ships.some((ship) => ship.id === requiredShip) && (
                      <option value={requiredShip}>{requiredShip}</option>
                    )}
                  {ships.map((ship) => (
                    <option key={ship.id} value={ship.id}>
                      {ship.ship_name}
                    </option>
                  ))}
                </select>
              </label>
              {selectedLoop.sourceUrl && (
                <a
                  href={selectedLoop.sourceUrl}
                  target="_blank"
                  rel="noreferrer"
                >
                  Official loop guide ↗
                </a>
              )}
            </div>
          </div>

          {isTransogenLoop(selectedLoop.id) &&
            loadedProfileId === activeProfileId && (
              <TransogenRefinery
                key={`${activeProfileId}|${selectedLoop.id}|${selectedVariantId}`}
                epic={selectedLoop.id === EPIC_TRANSOGEN_LOOP_ID}
                ship={ships.find((ship) => ship.id === selectedShipId)}
                hostiles={ascendingHostiles}
                visible={visibleTargetIds}
                records={loopRecords}
                fingerprint={inputFingerprint}
              />
            )}

          {error && (
            <div className="loops-error" role="alert">
              {error}
            </div>
          )}

          {resetNotice && <p role="status">{resetNotice}</p>}
          {inputs?.profileId === activeProfileId &&
            !checking &&
            !inputFingerprint &&
            loopRecords.length > 0 && (
              <p role="status">
                Could not verify saved results. Climbing will start from the
                first level.
              </p>
            )}

          <div className="ladder-heading">
            <div>
              <div className="loops-eyebrow">Progression ladder</div>
              <h3>Climb toward stronger targets</h3>
              <ClimbControls
                climb={climb}
                onStart={startClimb}
                nextTargetId={frontier.nextTargetId}
                totalRungs={loopHostiles.length}
                ready={climbReady}
                loopId={selectedLoop.id}
                ladderRevision={ladderRevision}
                onReset={resetLadder}
                hasRecords={loopRecords.length > 0}
                continueOnContested={Boolean(
                  selectedLoop.climbContinuesOnContested,
                )}
              />
            </div>
            <span>
              {frontier.clearedCount} cleared · {completedTargets.size} /{" "}
              {loopHostiles.length} recorded
            </span>
          </div>

          {loading && <p className="loops-muted">Loading hostile catalog…</p>}
          {!loading && levels.length === 0 && (
            <div className="loops-empty">
              <strong>
                This loop is catalogued, but its targets are not in the current
                data set.
              </strong>
              <span>
                It will populate automatically when a matching hostile arrives
                in a data refresh.
              </span>
            </div>
          )}

          {!loading && levels.length > 0 && (
            <div className="loop-ladder">
              <div className="loop-ladder__top">Higher challenge</div>
              {levels.map(([level, targets]) => (
                <section className="ladder-rung" key={level}>
                  <div className="ladder-level">
                    <span>Level</span>
                    <strong>{level}</strong>
                  </div>
                  <div className="ladder-targets">
                    {targets.map((hostile) => {
                      const system = selectedLoop.hostileSystems?.get(
                        hostile.id,
                      );
                      const best = getLoopBestRecord(
                        activeProfileId,
                        selectedLoop.id,
                        hostile.id,
                        goalId,
                        inputFingerprint,
                      );
                      return (
                        <article className="ladder-target" key={hostile.id}>
                          <div className="ladder-target__header">
                            <div>
                              <strong>{hostileLabel(hostile)}</strong>
                              <span>
                                {classLabel(hostile.ship_class)} · {hostile.id}
                              </span>
                              {system ? (
                                <small>
                                  <a
                                    href={`https://stfc.space/systems/${system.id}`}
                                    target="_blank"
                                    rel="noreferrer"
                                  >
                                    {system.name}
                                  </a>
                                </small>
                              ) : (
                                hostile.system_names &&
                                hostile.system_names.length > 0 && (
                                  <small>
                                    {hostile.system_names
                                      .slice(0, 2)
                                      .join(", ")}
                                    {hostile.system_names.length > 2
                                      ? ` +${hostile.system_names.length - 2}`
                                      : ""}
                                    {hostile.warp != null && hostile.warp > 0
                                      ? ` · W${hostile.warp}`
                                      : ""}
                                    {hostile.primary_resource_name
                                      ? ` · ${hostile.primary_resource_name}`
                                      : ""}
                                  </small>
                                )
                              )}
                              <div style={{ marginTop: "0.25rem" }}>
                                <RungStatusBadge
                                  info={
                                    frontier.statuses.get(hostile.id) ?? {
                                      status: "untried",
                                      metric: null,
                                      best: null,
                                    }
                                  }
                                  isNext={frontier.nextTargetId === hostile.id}
                                />
                              </div>
                            </div>
                            <button
                              type="button"
                              onClick={() => openOptimizer(hostile, best)}
                              // One CPU permit server-side: a manual run started
                              // mid-climb would hang until the climb releases it.
                              disabled={climb.isClimbing}
                              title={
                                climb.isClimbing
                                  ? "Unavailable while this loop is climbing"
                                  : undefined
                              }
                            >
                              {best ? "Re-optimize" : "Optimize"}
                            </button>
                          </div>
                          {best ? (
                            <>
                              <BestCrewSummary
                                record={best}
                                historical={
                                  frontier.statuses.get(hostile.id)?.status ===
                                  "stale"
                                }
                              />
                              {renderHeadroom(hostile)}
                            </>
                          ) : (
                            <div className="loop-unattempted">
                              No saved crew for{" "}
                              {selectedGoal.shortLabel.toLocaleLowerCase()} yet.
                            </div>
                          )}
                        </article>
                      );
                    })}
                  </div>
                </section>
              ))}
              <div className="loop-ladder__bottom">
                Start here · lower challenge
              </div>
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
