import type {
  ChainGrindRequestBody,
  OptimizationObjective,
  OptimizeCrewConstraintsBody,
  OptimizerStrategyType,
  WarmStartCrewBody,
} from "./api";
import { validatedOfficerGroups } from "./optimizerGroups";
import {
  miningDefenseFields,
  normalizeSupportBuffSelection,
  retainSupportBuffsForShip,
  SQUALL_DEFENSES_ID,
} from "./supportBuffs";
import type { CrewState } from "./types";

/** Params for POST /api/simulate from workspace UI (single-crew Monte Carlo). */
export function buildWorkspaceSimulateParams(args: {
  shipId: string;
  scenarioId: string;
  crew: CrewState;
  simsPerCrew: number;
  shipTier: number;
  shipLevel: number;
  supportBuffs?: readonly string[];
  miningDefense?: boolean;
  enemyType?: string;
  waveDefense?: boolean;
}): {
  ship: string;
  hostile: string;
  crew: {
    captain: string;
    bridge: (string | null)[];
    below_deck: (string | null)[];
  };
  num_sims: number;
  ship_tier: number;
  ship_level: number;
  support_buffs?: string[];
  game_context?: "mining_node";
  attacker_is_defending?: boolean;
  enemy_type?: string;
  wave_defense?: boolean;
} | null {
  if (!args.crew.captain) return null;
  const support_buffs = retainSupportBuffsForShip(
    normalizeSupportBuffSelection(args.supportBuffs).ids,
    args.shipId || "uss_saladin",
  );

  return {
    ship: args.shipId || "uss_saladin",
    hostile: args.scenarioId || "2918121098",
    crew: {
      captain: args.crew.captain,
      bridge: args.crew.bridge,
      below_deck: args.crew.belowDeck,
    },
    num_sims: args.simsPerCrew,
    ship_tier: args.shipTier,
    ship_level: args.shipLevel,
    ...(support_buffs.length > 0 ? { support_buffs } : {}),
    ...miningDefenseFields(
      args.miningDefense || support_buffs.includes(SQUALL_DEFENSES_ID),
    ),
    ...(args.enemyType ? { enemy_type: args.enemyType } : {}),
    ...(args.waveDefense === true ? { wave_defense: true } : {}),
  };
}

export function splitOfficerList(s: string | undefined): string[] {
  if (!s?.trim()) return [];
  return s
    .split(/[,;]+/)
    .map((x) => x.trim())
    .filter(Boolean);
}

/** Join officer display names for comma-separated optimize form fields / API `captain_must_be`. */
export function joinOfficerList(names: string[]): string {
  return names
    .map((x) => x.trim())
    .filter(Boolean)
    .join(", ");
}

/** Build API `constraints` object from Workspace form strings (omit when empty). */
export function buildOptimizeConstraintsFromForm(args: {
  mustIncludeComma: string;
  excludeComma: string;
  captainMust: string;
  bridgeMustComma: string;
  belowMustComma: string;
  groupsJson: string;
}): OptimizeCrewConstraintsBody | undefined {
  const must_include = splitOfficerList(args.mustIncludeComma);
  const exclude = splitOfficerList(args.excludeComma);
  const bridge_must_include = splitOfficerList(args.bridgeMustComma);
  const below_decks_must_include = splitOfficerList(args.belowMustComma);
  const captainList = splitOfficerList(args.captainMust);
  const captain_must_be =
    captainList.length > 0 ? joinOfficerList(captainList) : undefined;
  const groups = validatedOfficerGroups(args.groupsJson);
  if (
    !must_include.length &&
    !exclude.length &&
    !bridge_must_include.length &&
    !below_decks_must_include.length &&
    captainList.length === 0 &&
    !groups?.length
  ) {
    return undefined;
  }
  const body: OptimizeCrewConstraintsBody = {};
  if (must_include.length) body.must_include = must_include;
  if (exclude.length) body.exclude = exclude;
  if (bridge_must_include.length)
    body.bridge_must_include = bridge_must_include;
  if (below_decks_must_include.length)
    body.below_decks_must_include = below_decks_must_include;
  if (captain_must_be) body.captain_must_be = captain_must_be;
  if (groups?.length) body.groups = groups;
  return body;
}

/** Match server `MAX_NOVELTY_DIVERSE_TOP` / `MAX_NOVELTY_POOL` (`src/server/api/requests.rs`). */
const MAX_NOVELTY_DIVERSE_TOP_UI = 500;
const MAX_NOVELTY_POOL_UI = 10_000;

