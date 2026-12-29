import { useEffect, useRef, useState } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { useProfile } from "../contexts/ProfileContext";
import { useWorkspaceMode } from "../contexts/WorkspaceModeContext";
import {
  API_ERROR_CPU_BUSY,
  ApiError,
  type CrewRecommendation,
  cancelOptimizeJob,
  fetchHeuristics,
  fetchOfficerEligibility,
  fetchOfficers,
  formatApiError,
  getOptimizeEstimate,
  getOptimizeStatus,
  getOptimizeStreamUrl,
  type OfficerEligibilityResponse,
  type OfficerListItem,
  type OptimizationObjective,
  type OptimizeEstimate,
  type OptimizeRequest,
  type OptimizeStatusResponse,
  optimizeStart,
  type Preset,
  type ResolvedContextSummary,
  type SimulateStats,
  savePreset,
  simulate,
} from "./api";
import {
  isTransogenLoop,
  loopGoal,
  loopSupportBuffs,
  movedLoopNameForSavedTarget,
} from "./loopsCatalog";
import {
  clearPendingLoopRun,
  type LoopRunContext,
  loadPendingLoopRun,
  saveLoopOptimizationResult,
  savePendingLoopRun,
} from "./loopsWorkspaceStorage";
import {
  clearPersistedOptimizeJob,
  persistOptimizeJob,
  profileMatchesPersisted,
  readPersistedOptimizeJob,
} from "./optimizeJobStorage";
import {
  buildOptimizeWarmStartKey,
  loadWarmStartCrews,
  saveWarmStartFromRecommendations,
} from "./optimizeWarmStart";
import { simulationBody } from "./simulationRequest";
import {
  normalizeSupportBuffSelection,
  retainSupportBuffsForShip,
  SQUALL_DEFENSES_ID,
  type SupportBuffId,
} from "./supportBuffs";
import {
  belowDeckSlotCount,
  type CrewState,
  createEmptyCrew,
  DEFAULT_BELOW_DECK_UNLOCK_LEVELS,
} from "./types";
import { useOptimizerSettings } from "./useOptimizerSettings";
import {
  buildWorkspaceOptimizeStartBody,
  buildWorkspaceSimulateParams,
} from "./workspaceRequests";

const POLL_INTERVAL_MS = 350;
/** Max automatic SSE reconnect attempts before falling back to HTTP polling only. */
const MAX_SSE_RECONNECT_ATTEMPTS = 8;
const SSE_BACKOFF_BASE_MS = 500;
const SSE_BACKOFF_CAP_MS = 30_000;

export type OptimizeStreamMode = "sse" | "reconnecting" | "polling";

type OfficerSeat = "captain" | "bridge" | "below_decks" | "officer";

function seatAllowsRole(
  officerSeat: string | null | undefined,
  role: "captain_or_bridge" | "below_decks",
): boolean {
  if (!officerSeat) {
    return true;
  }
  const seat = officerSeat.toLowerCase() as OfficerSeat | string;
  switch (seat) {
    case "captain":
    case "bridge":
    case "officer":
      return role === "captain_or_bridge";
    case "below_decks":
      return role === "below_decks";
    default:
      return true;
  }
}

function normalizeOfficerRef(
  raw: string | null | undefined,
  idByKey: ReadonlyMap<string, string>,
): string | null {
  const trimmed = raw?.trim();
  if (!trimmed) {
    return null;
  }
  return idByKey.get(trimmed.toLowerCase()) ?? trimmed;
}

function normalizeCrewOfficerIds(
  current: CrewState,
  idByKey: ReadonlyMap<string, string>,
): CrewState {
  if (idByKey.size === 0) {
    return current;
  }
  const captain = normalizeOfficerRef(current.captain, idByKey);
  const bridge0 = normalizeOfficerRef(current.bridge[0], idByKey);
  const bridge1 = normalizeOfficerRef(current.bridge[1], idByKey);
  const belowDeck = current.belowDeck.map((slot) =>
    normalizeOfficerRef(slot, idByKey),
  );
  const changed =
    captain !== current.captain ||
    bridge0 !== current.bridge[0] ||
    bridge1 !== current.bridge[1] ||
    belowDeck.some((slot, idx) => slot !== current.belowDeck[idx]);
  if (!changed) {
    return current;
  }
  return {
    captain,
    bridge: [bridge0, bridge1],
    belowDeck,
  };
}

