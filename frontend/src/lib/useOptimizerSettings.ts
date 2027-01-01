import {
  type Dispatch,
  type SetStateAction,
  useCallback,
  useMemo,
  useState,
} from "react";
import type {
  ChainSecondaryObjective,
  OptimizationObjective,
  OptimizerStrategyType,
} from "./api";
import type { BelowDecksPoolMode } from "./optimizeWarmStart";

export interface SeedSettings {
  selectedSeeds: string[];
  heuristicsOnly: boolean;
  fastDiscovery: boolean;
  belowDecksStrategy: "ordered" | "exploration";
}
export type SearchEffort = "standard" | "deep";
export const objectiveLabels = {
  balanced: "Balanced",
  win_rate: "Win rate",
  round_one: "Round-one kills",
  hull_remaining: "Hull remaining",
  damage_dealt: "Enemy hull removed",
  loot_per_kill: "Max loot per kill",
  loot_per_hull: "Loot per hull",
} satisfies Record<OptimizationObjective, string>;

export interface StrategySettings {
  objective: OptimizationObjective;
  optimizerStrategy: OptimizerStrategyType;
  tieredScoutSims: number | null;
  tieredTopK: number | null;
  tieredRandomExplorationPct: number | null;
  enableLearnedPairPrior: boolean;
  localRefinement: boolean;
  /** Portfolio only: `deep` hill-climbs the top crews until no swap helps (about 2-7x longer). */
  searchEffort: SearchEffort;
}
export interface DiversitySettings {
  noveltyLambdaText: string;
  noveltyDiverseTopText: string;
  noveltyPoolText: string;
  noveltyHistoryAnchors: boolean;
}
export interface ConstraintSettings {
  optimizeMustInclude: string;
  optimizeExclude: string;
  optimizeCaptainMust: string;
  optimizeBridgeMust: string;
  optimizeBelowMust: string;
  /** Saved representation and existing API conversion remain compatible. */
  optimizeGroupsJson: string;
}
export interface ChainSettings {
  chainGrindEnabled: boolean;
  chainKillsTarget: number;
  chainSecondary: ChainSecondaryObjective;
}
export interface SearchScopeSettings {
  maxCandidates: number | null;
  belowDecksPoolMode: BelowDecksPoolMode;
}
export interface OptimizerSettings
  extends SeedSettings,
    StrategySettings,
    DiversitySettings,
    ConstraintSettings,
    ChainSettings,
    SearchScopeSettings {}

export type UpdateOptimizerSettings = (
  patch: Partial<OptimizerSettings>,
) => void;

/**
 * Crews that a search tests unless the player picks another number. The server
 * uses the same number when a Portfolio request names none
 * (`DEFAULT_PORTFOLIO_CANDIDATES` in `src/optimizer/portfolio.rs`).
 */
export const DEFAULT_MAX_CREWS = 4096;

export function defaultOptimizerSettings(): OptimizerSettings {
  return {
    maxCandidates: DEFAULT_MAX_CREWS,
    belowDecksPoolMode: "strict",
    objective: "balanced",
    optimizerStrategy: "portfolio",
    tieredScoutSims: null,
    tieredTopK: null,
    tieredRandomExplorationPct: null,
    enableLearnedPairPrior: true,
    localRefinement: false,
    searchEffort: "standard",
    selectedSeeds: [],
    heuristicsOnly: false,
    fastDiscovery: false,
    belowDecksStrategy: "ordered",
    noveltyLambdaText: "",
    noveltyDiverseTopText: "",
    noveltyPoolText: "",
    noveltyHistoryAnchors: false,
    optimizeMustInclude: "",
    optimizeExclude: "",
    optimizeCaptainMust: "",
    optimizeBridgeMust: "",
    optimizeBelowMust: "",
    optimizeGroupsJson: "",
    chainGrindEnabled: false,
    chainKillsTarget: 3,
    chainSecondary: "min_hull_damage",
  };
}

type FieldSetters = {
  [K in keyof OptimizerSettings]: Dispatch<
    SetStateAction<OptimizerSettings[K]>
  >;
};

export function useOptimizerSettings() {
  const [settings, setSettings] = useState(defaultOptimizerSettings);
  const update = useCallback<UpdateOptimizerSettings>(
    (patch) => setSettings((previous) => ({ ...previous, ...patch })),
    [],
  );
  // Existing workspace actions can keep their field setters. New panel settings
  // use the typed patch callback and need no additional prop/setter plumbing.
  const setters = useMemo(() => {
    function forField<K extends keyof OptimizerSettings>(
      key: K,
    ): Dispatch<SetStateAction<OptimizerSettings[K]>> {
      return (value) =>
        setSettings((previous) => ({
          ...previous,
          [key]: typeof value === "function" ? value(previous[key]) : value,
        }));
    }
    return Object.fromEntries(
      (
        Object.keys(defaultOptimizerSettings()) as (keyof OptimizerSettings)[]
      ).map((key) => [key, forField(key)]),
    ) as FieldSetters;
  }, []);
  return { settings, update, setters };
}
