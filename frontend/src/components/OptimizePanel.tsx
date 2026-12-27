import {
  PanelRightClose,
  PanelRightOpen,
  SlidersHorizontal,
} from "lucide-react";
import { memo } from "react";
import type { OfficerListItem } from "../lib/api";
import type {
  OptimizerSettings,
  UpdateOptimizerSettings,
} from "../lib/useOptimizerSettings";
import ChainSection from "./optimize/ChainSection";
import ConstraintsSection from "./optimize/ConstraintsSection";
import DiversitySection from "./optimize/DiversitySection";
import ProgressSection, {
  type OptimizerProgress,
} from "./optimize/ProgressSection";
import SearchScopeSection from "./optimize/SearchScopeSection";
import StarterCrewsSection from "./optimize/StarterCrewsSection";
import StrategySection, { TrialsSection } from "./optimize/StrategySection";
import "./OptimizePanel.css";

const rankingHelp: Record<OptimizerSettings["objective"], string> = {
  balanced: "Crews rank by 80% win rate plus 20% average hull remaining.",
  win_rate: "Crews rank by win rate. Ties favor more hull remaining.",
  round_one: "Crews rank by the chance of a first-round kill.",
  hull_remaining:
    "Crews rank by average hull remaining. Losses and stalls count as zero.",
  damage_dealt:
    "Crews rank by the average fraction of enemy hull removed across all fights.",
  loot_per_kill:
    "Ranks by expected loot per attempt (win chance × loot on a kill). Losses and stalls pay zero. Use this when each attempt costs tokens.",
  loot_per_hull:
    "Crews rank by effective loot per trip (win rate × loot per kill over hull lost, smoothly capped by cargo hold).",
};

function rankText(settings: OptimizerSettings) {
  return settings.optimizerStrategy === "linear_eval"
    ? "Ranking: estimated hull damage dealt, highest first."
    : settings.chainGrindEnabled
      ? "Ranking: chain success rate first, then secondary among successful trials."
      : rankingHelp[settings.objective];
}

interface OptimizePanelProps {
  collapsed: boolean;
  onToggleCollapsed: () => void;
  officerOptions: OfficerListItem[];
  availableSeeds: string[];
  settings: OptimizerSettings;
  onChange: UpdateOptimizerSettings;
  progress: OptimizerProgress;
}

export default memo(function OptimizePanel({
  collapsed,
  onToggleCollapsed,
  officerOptions,
  availableSeeds,
  settings,
  onChange,
  progress,
}: OptimizePanelProps) {
  return (
    <aside
      className="optimize-panel"
      id="strategy"
      data-collapsed={collapsed}
      tabIndex={-1}
      aria-label="Optimizer strategy"
    >
      <div className="strategy-heading">
        <h2>
          <SlidersHorizontal size={17} />
          Strategy
        </h2>
        <button
          type="button"
          onClick={onToggleCollapsed}
          aria-label={collapsed ? "Expand panel" : "Collapse panel"}
          aria-expanded={!collapsed}
          title={collapsed ? "Expand strategy" : "Collapse strategy"}
        >
          {collapsed ? (
            <PanelRightOpen size={18} />
          ) : (
            <PanelRightClose size={18} />
          )}
        </button>
      </div>
      <div className="strategy-fields" hidden={collapsed}>
        <div className="strategy-core">
          <StrategySection
            settings={settings}
            onChange={onChange}
            rankingHelp={rankText(settings)}
          />
        </div>
        <div className="strategy-sections">
          <TrialsSection settings={settings} onChange={onChange} />
          <StarterCrewsSection
            settings={settings}
            onChange={onChange}
            availableSeeds={availableSeeds}
          />
          <ChainSection settings={settings} onChange={onChange} />
          <DiversitySection settings={settings} onChange={onChange} />
          <ConstraintsSection
            settings={settings}
            onChange={onChange}
            officerOptions={officerOptions}
          />
          <SearchScopeSection settings={settings} onChange={onChange} />
        </div>
        <ProgressSection {...progress} />
      </div>
    </aside>
  );
});