export function useWorkspace() {
  const location = useLocation();
  const navigate = useNavigate();
  const { activeProfileId } = useProfile();
  const { ownedOnly } = useWorkspaceMode();

  // Scenario state
  const [shipTier, setShipTier] = useState(1);
  const [shipLevel, setShipLevel] = useState(50);
  const [shipId, setShipId] = useState("");
  const [scenarioId, setScenarioId] = useState("");
  /** Combat scenario override (empty = let the server infer from the target). */
  const [enemyType, setEnemyType] = useState("");
  /** Additive Wave Defense toggle (combines `waves` with target's base type/faction/class). */
  const [waveDefense, setWaveDefense] = useState(false);
  /** Auto-inferred base enemy_type reported by WorkspaceHeader for the selected hostile. */
  const [inferredEnemyType, setInferredEnemyType] = useState<string | null>(
    null,
  );
  /** Officer eligibility matrix for live crew-builder badges (fetched once; null until loaded). */
  const [eligibility, setEligibility] =
    useState<OfficerEligibilityResponse | null>(null);
  /** Per-ship below-decks unlock levels from API `crew_slots`; default matches typical STFC progression. */
  const [belowDeckUnlockLevels, setBelowDeckUnlockLevels] = useState<number[]>(
    () => [...DEFAULT_BELOW_DECK_UNLOCK_LEVELS],
  );

  // Crew state
  const [crew, setCrew] = useState<CrewState>(() =>
    createEmptyCrew(50, DEFAULT_BELOW_DECK_UNLOCK_LEVELS),
  );

  // Simulation state
  const [lastSim, setLastSim] = useState<{
    stats: SimulateStats;
    request: ReturnType<typeof simulationBody>;
  } | null>(null);
  const [resolvedContext, setResolvedContext] =
    useState<ResolvedContextSummary | null>(null);
  const [loadingSim, setLoadingSim] = useState(false);
  const [resultWarnings, setResultWarnings] = useState<string[]>([]);
  const [unresolvedOfficers, setUnresolvedOfficers] = useState<string[]>([]);

  // Optimization state
  const [{ recommendations, optimizeRequest }, setRanking] = useState<{
    recommendations: CrewRecommendation[];
    optimizeRequest?: OptimizeRequest;
  }>({ recommendations: [] });
  const [loadingOptimize, setLoadingOptimize] = useState(false);
  const [optimizeProgress, setOptimizeProgress] = useState<number | null>(null);
  const [optimizeSubmittedAt, setOptimizeSubmittedAt] = useState<number | null>(
    null,
  );
  const [optimizeCrewsDone, setOptimizeCrewsDone] = useState<number | null>(
    null,
  );
  const [optimizeTotalCrews, setOptimizeTotalCrews] = useState<number | null>(
    null,
  );
  const [optimizePhase, setOptimizePhase] = useState<string | null>(null);
  const [optimizeEtaSeconds, setOptimizeEtaSeconds] = useState<number | null>(
    null,
  );
  const [optimizeThroughput, setOptimizeThroughput] = useState<number | null>(
    null,
  );
  const [optimizePreview, setOptimizePreview] = useState<
    CrewRecommendation[] | null
  >(null);
  const [estimate, setEstimate] = useState<OptimizeEstimate | null>(null);
  const [lastOptimizeDurationMs, setLastOptimizeDurationMs] = useState<
    number | null
  >(null);
  const [lastOptimizeObjective, setLastOptimizeObjective] =
    useState<OptimizationObjective | null>(null);
  const [lastOptimizeEffectiveStrategy, setLastOptimizeEffectiveStrategy] =
    useState<string | null>(null);
  /** True after last completed optimize reused profile disk cache for tiered scout/confirm. */
  const [cachedWarmStartBadge, setCachedWarmStartBadge] = useState(false);
  /** Fingerprint segment that invalidated saved confirmations, or `null` when none were refused. */
  const [staleCacheRefusedReason, setStaleCacheRefusedReason] = useState<
    string | null
  >(null);

  // Optimization parameters
  const [simsPerCrew, setSimsPerCrew] = useState(5000);
  const {
    settings: optimizerSettings,
    update: updateOptimizerSettings,
    setters: optimizerSetters,
  } = useOptimizerSettings();
  const {
    maxCandidates,
    belowDecksPoolMode,
    optimizerStrategy,
    objective,
    tieredScoutSims,
    tieredTopK,
    tieredRandomExplorationPct,
    enableLearnedPairPrior,
    localRefinement,
    searchEffort,
    noveltyLambdaText,
    noveltyDiverseTopText,
    noveltyPoolText,
    noveltyHistoryAnchors,
    selectedSeeds,
    heuristicsOnly,
    fastDiscovery,
    belowDecksStrategy,
    chainGrindEnabled,
    chainKillsTarget,
    chainSecondary,
    optimizeMustInclude,
    optimizeExclude,
    optimizeCaptainMust,
    optimizeBridgeMust,
    optimizeBelowMust,
    optimizeGroupsJson,
  } = optimizerSettings;
  const {
    maxCandidates: setMaxCandidates,
    belowDecksPoolMode: setBelowDecksPoolMode,
    optimizerStrategy: setOptimizerStrategy,
    objective: setObjective,
    tieredScoutSims: setTieredScoutSims,
    tieredTopK: setTieredTopK,
    tieredRandomExplorationPct: setTieredRandomExplorationPct,
    enableLearnedPairPrior: setEnableLearnedPairPrior,
    localRefinement: setLocalRefinement,
    noveltyLambdaText: setNoveltyLambdaText,
    noveltyDiverseTopText: setNoveltyDiverseTopText,
    noveltyPoolText: setNoveltyPoolText,
    noveltyHistoryAnchors: setNoveltyHistoryAnchors,
    selectedSeeds: setSelectedSeeds,
    heuristicsOnly: setHeuristicsOnly,
    fastDiscovery: setFastDiscovery,
    belowDecksStrategy: setBelowDecksStrategy,
    chainGrindEnabled: setChainGrindEnabled,
    chainKillsTarget: setChainKillsTarget,
    chainSecondary: setChainSecondary,
    optimizeMustInclude: setOptimizeMustInclude,
    optimizeExclude: setOptimizeExclude,
    optimizeCaptainMust: setOptimizeCaptainMust,
    optimizeBridgeMust: setOptimizeBridgeMust,
    optimizeBelowMust: setOptimizeBelowMust,
    optimizeGroupsJson: setOptimizeGroupsJson,
  } = optimizerSetters;

  // Alliance / ship support buffs (UI + request payload; combat application TBD)
  const [selectedSupportBuffs, setSelectedSupportBuffs] = useState<
    SupportBuffId[]
  >([]);
  const setValidatedSelectedSupportBuffs = (ids: readonly string[]) => {
    setSelectedSupportBuffs(normalizeSupportBuffSelection(ids).ids);
  };

  // Heuristics state
  const [availableSeeds, setAvailableSeeds] = useState<string[]>([]);
  const [loopRunContext, setLoopRunContext] = useState<LoopRunContext | null>(
    null,
  );
  const loopRunContextRef = useRef<LoopRunContext | null>(null);
  loopRunContextRef.current = loopRunContext;
  const miningDefense =
    (loopRunContext?.targetId === scenarioId &&
      isTransogenLoop(loopRunContext.loopId)) ||
    retainSupportBuffsForShip(selectedSupportBuffs, shipId).includes(
      SQUALL_DEFENSES_ID,
    );

  function applyLoopDefense(run: LoopRunContext) {
    if (!isTransogenLoop(run.loopId)) return;
    setSelectedSupportBuffs(loopSupportBuffs(run.loopId, run.shipId));
    setEnemyType("");
    setWaveDefense(false);
  }

  const applyLoopGoal = (goalId: LoopRunContext["goalId"]) => {
    const target = loopGoal(goalId).objective;
    setObjective(target ?? "balanced");
    setChainGrindEnabled(target == null);
    if (target == null)
      setChainSecondary(
        goalId === "farming_loot" ? "max_expected_loot" : "min_hull_damage",
      );
    setOptimizerStrategy((current) =>
      current === "linear_eval" ? "portfolio" : current,
    );
  };

  const optimizeWarmStartCacheKey = (
    selectedObjective: OptimizationObjective = optimizerStrategy ===
    "linear_eval"
      ? "balanced"
      : objective,
  ) =>
    buildOptimizeWarmStartKey({
      profileId: activeProfileId,
      shipId,
      scenarioId,
      shipTier,
      shipLevel,
      maxCandidates,
      constraintsFingerprint: [
        optimizeMustInclude,
        optimizeExclude,
        optimizeCaptainMust,
        optimizeBridgeMust,
        optimizeBelowMust,
        optimizeGroupsJson,
      ].join("\u001f"),
      defenderOpponent: "Hostile",
      supportBuffIds: retainSupportBuffsForShip(selectedSupportBuffs, shipId),
      chainGrindEnabled: chainGrindEnabled,
      objective: selectedObjective,
      chainKillsTarget: chainKillsTarget,
      chainSecondary: chainSecondary,
      belowDecksPoolMode,
      belowDecksSlots: belowDeckSlotCount(shipLevel, belowDeckUnlockLevels),
      fastDiscovery,
      enableLearnedPairPrior,
      enemyType,
      waveDefense,
    });

  // Preset saving state
  const [showSavePreset, setShowSavePreset] = useState(false);
  const [savePresetName, setSavePresetName] = useState("");
  const [savingPreset, setSavingPreset] = useState(false);

  // UI state
  const [rightPanelCollapsed, setRightPanelCollapsed] = useState(false);
  const [error, setErrorState] = useState<string | null>(null);
  /** When `error` is set from an API failure, distinguishes capacity warnings from hard failures. */
  const [errorSeverity, setErrorSeverity] = useState<
    "error" | "warning" | null
  >(null);
  /** Non-error feedback (e.g. after cancel). */
  const [workspaceInfo, setWorkspaceInfo] = useState<string | null>(null);
  const [officerOptions, setOfficerOptions] = useState<OfficerListItem[]>([]);
  const [officerSeatById, setOfficerSeatById] = useState<Map<string, string>>(
    new Map(),
  );
  const [officerIdByKey, setOfficerIdByKey] = useState<Map<string, string>>(
    new Map(),
  );
  const officerIdByKeyRef = useRef<Map<string, string>>(new Map());
  const [rosterLoadState, setRosterLoadState] = useState<
    "idle" | "loading" | "done" | "error"
  >("idle");
  const estimateDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );

  const setError = (message: string | null) => {
    setErrorState(message);
    setErrorSeverity(message === null ? null : "error");
  };

  const setErrorFromApiException = (e: unknown) => {
    setErrorState(formatApiError(e));
    setErrorSeverity(
      e instanceof ApiError && e.code === API_ERROR_CPU_BUSY
        ? "warning"
        : "error",
    );
  };
  /** How progress updates are delivered while optimizing. */
  const [optimizeStreamMode, setOptimizeStreamMode] =
    useState<OptimizeStreamMode | null>(null);

  // Polling ref, SSE ref, and current job id (for cancel + cleanup on unmount)
  const pollIntervalRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const eventSourceRef = useRef<EventSource | null>(null);
  const currentOptimizeJobIdRef = useRef<string | null>(null);
  const optimizeInputKey = JSON.stringify([
    activeProfileId,
    shipId,
    scenarioId,
    shipTier,
    shipLevel,
    enemyType,
    waveDefense,
    belowDeckUnlockLevels,
    simsPerCrew,
    optimizerSettings,
    selectedSupportBuffs,
    miningDefense,
  ]);
  const previousOptimizeInputRef = useRef(optimizeInputKey);
  const optimizeGenerationRef = useRef(0);
  const simGenerationRef = useRef(0);
  const optimizeStartAbortRef = useRef<AbortController | null>(null);
  const sseReconnectTimerRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );
  const sseAttemptRef = useRef(0);
  const usePollingOnlyRef = useRef(false);

  // Load a preset and optional loop-ladder handoff from location state.
  useEffect(() => {
    const routeState = location.state as {
      preset?: Preset;
      loopRun?: LoopRunContext;
    } | null;
    const preset = routeState?.preset;
    const loopRun = routeState?.loopRun;
    if (loopRun) {
      loopRunContextRef.current = loopRun;
      setLoopRunContext(loopRun);
      savePendingLoopRun(activeProfileId, loopRun);
      setShipId(loopRun.shipId);
      if (loopRun.shipTier != null && loopRun.shipTier > 0) {
        setShipTier(loopRun.shipTier);
      }
      if (loopRun.shipLevel != null && loopRun.shipLevel > 0) {
        setShipLevel(loopRun.shipLevel);
      }
      setScenarioId(loopRun.targetId);
      applyLoopDefense(loopRun);
      applyLoopGoal(loopRun.goalId);
      setWorkspaceInfo(
        `${loopRun.loopName} · Level ${loopRun.targetLevel} · ${loopRun.targetName}. Run Optimize to update this ladder rung; an improved crew will be saved automatically.`,
      );
    }
    if (preset) {
      setShipId(preset.ship);
      setScenarioId(preset.scenario);
      const c = preset.crew;
      const bridge = c?.bridge ?? [];
      const idByKey = officerIdByKeyRef.current;
      setCrew({
        captain: normalizeOfficerRef(c?.captain, idByKey),
        bridge: [
          normalizeOfficerRef(bridge[0], idByKey),
          normalizeOfficerRef(bridge[1], idByKey),
        ],
        belowDeck: (c?.below_deck ?? []).map((slot) =>
          normalizeOfficerRef(slot, idByKey),
        ),
      });
    }
    if (preset || loopRun) navigate(".", { replace: true, state: {} });
  }, [activeProfileId, location.state, navigate]);

  // Preserve loop attribution across a page refresh while a background optimize
  // job is still running. The pending marker is cleared after a completed result.
  useEffect(() => {
    if (loopRunContext) return;
    const pending = loadPendingLoopRun(activeProfileId);
    if (pending) {
      loopRunContextRef.current = pending;
      setLoopRunContext(pending);
      setShipId(pending.shipId);
      if (pending.shipTier != null && pending.shipTier > 0) {
        setShipTier(pending.shipTier);
      }
      if (pending.shipLevel != null && pending.shipLevel > 0) {
        setShipLevel(pending.shipLevel);
      }
      setScenarioId(pending.targetId);
      applyLoopDefense(pending);
      applyLoopGoal(pending.goalId);
    }
  }, [activeProfileId, loopRunContext]);

  // Invalidate work when its inputs change or the workspace is left.
  useEffect(() => {
    if (previousOptimizeInputRef.current !== optimizeInputKey) {
      previousOptimizeInputRef.current = optimizeInputKey;
      setLoadingOptimize(false);
      setOptimizeStreamMode(null);
      setOptimizeProgress(null);
      setOptimizePreview(null);
      setRanking({ recommendations: [] });
      setLastOptimizeObjective(null);
      setLastOptimizeEffectiveStrategy(null);
      setLastOptimizeDurationMs(null);
      // Changing a search constraint does not invalidate the last fight.
      if (!lastSim) {
        setResolvedContext(null);
        setResultWarnings([]);
        setUnresolvedOfficers([]);
      }
    }
    return () => {
      optimizeGenerationRef.current += 1;
      optimizeStartAbortRef.current?.abort();
      optimizeStartAbortRef.current = null;
      const jobId = currentOptimizeJobIdRef.current;
      currentOptimizeJobIdRef.current = null;
      if (jobId) {
        clearPersistedOptimizeJob();
        cancelOptimizeJob(jobId).catch(() => {});
      }
      if (eventSourceRef.current) {
        eventSourceRef.current.close();
        eventSourceRef.current = null;
      }
      if (sseReconnectTimerRef.current) {
        clearTimeout(sseReconnectTimerRef.current);
        sseReconnectTimerRef.current = null;
      }
      if (pollIntervalRef.current) {
        clearInterval(pollIntervalRef.current);
        pollIntervalRef.current = null;
      }
    };
  }, [optimizeInputKey]);

  const simInputKey = JSON.stringify([
    activeProfileId,
    shipId,
    scenarioId,
    shipTier,
    shipLevel,
    enemyType,
    waveDefense,
    crew,
    simsPerCrew,
    selectedSupportBuffs,
  ]);
  const previousSimInputRef = useRef(simInputKey);
  useEffect(() => {
    if (previousSimInputRef.current !== simInputKey) {
      previousSimInputRef.current = simInputKey;
      setLoadingSim(false);
      if (lastSim) {
        setLastSim(null);
        setResolvedContext(null);
        setResultWarnings([]);
        setUnresolvedOfficers([]);
      }
    }
    return () => {
      simGenerationRef.current += 1;
    };
  }, [simInputKey]);

  // Fetch optimize estimate when parameters change (debounced 350ms to avoid
  // firing on every keystroke while typing sims/tier values).
  useEffect(() => {
    let cancelled = false;
    const ship = shipId || "Saladin";
    const hostile = scenarioId || "2918121098";
    if (!ship || !hostile) {
      setEstimate(null);
      return;
    }

    if (estimateDebounceRef.current) {
      clearTimeout(estimateDebounceRef.current);
    }

    estimateDebounceRef.current = setTimeout(() => {
      estimateDebounceRef.current = null;
      getOptimizeEstimate(
        {
          ship,
          hostile,
          sims: simsPerCrew,
          max_candidates: maxCandidates ?? undefined,
          below_decks_pool_mode:
            belowDecksPoolMode !== "strict" ? belowDecksPoolMode : undefined,
          ship_tier: shipTier > 0 ? shipTier : undefined,
          ship_level: shipLevel > 0 ? shipLevel : undefined,
          // A chain trial runs consecutive fights, so the estimate has to charge for all of them;
          // without this a 10-kill chain reads as costing what a single fight does.
          chain_kills_target: chainGrindEnabled ? chainKillsTarget : undefined,
          strategy: optimizerStrategy,
          enemy_type: enemyType || undefined,
          wave_defense: waveDefense || undefined,
        },
        activeProfileId,
      )
        .then((data) => {
          if (!cancelled) setEstimate(data);
        })
        .catch(() => {
          if (!cancelled) setEstimate(null);
        });
    }, 350);

    return () => {
      cancelled = true;
      if (estimateDebounceRef.current) {
        clearTimeout(estimateDebounceRef.current);
        estimateDebounceRef.current = null;
      }
    };
  }, [
    shipId,
    scenarioId,
    simsPerCrew,
    maxCandidates,
    belowDecksPoolMode,
    shipTier,
    shipLevel,
    activeProfileId,
    chainGrindEnabled,
    chainKillsTarget,
    optimizerStrategy,
    enemyType,
    waveDefense,
  ]);

  // Fetch available heuristic seeds
  useEffect(() => {
    fetchHeuristics()
      .then(setAvailableSeeds)
      .catch(() => setAvailableSeeds([]));
  }, []);

  // Fetch the officer eligibility matrix once (static, profile-independent) for crew badges.
  useEffect(() => {
    fetchOfficerEligibility()
      .then(setEligibility)
      .catch(() => setEligibility(null));
  }, []);

  useEffect(() => {
    let cancelled = false;
    setRosterLoadState("loading");
    setOfficerOptions([]);
    fetchOfficers(ownedOnly, activeProfileId)
      .then((list) => {
        if (cancelled) {
          return;
        }
        setOfficerOptions(list);
        const nextSeats = new Map<string, string>();
        const nextIdByKey = new Map<string, string>();
        for (const officer of list) {
          const id = officer.id.trim();
          if (!id) {
            continue;
          }
          nextSeats.set(id, officer.slot ?? "");
          nextIdByKey.set(id.toLowerCase(), id);
          const name = officer.name?.trim();
          if (name) {
            nextIdByKey.set(name.toLowerCase(), id);
          }
        }
        officerIdByKeyRef.current = nextIdByKey;
        setOfficerSeatById(nextSeats);
        setOfficerIdByKey(nextIdByKey);
        setCrew((current) => normalizeCrewOfficerIds(current, nextIdByKey));
        setRosterLoadState("done");
      })
      .catch(() => {
        if (cancelled) {
          return;
        }
        const empty = new Map<string, string>();
        officerIdByKeyRef.current = empty;
        setOfficerSeatById(empty);
        setOfficerIdByKey(empty);
        setRosterLoadState("error");
      });
    return () => {
      cancelled = true;
    };
  }, [ownedOnly, activeProfileId]);

  useEffect(() => {
    if (optimizerStrategy === "genetic" && fastDiscovery)
      setFastDiscovery(false);
    // Deliberately omit fastDiscovery from deps to avoid self-referencing
    // re-trigger when the effect itself sets fastDiscovery to false.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [optimizerStrategy]);

  useEffect(() => {
    if (heuristicsOnly && fastDiscovery) setFastDiscovery(false);
    // Deliberately omit fastDiscovery from deps to avoid self-referencing
    // re-trigger when the effect itself sets fastDiscovery to false.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [heuristicsOnly]);

  // Sync crew with ship level and per-ship below-decks unlock schedule
  useEffect(() => {
    const n = belowDeckSlotCount(shipLevel, belowDeckUnlockLevels);
    setCrew((c) => {
      const next = [...c.belowDeck];
      while (next.length < n) next.push(null);
      if (next.length > n) next.length = n;
      return { ...c, belowDeck: next };
    });
  }, [shipLevel, belowDeckUnlockLevels]);

  // Handle running a simulation
  const rosterAnchoringError = (): string | null => {
    const bdSlots = belowDeckSlotCount(shipLevel, belowDeckUnlockLevels);
    const resolveOfficer = (raw: string | null | undefined): string | null =>
      normalizeOfficerRef(raw, officerIdByKey);
    const selectedCrewIds = [
      resolveOfficer(crew.captain),
      ...crew.bridge.map(resolveOfficer),
      ...crew.belowDeck.slice(0, bdSlots).map(resolveOfficer),
    ].filter((id): id is string => id !== null);

    const uniqueCrewIds = new Set(selectedCrewIds);
    if (uniqueCrewIds.size !== selectedCrewIds.length) {
      return "Crew slots contain duplicate officers. Each officer can only appear once.";
    }

    if (
      ownedOnly &&
      selectedCrewIds.length > 0 &&
      rosterLoadState === "loading"
    ) {
      return "Roster data is still loading. Wait for owned officers to finish loading, then retry.";
    }

    if (
      ownedOnly &&
      selectedCrewIds.length > 0 &&
      rosterLoadState === "error"
    ) {
      return "Could not load owned officers for this profile. Retry after syncing roster data.";
    }

    const validateSeat = (
      rawOfficer: string | null,
      role: "captain_or_bridge" | "below_decks",
      label: string,
    ): string | null => {
      const officerId = resolveOfficer(rawOfficer);
      if (!officerId) {
        return null;
      }
      const slot = officerSeatById.get(officerId);
      if (ownedOnly && !slot) {
        return `${label} officer is not in the active profile roster.`;
      }
      if (slot && !seatAllowsRole(slot, role)) {
        return `${label} officer is not legal for that seat.`;
      }
      return null;
    };

    const captainErr = validateSeat(
      crew.captain,
      "captain_or_bridge",
      "Captain",
    );
    if (captainErr) {
      return captainErr;
    }
    const bridgeOneErr = validateSeat(
      crew.bridge[0],
      "captain_or_bridge",
      "Bridge 1",
    );
    if (bridgeOneErr) {
      return bridgeOneErr;
    }
    const bridgeTwoErr = validateSeat(
      crew.bridge[1],
      "captain_or_bridge",
      "Bridge 2",
    );
    if (bridgeTwoErr) {
      return bridgeTwoErr;
    }
    for (let i = 0; i < bdSlots; i += 1) {
      const err = validateSeat(
        crew.belowDeck[i] ?? null,
        "below_decks",
        `Below deck ${i + 1}`,
      );
      if (err) {
        return err;
      }
    }

    return null;
  };

  const handleRunSim = async () => {
    const preflightError = rosterAnchoringError();
    if (preflightError) {
      setError(preflightError);
      return;
    }
    const simParams = buildWorkspaceSimulateParams({
      shipId,
      scenarioId,
      crew,
      simsPerCrew,
      shipTier,
      shipLevel,
      supportBuffs: selectedSupportBuffs,
      miningDefense,
      enemyType: enemyType || undefined,
      waveDefense,
    });
    if (!simParams) {
      setError("Select a captain first");
      return;
    }
    if (currentOptimizeJobIdRef.current || optimizeStartAbortRef.current) {
      handleCancelOptimize();
    }
    const generation = ++simGenerationRef.current;
    setError(null);
    setWorkspaceInfo(null);
    setResultWarnings([]);
    setUnresolvedOfficers([]);
    setResolvedContext(null);
    setLastSim(null);
    setLastOptimizeObjective(null);
    setRanking({ recommendations: [] });
    setLoadingSim(true);
    try {
      const res = await simulate(simParams, activeProfileId);
      if (generation !== simGenerationRef.current) return;
      setLastSim({
        stats: res.stats,
        request: { ...simulationBody(simParams), seed: res.seed },
      });
      setResolvedContext(res.resolved_context ?? null);
      setResultWarnings(res.warnings ?? []);
      setUnresolvedOfficers(res.unresolved_officers ?? []);
    } catch (e) {
      if (generation !== simGenerationRef.current) return;
      setErrorFromApiException(e);
    } finally {
      if (generation === simGenerationRef.current) setLoadingSim(false);
    }
  };

  const resetResults = () => {
    simGenerationRef.current += 1;
    setLoadingSim(false);
    setLastSim(null);
    setResolvedContext(null);
    setRanking({ recommendations: [] });
    setResultWarnings([]);
    setUnresolvedOfficers([]);
    setLastOptimizeDurationMs(null);
    setLastOptimizeEffectiveStrategy(null);
    setLastOptimizeObjective(null);
  };

  const applyOptimizeDone = (
    status: OptimizeStatusResponse,
    submittedCap: number | null,
    request?: OptimizeRequest,
  ) => {
    clearPersistedOptimizeJob();
    setOptimizeStreamMode(null);
    currentOptimizeJobIdRef.current = null;
    if (eventSourceRef.current) {
      eventSourceRef.current.close();
      eventSourceRef.current = null;
    }
    if (sseReconnectTimerRef.current) {
      clearTimeout(sseReconnectTimerRef.current);
      sseReconnectTimerRef.current = null;
    }
    if (pollIntervalRef.current) {
      clearInterval(pollIntervalRef.current);
      pollIntervalRef.current = null;
    }
    usePollingOnlyRef.current = false;
    sseAttemptRef.current = 0;
    if (status.status === "done" && status.result) {
      const completedRecommendations = status.result.recommendations ?? [];
      // Keep the submitted crew pool and constraints with this ranking. After
      // a reload we only have a job ID, so never reconstruct them from the form.
      setRanking({
        recommendations: completedRecommendations,
        optimizeRequest: request
          ? {
              ...request,
              seed: status.result.scenario?.seed ?? request.seed ?? 0,
            }
          : undefined,
      });
      setResultWarnings(status.result.warnings ?? []);
      setUnresolvedOfficers([]);
      const completedObjective =
        status.result.scenario?.objective ?? "balanced";
      setLastOptimizeObjective(completedObjective);
      setLastOptimizeEffectiveStrategy(
        status.result.scenario?.effective_strategy ?? null,
      );
      setResolvedContext(status.result.scenario?.resolved_context ?? null);
      saveWarmStartFromRecommendations(
        optimizeWarmStartCacheKey(completedObjective),
        completedRecommendations,
      );
      const activeLoopRun = loopRunContextRef.current;
      if (
        activeLoopRun &&
        activeLoopRun.targetId === status.result.scenario?.hostile
      ) {
        const saved = saveLoopOptimizationResult({
          profileId: activeProfileId,
          context: activeLoopRun,
          shipId: status.result.scenario?.ship ?? shipId,
          shipTier,
          shipLevel,
          recommendations: completedRecommendations,
          reuseFingerprint: status.result.scenario.optimize_reuse_fingerprint,
          simsPerCrew: status.result.scenario.sims,
          strategy: status.result.scenario.effective_strategy,
          maxCandidates: submittedCap,
          // The nearby-level test replays this run's scenario against neighboring rungs.
          scenario: {
            supportBuffs: retainSupportBuffsForShip(
              selectedSupportBuffs,
              status.result.scenario?.ship ?? shipId,
            ),
            enemyType: enemyType || undefined,
            waveDefense,
          },
        });
        clearPendingLoopRun(activeProfileId);
        if (saved.saved) {
          setWorkspaceInfo(
            `New ${activeLoopRun.loopName} best saved for Level ${activeLoopRun.targetLevel} (${activeLoopRun.targetName}). Return to Loops workspace to see the updated ladder.`,
          );
        } else if (saved.reason === "target_moved") {
          const movedTo = movedLoopNameForSavedTarget(
            activeLoopRun.loopId,
            activeLoopRun.targetName,
          );
          setWorkspaceInfo(
            movedTo
              ? `This target moved to the ${movedTo} ladder. Open the rung from that loop to record a new result.`
              : "This target moved to another ladder. Open the rung from that loop to record a new result.",
          );
        } else if (saved.reason === "ladder_reset") {
          setWorkspaceInfo(
            `The ${activeLoopRun.loopName} ladder was reset while this run was pending. Open the rung again to record a new result.`,
          );
        } else if (saved.record) {
          setWorkspaceInfo(
            `Optimization finished, but the saved ${activeLoopRun.loopName} best for this goal is still stronger.`,
          );
        }
      }
      const hits = status.result.scenario?.optimize_history_confirm_hits ?? 0;
      setCachedWarmStartBadge(typeof hits === "number" && hits > 0);
      // Saved results existed but describe a different engine, game data, profile, or matchup, so
      // they were re-simulated. Say so: otherwise a refusal is indistinguishable from a cache miss.
      setStaleCacheRefusedReason(
        status.result.scenario?.optimize_history_reuse_refused === true
          ? (status.result.scenario?.optimize_history_reuse_refused_component ??
              "run")
          : null,
      );
      setLastSim(null);
      if (status.result.duration_ms != null)
        setLastOptimizeDurationMs(status.result.duration_ms);
    } else if (status.status === "error") {
      const detail = status.error?.trim() || "Unknown error";
      setError(`Optimization failed: ${detail}`);
      setCachedWarmStartBadge(false);
      setStaleCacheRefusedReason(null);
    }
    setLoadingOptimize(false);
    setOptimizeProgress(null);
    setOptimizeCrewsDone(null);
    setOptimizeTotalCrews(null);
    setOptimizePhase(null);
    setOptimizeEtaSeconds(null);
    setOptimizeThroughput(null);
    setOptimizePreview(null);
  };

  const applyRunningOptimizeStatus = (status: OptimizeStatusResponse) => {
    if (status.progress != null) setOptimizeProgress(status.progress);
    if (status.crews_done != null) setOptimizeCrewsDone(status.crews_done);
    if (status.total_crews != null) setOptimizeTotalCrews(status.total_crews);
    setOptimizePhase(status.phase ?? null);
    setOptimizeEtaSeconds(
      status.eta_seconds !== undefined && status.eta_seconds !== null
        ? status.eta_seconds
        : null,
    );
    setOptimizeThroughput(
      status.throughput_crews_per_sec !== undefined &&
        status.throughput_crews_per_sec !== null
        ? status.throughput_crews_per_sec
        : null,
    );
    setOptimizePreview(status.progress_preview ?? null);
  };

  /** Subscribe to job progress (SSE with reconnect + backoff, then polling). */
  const beginOptimizeTracking = (
    jobId: string,
    submittedCap: number | null,
    submittedAt: number | null,
    request?: OptimizeRequest,
  ) => {
    currentOptimizeJobIdRef.current = jobId;
    persistOptimizeJob(jobId, activeProfileId, submittedCap, submittedAt);
    sseAttemptRef.current = 0;
    usePollingOnlyRef.current = false;
    if (sseReconnectTimerRef.current) {
      clearTimeout(sseReconnectTimerRef.current);
      sseReconnectTimerRef.current = null;
    }
    if (pollIntervalRef.current) {
      clearInterval(pollIntervalRef.current);
      pollIntervalRef.current = null;
    }
    if (eventSourceRef.current) {
      eventSourceRef.current.close();
      eventSourceRef.current = null;
    }

    let pollInFlight = false;
    const poll = () => {
      if (pollInFlight || currentOptimizeJobIdRef.current !== jobId) return;
      pollInFlight = true;
      getOptimizeStatus(jobId)
        .then((status) => {
          if (currentOptimizeJobIdRef.current !== jobId) return;
          applyRunningOptimizeStatus(status);
          if (status.status === "done" || status.status === "error") {
            applyOptimizeDone(status, submittedCap, request);
          }
        })
        .catch((e) => {
          if (currentOptimizeJobIdRef.current !== jobId) return;
          if (pollIntervalRef.current) {
            clearInterval(pollIntervalRef.current);
            pollIntervalRef.current = null;
          }
          if (sseReconnectTimerRef.current) {
            clearTimeout(sseReconnectTimerRef.current);
            sseReconnectTimerRef.current = null;
          }
          const detail = formatApiError(e);
          setErrorState(
            `Could not read optimization status (${detail}). The job may still be running on the server — refresh the page to reconnect, or start a new optimization.`,
          );
          setErrorSeverity(
            e instanceof ApiError && e.code === API_ERROR_CPU_BUSY
              ? "warning"
              : "error",
          );
          setLoadingOptimize(false);
          setOptimizeStreamMode(null);
          setOptimizeProgress(null);
          setOptimizeCrewsDone(null);
          setOptimizeTotalCrews(null);
          setOptimizePhase(null);
          setOptimizeEtaSeconds(null);
          setOptimizeThroughput(null);
          setOptimizePreview(null);
        })
        .finally(() => {
          pollInFlight = false;
        });
    };

    const startPollingOnly = () => {
      if (pollIntervalRef.current) return;
      usePollingOnlyRef.current = true;
      setOptimizeStreamMode("polling");
      poll();
      pollIntervalRef.current = setInterval(poll, POLL_INTERVAL_MS);
    };

    const openSse = () => {
      if (
        usePollingOnlyRef.current ||
        currentOptimizeJobIdRef.current !== jobId
      )
        return;
      if (typeof EventSource === "undefined") {
        startPollingOnly();
        return;
      }
      if (eventSourceRef.current) {
        eventSourceRef.current.close();
        eventSourceRef.current = null;
      }
      const streamUrl = getOptimizeStreamUrl(jobId);
      const es = new EventSource(streamUrl);
      eventSourceRef.current = es;
      es.onmessage = (event) => {
        if (
          currentOptimizeJobIdRef.current !== jobId ||
          eventSourceRef.current !== es
        )
          return;
        sseAttemptRef.current = 0;
        setOptimizeStreamMode("sse");
        try {
          const status = JSON.parse(event.data) as OptimizeStatusResponse;
          applyRunningOptimizeStatus(status);
          if (status.status === "done" || status.status === "error") {
            es.close();
            eventSourceRef.current = null;
            applyOptimizeDone(status, submittedCap, request);
          }
        } catch {
          /* ignore malformed chunk */
        }
      };
      es.onerror = () => {
        es.close();
        if (eventSourceRef.current !== es) return;
        eventSourceRef.current = null;
        if (
          usePollingOnlyRef.current ||
          currentOptimizeJobIdRef.current !== jobId
        )
          return;
        sseAttemptRef.current += 1;
        const attempt = sseAttemptRef.current;
        if (attempt > MAX_SSE_RECONNECT_ATTEMPTS) {
          startPollingOnly();
          return;
        }
        setOptimizeStreamMode("reconnecting");
        const delayMs = Math.min(
          SSE_BACKOFF_CAP_MS,
          SSE_BACKOFF_BASE_MS * 2 ** (attempt - 1),
        );
        sseReconnectTimerRef.current = setTimeout(() => {
          sseReconnectTimerRef.current = null;
          if (
            currentOptimizeJobIdRef.current !== jobId ||
            usePollingOnlyRef.current
          )
            return;
          openSse();
        }, delayMs);
      };
    };

    openSse();
  };

  // Resume in-flight job after refresh (same tab session + matching profile).
  useEffect(() => {
    const persisted = readPersistedOptimizeJob();
    if (
      !persisted ||
      !profileMatchesPersisted(activeProfileId, persisted.profileId)
    ) {
      return;
    }
    // Restore the loop handoff before consuming a completed job response, so
    // its result is attributed to the original target.
    if (!loopRunContext && loadPendingLoopRun(activeProfileId)) return;
    if (currentOptimizeJobIdRef.current === persisted.jobId) {
      return;
    }

    let cancelled = false;
    const generation = optimizeGenerationRef.current;
    (async () => {
      try {
        const status = await getOptimizeStatus(persisted.jobId);
        if (cancelled || generation !== optimizeGenerationRef.current) return;
        if (status.status === "done" || status.status === "error") {
          clearPersistedOptimizeJob();
          applyRunningOptimizeStatus(status);
          applyOptimizeDone(status, persisted.maxCandidates);
          return;
        }
        setOptimizeSubmittedAt(persisted.submittedAt);
        setLoadingOptimize(true);
        applyRunningOptimizeStatus(status);
        beginOptimizeTracking(
          persisted.jobId,
          persisted.maxCandidates,
          persisted.submittedAt,
        );
      } catch {
        if (!cancelled && generation === optimizeGenerationRef.current)
          clearPersistedOptimizeJob();
      }
    })();

    return () => {
      cancelled = true;
    };
    // Route state can restore the scenario after the profile loads.
  }, [activeProfileId, optimizeInputKey, loopRunContext]);

  // Handle running optimization
  const handleRunOptimize = async () => {
    const preflightError = rosterAnchoringError();
    if (preflightError) {
      setError(preflightError);
      return;
    }
    simGenerationRef.current += 1;
    setLoadingSim(false);
    setLastSim(null);
    setResolvedContext(null);
    setLastOptimizeObjective(null);
    setRanking({ recommendations: [] });
    const previousJobId = currentOptimizeJobIdRef.current;
    if (previousJobId) {
      currentOptimizeJobIdRef.current = null;
      clearPersistedOptimizeJob();
      cancelOptimizeJob(previousJobId).catch(() => {});
    }
    const generation = ++optimizeGenerationRef.current;
    optimizeStartAbortRef.current?.abort();
    const startAbort = new AbortController();
    optimizeStartAbortRef.current = startAbort;
    setError(null);
    setWorkspaceInfo(null);
    setCachedWarmStartBadge(false);
    setStaleCacheRefusedReason(null);
    setResultWarnings([]);
    setUnresolvedOfficers([]);
    const submittedAt = Date.now();
    setOptimizeSubmittedAt(submittedAt);
    setLoadingOptimize(true);
    setLastOptimizeDurationMs(null);
    setOptimizeProgress(null);
    setOptimizeCrewsDone(0);
    setOptimizeTotalCrews(null);
    setOptimizePhase(null);
    setOptimizeEtaSeconds(null);
    setOptimizeThroughput(null);
    setOptimizePreview(null);
    setOptimizeStreamMode(null);
    try {
      const request = buildWorkspaceOptimizeStartBody({
        shipId,
        scenarioId,
        simsPerCrew,
        maxCandidates,
        optimizerStrategy,
        objective,
        belowDecksPoolMode,
        selectedSeeds,
        heuristicsOnly,
        belowDecksStrategy,
        shipTier,
        shipLevel,
        belowDecksSlots: belowDeckSlotCount(shipLevel, belowDeckUnlockLevels),
        supportBuffs: selectedSupportBuffs,
        miningDefense,
        enemyType: enemyType || undefined,
        waveDefense,
        optimizeConstraints: {
          mustIncludeComma: optimizeMustInclude,
          excludeComma: optimizeExclude,
          captainMust: optimizeCaptainMust,
          bridgeMustComma: optimizeBridgeMust,
          belowMustComma: optimizeBelowMust,
          groupsJson: optimizeGroupsJson,
        },
        chainGrind: chainGrindEnabled
          ? {
              enabled: true,
              kills_target: Math.min(50, Math.max(1, chainKillsTarget)),
              secondary:
                chainSecondary !== "min_hull_damage"
                  ? chainSecondary
                  : undefined,
            }
          : undefined,
        warmStartCrews:
          loadWarmStartCrews(optimizeWarmStartCacheKey()) ?? undefined,
        tieredScoutSims,
        tieredTopK,
        tieredRandomExplorationPct,
        localRefinement,
        searchEffort,
        fastDiscovery:
          fastDiscovery && selectedSeeds.length > 0 ? true : undefined,
        noveltyLambdaText,
        noveltyDiverseTopText,
        noveltyPoolText,
        noveltyHistoryAnchors:
          noveltyHistoryAnchors &&
          activeProfileId != null &&
          activeProfileId !== ""
            ? true
            : undefined,
        optimizeCacheKey:
          activeProfileId != null && activeProfileId !== ""
            ? optimizeWarmStartCacheKey()
            : undefined,
        enableLearnedPairPrior,
      });
      const { job_id } = await optimizeStart(request, activeProfileId, {
        signal: startAbort.signal,
        onCpuBusyWait: ({ waitMs, attempt }) => {
          if (generation !== optimizeGenerationRef.current) return;
          const sec = Math.max(1, Math.round(waitMs / 1000));
          setWorkspaceInfo(
            `Server CPU is busy (another simulation or optimization is running). Automatically retrying in ~${sec}s (attempt ${attempt})…`,
          );
        },
      });
      if (generation !== optimizeGenerationRef.current) {
        cancelOptimizeJob(job_id).catch(() => {});
        return;
      }
      optimizeStartAbortRef.current = null;
      setWorkspaceInfo(null);
      beginOptimizeTracking(job_id, maxCandidates, submittedAt, request);
    } catch (e) {
      if (generation !== optimizeGenerationRef.current) return;
      optimizeStartAbortRef.current = null;
      clearPersistedOptimizeJob();
      setWorkspaceInfo(null);
      setErrorFromApiException(e);
      setLoadingOptimize(false);
      setOptimizeStreamMode(null);
      setOptimizeProgress(null);
      setOptimizeCrewsDone(null);
      setOptimizeTotalCrews(null);
      setOptimizePhase(null);
      setOptimizeEtaSeconds(null);
      setOptimizeThroughput(null);
      setOptimizePreview(null);
    }
  };

  const handleCancelOptimize = () => {
    optimizeGenerationRef.current += 1;
    optimizeStartAbortRef.current?.abort();
    optimizeStartAbortRef.current = null;
    setCachedWarmStartBadge(false);
    setStaleCacheRefusedReason(null);
    const jobId = currentOptimizeJobIdRef.current;
    clearPersistedOptimizeJob();
    currentOptimizeJobIdRef.current = null;
    if (eventSourceRef.current) {
      eventSourceRef.current.close();
      eventSourceRef.current = null;
    }
    if (sseReconnectTimerRef.current) {
      clearTimeout(sseReconnectTimerRef.current);
      sseReconnectTimerRef.current = null;
    }
    if (pollIntervalRef.current) {
      clearInterval(pollIntervalRef.current);
      pollIntervalRef.current = null;
    }
    usePollingOnlyRef.current = false;
    sseAttemptRef.current = 0;
    if (jobId) {
      cancelOptimizeJob(jobId).catch(() => {});
    }
    setWorkspaceInfo(
      "Optimization cancelled. The server may still finish this job in the background; wait a moment before starting another run on the same scenario if you see odd results.",
    );
    setLoadingOptimize(false);
    setOptimizeStreamMode(null);
    setOptimizeProgress(null);
    setOptimizeCrewsDone(null);
    setOptimizeTotalCrews(null);
    setOptimizePhase(null);
    setOptimizeEtaSeconds(null);
    setOptimizeThroughput(null);
    setOptimizePreview(null);
  };

  // Handle saving a preset
  const handleSavePreset = async () => {
    if (!shipId || !scenarioId) {
      setError("Choose a ship and a target before saving a preset.");
      return;
    }
    setError(null);
    setWorkspaceInfo(null);
    setSavingPreset(true);
    try {
      await savePreset(
        {
          name: savePresetName.trim() || "Unnamed",
          ship: shipId,
          scenario: scenarioId,
          crew: {
            captain: crew.captain,
            bridge: crew.bridge,
            below_deck: crew.belowDeck,
          },
        },
        activeProfileId,
      );
      setShowSavePreset(false);
      setWorkspaceInfo(
        `Saved “${savePresetName.trim() || "Unnamed"}” in Results Library.`,
      );
      setSavePresetName("");
    } catch (e) {
      setErrorFromApiException(e);
    } finally {
      setSavingPreset(false);
    }
  };

  return {
    // Scenario
    shipId,
    loopShipId: loopRunContext?.specialtyShipIds?.includes(
      loopRunContext.shipId,
    )
      ? loopRunContext.shipId
      : undefined,
    setShipId,
    scenarioId,
    setScenarioId: (next: string) => {
      if (
        next !== scenarioId &&
        loopRunContext?.targetId === scenarioId &&
        isTransogenLoop(loopRunContext.loopId)
      ) {
        setSelectedSupportBuffs((ids) =>
          ids.filter((id) => id !== SQUALL_DEFENSES_ID),
        );
      }
      setScenarioId(next);
    },
    enemyType,
    setEnemyType,
    waveDefense,
    setWaveDefense,
    inferredEnemyType,
    setInferredEnemyType,
    eligibility,
    shipTier,
    setShipTier,
    shipLevel,
    setShipLevel,
    belowDeckUnlockLevels,
    setBelowDeckUnlockLevels,
    // Crew
    crew,
    setCrew,
    officerOptions,
    // Simulation
    simResult: lastSim?.stats ?? null,
    simRequest: lastSim?.request ?? null,
    resolvedContext,
    resetResults,
    resultWarnings,
    unresolvedOfficers,
    loadingSim,
    handleRunSim,
    // Optimization
    recommendations,
    optimizeRequest,
    loadingOptimize,
    handleRunOptimize,
    handleCancelOptimize,
    optimizeProgress,
    optimizeSubmittedAt: loadingOptimize ? optimizeSubmittedAt : null,
    optimizeCrewsDone,
    optimizeTotalCrews,
    optimizePhase,
    optimizeEtaSeconds,
    optimizeThroughput,
    optimizePreview,
    estimate,
    lastOptimizeDurationMs,
    lastOptimizeObjective,
    lastOptimizeEffectiveStrategy,
    cachedWarmStartBadge,
    staleCacheRefusedReason,
    // Optimization parameters
    optimizerSettings,
    updateOptimizerSettings,
    simsPerCrew,
    setSimsPerCrew,
    maxCandidates,
    setMaxCandidates,
    belowDecksPoolMode,
    setBelowDecksPoolMode,
    selectedSupportBuffs,
    miningDefense,
    setSelectedSupportBuffs: setValidatedSelectedSupportBuffs,
    // Heuristics
    availableSeeds,
    selectedSeeds,
    setSelectedSeeds,
    heuristicsOnly,
    setHeuristicsOnly,
    fastDiscovery,
    setFastDiscovery,
    belowDecksStrategy,
    setBelowDecksStrategy,
    chainGrindEnabled,
    setChainGrindEnabled,
    chainKillsTarget,
    setChainKillsTarget,
    chainSecondary,
    setChainSecondary,
    optimizerStrategy,
    setOptimizerStrategy,
    tieredScoutSims,
    setTieredScoutSims,
    tieredTopK,
    setTieredTopK,
    tieredRandomExplorationPct,
    setTieredRandomExplorationPct,
    localRefinement,
    setLocalRefinement,
    enableLearnedPairPrior,
    setEnableLearnedPairPrior,
    noveltyLambdaText,
    setNoveltyLambdaText,
    noveltyDiverseTopText,
    setNoveltyDiverseTopText,
    noveltyPoolText,
    setNoveltyPoolText,
    noveltyHistoryAnchors,
    setNoveltyHistoryAnchors,
    optimizeMustInclude,
    setOptimizeMustInclude,
    optimizeExclude,
    setOptimizeExclude,
    optimizeCaptainMust,
    setOptimizeCaptainMust,
    optimizeBridgeMust,
    setOptimizeBridgeMust,
    optimizeBelowMust,
    setOptimizeBelowMust,
    optimizeGroupsJson,
    setOptimizeGroupsJson,
    // Presets
    showSavePreset,
    setShowSavePreset,
    savePresetName,
    setSavePresetName,
    savingPreset,
    handleSavePreset,
    // UI
    rightPanelCollapsed,
    setRightPanelCollapsed,
    error,
    errorSeverity,
    setError,
    workspaceInfo,
    setWorkspaceInfo,
    optimizeStreamMode,
    activeProfileId,
  };
}