/** Optional MMR / novelty fields for `POST /api/optimize/start` (omit when lambda blank). */
export function noveltyFieldsForOptimizeBody(args: {
  noveltyLambdaText: string;
  noveltyDiverseTopText: string;
  noveltyPoolText: string;
  noveltyHistoryAnchors?: boolean;
}): {
  novelty_lambda?: number;
  novelty_diverse_top?: number;
  novelty_pool?: number;
  novelty_history_anchors?: boolean;
} {
  const lamStr = args.noveltyLambdaText.trim();
  if (!lamStr) return {};
  const novelty_lambda = Number(lamStr);
  if (
    !Number.isFinite(novelty_lambda) ||
    novelty_lambda <= 0 ||
    novelty_lambda > 1
  ) {
    return {};
  }
  const out: {
    novelty_lambda: number;
    novelty_diverse_top?: number;
    novelty_pool?: number;
    novelty_history_anchors?: boolean;
  } = { novelty_lambda };

  const dStr = args.noveltyDiverseTopText.trim();
  if (dStr) {
    const d = parseInt(dStr, 10);
    if (Number.isFinite(d) && d >= 1 && d <= MAX_NOVELTY_DIVERSE_TOP_UI) {
      out.novelty_diverse_top = d;
    }
  }
  const pStr = args.noveltyPoolText.trim();
  if (pStr) {
    const p = parseInt(pStr, 10);
    if (Number.isFinite(p) && p >= 2 && p <= MAX_NOVELTY_POOL_UI) {
      out.novelty_pool = p;
    }
  }
  if (args.noveltyHistoryAnchors === true) {
    out.novelty_history_anchors = true;
  }
  return out;
}

