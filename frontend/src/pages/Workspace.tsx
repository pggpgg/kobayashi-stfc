import {
  ChartNoAxesCombined,
  ChevronUp,
  SlidersHorizontal,
  Users,
} from "lucide-react";
import "./Workspace.css";
import { useEffect, useMemo, useState } from "react";
import CrewBuilder from "../components/CrewBuilder";
import GuidedModePanel, {
  type GuidedStep,
} from "../components/GuidedModePanel";
import OptimizePanel from "../components/OptimizePanel";
import SavePresetModal from "../components/SavePresetModal";
import SimResults from "../components/SimResults";
import WorkspaceHeader from "../components/WorkspaceHeader";
import { useWorkspaceMode } from "../contexts/WorkspaceModeContext";
import { retainSupportBuffsForShip } from "../lib/supportBuffs";
import { belowDeckSlotCount } from "../lib/types";
import { useWorkspace } from "../lib/useWorkspace";

function jumpToSection(id: string) {
  const section = document.getElementById(id);
  section?.focus({ preventScroll: true });
  section?.scrollIntoView?.({ block: "start" });
}

export default function Workspace() {
  const ws = useWorkspace();
  const { mode, setMode } = useWorkspaceMode();
  const { officerOptions } = ws;
  const [guidedStep, setGuidedStep] = useState<GuidedStep>(0);

  useEffect(() => {
    if (mode !== "guided") setGuidedStep(0);
  }, [mode]);

  const applicableSupportBuffs = useMemo(
    () => retainSupportBuffsForShip(ws.selectedSupportBuffs, ws.shipId),
    [ws.selectedSupportBuffs, ws.shipId],
  );
  const compareWorkspace = useMemo(
    () =>
      ws.shipId && ws.scenarioId
        ? {
            ship: ws.shipId,
            hostile: ws.scenarioId,
            shipTier: ws.shipTier,
            shipLevel: ws.shipLevel,
            numSims: ws.simsPerCrew,
            belowDecksSlots: belowDeckSlotCount(
              ws.shipLevel,
              ws.belowDeckUnlockLevels,
            ),
            profileId: ws.activeProfileId,
            ...(applicableSupportBuffs.length > 0
              ? { supportBuffs: applicableSupportBuffs }
              : {}),
            enemyType: ws.enemyType,
            miningDefense: ws.miningDefense,
            waveDefense: ws.waveDefense,
            belowDecksPoolMode: ws.optimizerSettings?.belowDecksPoolMode,
          }
        : null,
    [
      ws.shipId,
      ws.scenarioId,
      ws.shipTier,
      ws.shipLevel,
      ws.simsPerCrew,
      ws.belowDeckUnlockLevels,
      ws.activeProfileId,
      applicableSupportBuffs,
      ws.enemyType,
      ws.miningDefense,
      ws.waveDefense,
      ws.optimizerSettings?.belowDecksPoolMode,
    ],
  );

  const handleLoadCrewFromResults = (loaded: {
    captain: string;
    bridge: string[];
    below_decks: string[];
  }) => {
    const byKey = new Map<string, string>();
    for (const o of officerOptions) {
      byKey.set(o.name.trim().toLowerCase(), o.id);
      byKey.set(o.id.trim().toLowerCase(), o.id);
    }
    const resolveId = (raw: string | undefined): string | null => {
      const trimmed = raw?.trim();
      if (!trimmed) return null;
      return byKey.get(trimmed.toLowerCase()) ?? trimmed;
    };
    const bdSlots = belowDeckSlotCount(ws.shipLevel, ws.belowDeckUnlockLevels);
    const belowDeck: (string | null)[] = Array.from(
      { length: Math.max(bdSlots, loaded.below_decks.length) },
      (_, idx) => resolveId(loaded.below_decks[idx]),
    ).slice(0, bdSlots);
    ws.setCrew({
      captain: resolveId(loaded.captain),
      bridge: [resolveId(loaded.bridge[0]), resolveId(loaded.bridge[1])],
      belowDeck,
    });
    ws.setWorkspaceInfo(
      `Loaded ${loaded.captain} into Crew Builder for simulation or tweaking.`,
    );
    if (mode === "guided") setGuidedStep(1);
    requestAnimationFrame(() => jumpToSection("crew-section"));
  };

  return (
    <div className="workspace">
      {mode === "guided" && (
        <GuidedModePanel
          step={guidedStep}
          onStepChange={setGuidedStep}
          shipSelected={Boolean(ws.shipId)}
          targetSelected={Boolean(ws.scenarioId)}
          crewReady={Boolean(
            ws.crew.captain && ws.crew.bridge[0] && ws.crew.bridge[1],
          )}
          running={ws.loadingSim || ws.loadingOptimize}
          optimizing={ws.loadingOptimize}
          hasResults={Boolean(ws.simResult || ws.recommendations.length > 0)}
          onRunSim={ws.handleRunSim}
          onRunOptimize={ws.handleRunOptimize}
          onCancelOptimize={ws.handleCancelOptimize}
          onRestart={ws.resetResults}
          onExit={() => setMode("roster")}
        />
      )}
      {(mode !== "guided" || guidedStep < 3) && (
        <WorkspaceHeader
          review={mode === "guided" && guidedStep > 0}
          onViewResults={
            ws.loadingOptimize ||
            ws.simResult ||
            ws.lastOptimizeObjective ||
            ws.recommendations.length
              ? () => jumpToSection("guided-results")
              : undefined
          }
          shipId={ws.shipId}
          loopShipId={ws.loopShipId}
          scenarioId={ws.scenarioId}
          onShipIdChange={ws.setShipId}
          onScenarioIdChange={ws.setScenarioId}
          enemyType={ws.enemyType}
          onEnemyTypeChange={ws.setEnemyType}
          waveDefense={ws.waveDefense}
          onWaveDefenseChange={ws.setWaveDefense}
          onInferredEnemyTypeChange={ws.setInferredEnemyType}
          shipTier={ws.shipTier}
          onShipTierChange={ws.setShipTier}
          shipLevel={ws.shipLevel}
          onShipLevelChange={ws.setShipLevel}
          onBelowDeckUnlockLevelsChange={ws.setBelowDeckUnlockLevels}
          crew={ws.crew}
          simsPerCrew={ws.simsPerCrew}
          onSimsPerCrewChange={ws.setSimsPerCrew}
          estimate={ws.estimate}
          lastOptimizeDurationMs={ws.lastOptimizeDurationMs}
          onRunSim={ws.handleRunSim}
          onRunOptimize={ws.handleRunOptimize}
          onCancelOptimize={ws.handleCancelOptimize}
          onSavePreset={() => {
            ws.setError(null);
            ws.setShowSavePreset(true);
          }}
          loadingSim={ws.loadingSim}
          loadingOptimize={ws.loadingOptimize}
          optimizeProgress={ws.optimizeProgress}
          optimizeCrewsDone={ws.optimizeCrewsDone}
          optimizeTotalCrews={ws.optimizeTotalCrews}
          optimizePhase={ws.optimizePhase}
          optimizeEtaSeconds={ws.optimizeEtaSeconds}
          optimizeStreamMode={ws.optimizeStreamMode}
          selectedSupportBuffs={ws.selectedSupportBuffs}
          onSelectedSupportBuffsChange={ws.setSelectedSupportBuffs}
        />
      )}
      {mode === "guided" &&
        guidedStep === 2 &&
        ws.crew.captain &&
        ws.crew.bridge.every(Boolean) && (
          <section className="guided-review">
            <h2>Simulation crew</h2>
            <dl>
              {[ws.crew.captain, ...ws.crew.bridge, ...ws.crew.belowDeck].map(
                (id, i) =>
                  id && (
                    <div key={id}>
                      <dt>
                        {i === 0
                          ? "Captain"
                          : i <= 2
                            ? `Bridge ${i}`
                            : `Below ${i - 2}`}
                      </dt>
                      <dd>
                        {officerOptions.find((o) => o.id === id)?.name ?? id}
                      </dd>
                    </div>
                  ),
              )}
            </dl>
            <p>
              Run simulation tests these officers. Find best crew searches your
              roster.
            </p>
          </section>
        )}
      <SavePresetModal
        open={ws.showSavePreset}
        savePresetName={ws.savePresetName}
        onSavePresetNameChange={ws.setSavePresetName}
        savingPreset={ws.savingPreset}
        error={ws.error}
        onSave={ws.handleSavePreset}
        onClose={() => {
          ws.setError(null);
          ws.setShowSavePreset(false);
        }}
      />
      {ws.workspaceInfo && (
        <div
          role="status"
          style={{
            padding: "0.5rem 1rem",
            background: "var(--surface)",
            border: "1px solid var(--border)",
            borderRadius: 8,
            overflowWrap: "anywhere",
            color: "var(--text)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
          }}
        >
          <span style={{ fontSize: "0.9rem" }}>{ws.workspaceInfo}</span>
          <button
            type="button"
            onClick={() => ws.setWorkspaceInfo(null)}
            style={{
              flexShrink: 0,
              padding: "0.25rem 0.6rem",
              fontSize: "0.8rem",
              background: "var(--surface)",
              border: "1px solid var(--border)",
              borderRadius: 4,
              color: "var(--text)",
            }}
          >
            Dismiss
          </button>
        </div>
      )}
      {ws.error && !ws.showSavePreset && (
        <div
          style={{
            padding: "0.5rem 1rem",
            background:
              ws.errorSeverity === "warning"
                ? "rgba(201, 162, 39, 0.22)"
                : "#fa807c16",
            color:
              ws.errorSeverity === "warning" ? "var(--text)" : "var(--error)",
            borderRadius: 8,
            borderBottom:
              ws.errorSeverity === "warning"
                ? "1px solid var(--warning)"
                : undefined,
          }}
          role="alert"
        >
          {ws.errorSeverity === "warning" && (
            <span style={{ fontWeight: 600, marginRight: "0.5rem" }}>
              Server busy:
            </span>
          )}
          {ws.error}
        </div>
      )}
      {mode !== "guided" && (
        <nav className="workspace-jumps" aria-label="Workspace sections">
          <button
            type="button"
            aria-label="Back to setup"
            onClick={() => jumpToSection("guided-scenario")}
          >
            <ChevronUp size={17} />
          </button>
          <button type="button" onClick={() => jumpToSection("crew-section")}>
            <Users size={16} />
            Crew
          </button>
          <button type="button" onClick={() => jumpToSection("strategy")}>
            <SlidersHorizontal size={16} />
            Strategy
          </button>
          <button
            type="button"
            onClick={() => jumpToSection("guided-results")}
            data-ready={Boolean(
              ws.loadingOptimize || ws.simResult || ws.recommendations.length,
            )}
          >
            <ChartNoAxesCombined size={16} />
            {ws.loadingOptimize ? "Progress" : "Results"}
          </button>
        </nav>
      )}
      <div
        className="workspace-body"
        data-strategy-collapsed={ws.rightPanelCollapsed}
        hidden={mode === "guided" && guidedStep !== 1 && guidedStep !== 3}
      >
        {(mode !== "guided" || guidedStep === 1) && (
          <section id="crew-section" tabIndex={-1} className="workspace-crew">
            <CrewBuilder
              guided={mode === "guided"}
              belowDecksSlots={belowDeckSlotCount(
                ws.shipLevel,
                ws.belowDeckUnlockLevels,
              )}
              crew={ws.crew}
              constraints={ws.optimizerSettings}
              onCrewChange={ws.setCrew}
              onConstraintsChange={ws.updateOptimizerSettings}
              officerOptions={officerOptions}
              enemyType={ws.enemyType}
              inferredEnemyType={ws.inferredEnemyType}
              waveDefense={ws.waveDefense}
              eligibility={ws.eligibility}
            />
          </section>
        )}
        {mode !== "guided" && (
          <OptimizePanel
            collapsed={ws.rightPanelCollapsed}
            onToggleCollapsed={() =>
              ws.setRightPanelCollapsed(!ws.rightPanelCollapsed)
            }
            officerOptions={officerOptions}
            settings={ws.optimizerSettings}
            onChange={ws.updateOptimizerSettings}
            availableSeeds={ws.availableSeeds}
            progress={{
              loadingOptimize: ws.loadingOptimize,
              optimizeCrewsDone: ws.optimizeCrewsDone,
              optimizeTotalCrews: ws.optimizeTotalCrews,
              optimizePhase: ws.optimizePhase,
              optimizeEtaSeconds: ws.optimizeEtaSeconds,
              optimizeThroughput: ws.optimizeThroughput,
              cachedWarmStartBadge: ws.cachedWarmStartBadge,
              staleCacheRefusedReason: ws.staleCacheRefusedReason,
            }}
          />
        )}
        {(mode !== "guided" || guidedStep === 3) && (
          <div id="guided-results" tabIndex={-1} className="workspace-results">
            <SimResults
              simResult={ws.simResult}
              simRequest={ws.simRequest}
              optimizeRequest={ws.optimizeRequest}
              resolvedContext={ws.resolvedContext}
              recommendations={ws.recommendations}
              warnings={ws.resultWarnings}
              unresolvedOfficers={ws.unresolvedOfficers}
              loadingSim={ws.loadingSim}
              loadingOptimize={ws.loadingOptimize}
              optimizeProgress={ws.optimizeProgress}
              optimizeSubmittedAt={ws.optimizeSubmittedAt}
              onCancelOptimize={
                mode === "guided" ? undefined : ws.handleCancelOptimize
              }
              optimizeCrewsDone={ws.optimizeCrewsDone}
              optimizeTotalCrews={ws.optimizeTotalCrews}
              optimizePhase={ws.optimizePhase}
              optimizeEtaSeconds={ws.optimizeEtaSeconds}
              optimizeThroughput={ws.optimizeThroughput}
              optimizePreview={ws.optimizePreview}
              optimizeObjective={ws.lastOptimizeObjective}
              optimizeEffectiveStrategy={ws.lastOptimizeEffectiveStrategy}
              compareWorkspace={compareWorkspace}
              onLoadCrew={handleLoadCrewFromResults}
            />
          </div>
        )}
      </div>
    </div>
  );
}