/** Body for POST /api/optimize/start from workspace UI (mirrors handleRunOptimize). */
export function buildWorkspaceOptimizeStartBody(args: {
  shipId: string;
  scenarioId: string;
  simsPerCrew: number;
  maxCandidates: number | null;
  objective?: OptimizationObjective;
  optimizerStrategy: OptimizerStrategyType;
  /** Below-decks pool tier — `strict` (default), `scored`, or `relaxed`. */
  belowDecksPoolMode: import("./optimizeWarmStart").BelowDecksPoolMode;
  selectedSeeds: string[];
  heuristicsOnly: boolean;
  belowDecksStrategy: "ordered" | "exploration";
  shipTier: number;
  shipLevel: number;
  belowDecksSlots?: number;
  supportBuffs?: readonly string[];
  miningDefense?: boolean;
  optimizeConstraints?: {
    mustIncludeComma: string;
    excludeComma: string;
    captainMust: string;
    bridgeMustComma: string;
    belowMustComma: string;
    groupsJson: string;
  };
  /** Chain grind: sequential fights, hull carry-over, full shields each link. */
  chainGrind?: ChainGrindRequestBody;
  /** Deduped crews prepended before generated candidates (localStorage warm-start). */
  warmStartCrews?: WarmStartCrewBody[];
  /** Tiered only: scout sims per crew (omit for server default 500). */
  tieredScoutSims?: number | null;
  /** Tiered only: crews promoted to full confirmation (omit for server default 20). */
  tieredTopK?: number | null;
  /** Tiered only: fraction (0, 0.5] of scout candidates swapped for stratified-random crews (omit = off). */
  tieredRandomExplorationPct?: number | null;
  /** Tiered and genetic: hill-climb around the top finalists after the main search (omit = off). */
  localRefinement?: boolean;
  /** Portfolio only: `deep` polishes the top crews until no swap helps (omit = standard). */
  searchEffort?: "standard" | "deep";
  /** Merge heuristic seeds into main optimize warm-start (requires non-empty selected seeds). */
  fastDiscovery?: boolean;
  /** MMR blend in (0, 1]; blank = omit (pure strength ordering). */
  noveltyLambdaText?: string;
  noveltyDiverseTopText?: string;
  noveltyPoolText?: string;
  /** Use persisted optimize_history crews as MMR redundancy anchors (profile + cache key + chain). */
  noveltyHistoryAnchors?: boolean;
  /** Opaque key for server-side optimize history (`profiles/{id}/optimize_history.json`). */
  optimizeCacheKey?: string | null;
  /** Analytical prefilter: learned pair co-occurrence prior toggle (default true). */
  enableLearnedPairPrior?: boolean;
  /** Combat scenario for officer eligibility filtering (snake_case EnemyType). */
  enemyType?: string;
  /** Additive Wave Defense toggle (`waves` combined with base target context). */
  waveDefense?: boolean;
}) {
  const constraints = args.optimizeConstraints
    ? buildOptimizeConstraintsFromForm(args.optimizeConstraints)
    : undefined;

  const support_buffs = retainSupportBuffsForShip(
    normalizeSupportBuffSelection(args.supportBuffs).ids,
    args.shipId || "uss_saladin",
  );

  // Long constraint namespaces remain usable in localStorage. Server history is
  // optional and has a stricter 512-byte, control-free key contract.
  const cacheKey = args.optimizeCacheKey?.trim();
  const serverCacheKey =
    cacheKey &&
    new TextEncoder().encode(cacheKey).byteLength <= 512 &&
    !/\p{Cc}/u.test(cacheKey)
      ? cacheKey
      : undefined;

  return {
    ship: args.shipId || "uss_saladin",
    hostile: args.scenarioId || "2918121098",
    ...(args.enemyType ? { enemy_type: args.enemyType } : {}),
    ...(args.waveDefense === true ? { wave_defense: true } : {}),
    sims: args.simsPerCrew,
    max_candidates: args.maxCandidates ?? undefined,
    strategy: args.optimizerStrategy,
    ...(args.objective &&
    args.objective !== "balanced" &&
    args.optimizerStrategy !== "linear_eval" &&
    !args.chainGrind?.enabled
      ? { objective: args.objective }
      : {}),
    below_decks_pool_mode:
      args.belowDecksPoolMode !== "strict"
        ? args.belowDecksPoolMode
        : undefined,
    heuristics_seeds:
      args.selectedSeeds.length > 0 ? args.selectedSeeds : undefined,
    heuristics_only: args.heuristicsOnly || undefined,
    below_decks_strategy:
      args.belowDecksStrategy !== "ordered"
        ? args.belowDecksStrategy
        : undefined,
    ship_tier: args.shipTier,
    ship_level: args.shipLevel,
    below_decks_slots:
      args.belowDecksSlots != null && args.belowDecksSlots >= 0
        ? args.belowDecksSlots
        : undefined,
    ...(support_buffs.length > 0 ? { support_buffs } : {}),
    ...miningDefenseFields(
      args.miningDefense || support_buffs.includes(SQUALL_DEFENSES_ID),
    ),
    ...(constraints ? { constraints } : {}),
    ...(args.chainGrind?.enabled
      ? {
          chain: {
            enabled: true,
            kills_target: args.chainGrind.kills_target,
            ...(args.chainGrind.secondary &&
            args.chainGrind.secondary !== "min_hull_damage"
              ? { secondary: args.chainGrind.secondary }
              : {}),
          } satisfies ChainGrindRequestBody,
        }
      : {}),
    ...(args.warmStartCrews && args.warmStartCrews.length > 0
      ? { warm_start_crews: args.warmStartCrews }
      : {}),
    ...((args.optimizerStrategy === "tiered" ||
      args.optimizerStrategy === "portfolio") &&
    args.tieredScoutSims != null &&
    args.tieredScoutSims > 0
      ? { tiered_scout_sims: args.tieredScoutSims }
      : {}),
    ...((args.optimizerStrategy === "tiered" ||
      args.optimizerStrategy === "portfolio") &&
    args.tieredTopK != null &&
    args.tieredTopK > 0
      ? { tiered_top_k: args.tieredTopK }
      : {}),
    ...(args.optimizerStrategy === "tiered" &&
    args.tieredRandomExplorationPct != null &&
    args.tieredRandomExplorationPct > 0
      ? { tiered_random_exploration_pct: args.tieredRandomExplorationPct }
      : {}),
    // The server ignores the flag on the other strategies; omitting it there keeps the request
    // body an honest description of what the run will do.
    ...(args.localRefinement === true &&
    (args.optimizerStrategy === "tiered" ||
      args.optimizerStrategy === "genetic" ||
      args.optimizerStrategy === "portfolio")
      ? { local_refinement: true }
      : {}),
    // Portfolio-only knob; omitted for standard effort so default requests are unchanged.
    ...(args.searchEffort === "deep" && args.optimizerStrategy === "portfolio"
      ? { search_effort: "deep" as const }
      : {}),
    ...(args.fastDiscovery === true ? { fast_discovery: true } : {}),
    ...noveltyFieldsForOptimizeBody({
      noveltyLambdaText: args.noveltyLambdaText ?? "",
      noveltyDiverseTopText: args.noveltyDiverseTopText ?? "",
      noveltyPoolText: args.noveltyPoolText ?? "",
      noveltyHistoryAnchors: args.noveltyHistoryAnchors,
    }),
    ...(serverCacheKey ? { optimize_cache_key: serverCacheKey } : {}),
    ...(args.enableLearnedPairPrior === false
      ? { enable_learned_pair_prior: false }
      : {}),
  };
}
