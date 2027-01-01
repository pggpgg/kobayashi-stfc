import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider } from "../contexts/ProfileContext";
import { WorkspaceModeProvider } from "../contexts/WorkspaceModeContext";
import type { CrewState } from "../lib/types";
import WorkspaceHeader from "./WorkspaceHeader";

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return {
    ...actual,
    fetchShips: vi.fn(),
    fetchHostiles: vi.fn(),
    fetchProfiles: vi.fn(),
    getShipTiersLevels: vi.fn(),
    getShipComponentOverrides: vi.fn(),
  };
});

import * as api from "../lib/api";

const emptyCrew: CrewState = {
  captain: null,
  bridge: [null, null],
  belowDeck: [null, null, null],
};

describe("WorkspaceHeader", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    vi.mocked(api.fetchProfiles).mockResolvedValue({
      profiles: [{ id: "p1", name: "Test", sync_token: "t" }],
      default_id: "p1",
    });
    vi.mocked(api.fetchShips).mockResolvedValue([
      { id: "ship1", ship_name: "Enterprise", ship_class: "explorer" },
    ]);
    vi.mocked(api.fetchHostiles).mockResolvedValue([
      { id: "h1", hostile_name: "Borg", level: 30, ship_class: "interceptor" },
    ]);
    vi.mocked(api.getShipTiersLevels).mockResolvedValue({
      tiers: [1],
      levels: [1, 50],
      crew_slots: [],
    });
    vi.mocked(api.getShipComponentOverrides).mockResolvedValue({
      applied: false,
      deltas: null,
    });
  });

  function renderControls(review = false) {
    const changeSims = vi.fn();
    render(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <WorkspaceHeader
            review={review}
            shipId="ship1"
            scenarioId="h1"
            onShipIdChange={vi.fn()}
            onScenarioIdChange={vi.fn()}
            enemyType=""
            onEnemyTypeChange={vi.fn()}
            shipTier={1}
            onShipTierChange={vi.fn()}
            shipLevel={50}
            onShipLevelChange={vi.fn()}
            onBelowDeckUnlockLevelsChange={vi.fn()}
            crew={emptyCrew}
            simsPerCrew={1000}
            onSimsPerCrewChange={changeSims}
            estimate={null}
            lastOptimizeDurationMs={null}
            onRunSim={vi.fn()}
            onRunOptimize={vi.fn()}
            onCancelOptimize={vi.fn()}
            onSavePreset={vi.fn()}
            loadingSim={false}
            loadingOptimize={false}
            optimizeProgress={null}
            optimizeCrewsDone={null}
            optimizeTotalCrews={null}
            selectedSupportBuffs={[]}
            onSelectedSupportBuffsChange={vi.fn()}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );

    return changeSims;
  }

  it("lets you replace the count and restores it on blur if you leave it empty", () => {
    const changeSims = renderControls();
    const count = screen.getByRole("spinbutton", { name: "Fights per crew" });
    fireEvent.change(count, { target: { value: "" } });
    expect(changeSims).not.toHaveBeenCalled();
    expect(count).toHaveProperty("value", "");
    fireEvent.blur(count);
    expect(count).toHaveProperty("value", "1000");
    fireEvent.change(count, { target: { value: "102001" } });
    expect(changeSims).toHaveBeenLastCalledWith(100000);
    fireEvent.click(
      screen.getByRole("button", { name: /set fight iterations to 5,?000/i }),
    );
    expect(changeSims).toHaveBeenLastCalledWith(5000);
  });

  it("shows the selected matchup without editable fields in the review", async () => {
    renderControls(true);
    expect(await screen.findByText("Enterprise")).toBeTruthy();
    expect(await screen.findByText(/Lvl 30.*Borg/)).toBeTruthy();
    expect(screen.queryByRole("combobox")).toBeNull();
  });

  it("retries a failed target catalog without changing ships", async () => {
    vi.mocked(api.fetchHostiles).mockRejectedValueOnce(
      new Error("Targets unavailable"),
    );
    renderControls();
    expect((await screen.findByRole("alert")).textContent).toContain(
      "Targets unavailable",
    );
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Scenario" })).toHaveProperty(
        "value",
        "Lvl 30 · Borg",
      ),
    );
    expect(screen.getByRole("combobox", { name: "Ship" })).toHaveProperty(
      "value",
      "ship1",
    );
    expect(api.fetchHostiles).toHaveBeenCalledTimes(2);
  });

  it("renders fight controls after ships load", async () => {
    renderControls();
    await waitFor(() => expect(api.fetchShips).toHaveBeenCalled());
    expect(screen.getByText(/Fights per crew/i)).toBeTruthy();
  });

  it("shows only scenario controls in guided mode", async () => {
    localStorage.setItem("kobayashi_workspace_mode", "guided");
    render(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <WorkspaceHeader
            shipId="ship1"
            scenarioId="h1"
            onShipIdChange={vi.fn()}
            onScenarioIdChange={vi.fn()}
            enemyType=""
            onEnemyTypeChange={vi.fn()}
            shipTier={1}
            onShipTierChange={vi.fn()}
            shipLevel={50}
            onShipLevelChange={vi.fn()}
            onBelowDeckUnlockLevelsChange={vi.fn()}
            crew={emptyCrew}
            simsPerCrew={1000}
            onSimsPerCrewChange={vi.fn()}
            estimate={null}
            lastOptimizeDurationMs={null}
            onRunSim={vi.fn()}
            onRunOptimize={vi.fn()}
            onCancelOptimize={vi.fn()}
            onSavePreset={vi.fn()}
            loadingSim={false}
            loadingOptimize={false}
            optimizeProgress={null}
            optimizeCrewsDone={null}
            optimizeTotalCrews={null}
            selectedSupportBuffs={[]}
            onSelectedSupportBuffsChange={vi.fn()}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );

    await waitFor(() => expect(api.fetchShips).toHaveBeenCalled());
    expect(screen.getByRole("combobox", { name: "Ship" })).toBeTruthy();
    expect(screen.queryByRole("spinbutton")).toBeNull();
    expect(screen.queryByRole("button", { name: "Run simulation" })).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Run optimization" }),
    ).toBeNull();
  });

  it("shows the component-upgrade chip in roster mode when components beat the hull tier", async () => {
    localStorage.setItem("kobayashi_workspace_mode", "roster");
    vi.mocked(api.getShipComponentOverrides).mockResolvedValue({
      applied: true,
      deltas: {
        armor_piercing: 0,
        shield_piercing: 0,
        accuracy: 0,
        armor: 0,
        shield_deflection: 0,
        dodge: 0,
        attack: 60,
        crit_chance: 0,
        crit_damage: 0,
        hull_health: 50,
        shield_health: 0,
      },
    });
    render(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <WorkspaceHeader
            shipId="ship1"
            scenarioId="h1"
            onShipIdChange={vi.fn()}
            onScenarioIdChange={vi.fn()}
            enemyType=""
            onEnemyTypeChange={vi.fn()}
            shipTier={1}
            onShipTierChange={vi.fn()}
            shipLevel={50}
            onShipLevelChange={vi.fn()}
            onBelowDeckUnlockLevelsChange={vi.fn()}
            crew={emptyCrew}
            simsPerCrew={1000}
            onSimsPerCrewChange={vi.fn()}
            estimate={null}
            lastOptimizeDurationMs={null}
            onRunSim={vi.fn()}
            onRunOptimize={vi.fn()}
            onCancelOptimize={vi.fn()}
            onSavePreset={vi.fn()}
            loadingSim={false}
            loadingOptimize={false}
            optimizeProgress={null}
            optimizeCrewsDone={null}
            optimizeTotalCrews={null}
            selectedSupportBuffs={[]}
            onSelectedSupportBuffsChange={vi.fn()}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );
    await waitFor(() =>
      expect(api.getShipComponentOverrides).toHaveBeenCalled(),
    );
    const chip = await screen.findByTitle(
      /Synced component upgrades above hull tier/,
    );
    expect(chip.textContent).toContain("atk +60");
    expect(chip.textContent).toContain("hull +50");
  });

  describe("cost estimate qualifiers", () => {
    function renderWithEstimate(estimate: api.OptimizeEstimate) {
      return render(
        <ProfileProvider>
          <WorkspaceModeProvider>
            <WorkspaceHeader
              shipId="ship1"
              scenarioId="h1"
              onShipIdChange={vi.fn()}
              onScenarioIdChange={vi.fn()}
              enemyType=""
              onEnemyTypeChange={vi.fn()}
              shipTier={1}
              onShipTierChange={vi.fn()}
              shipLevel={50}
              onShipLevelChange={vi.fn()}
              onBelowDeckUnlockLevelsChange={vi.fn()}
              crew={emptyCrew}
              simsPerCrew={1000}
              onSimsPerCrewChange={vi.fn()}
              estimate={estimate}
              lastOptimizeDurationMs={null}
              onRunSim={vi.fn()}
              onRunOptimize={vi.fn()}
              onCancelOptimize={vi.fn()}
              onSavePreset={vi.fn()}
              loadingSim={false}
              loadingOptimize={false}
              optimizeProgress={null}
              optimizeCrewsDone={null}
              optimizeTotalCrews={null}
              selectedSupportBuffs={[]}
              onSelectedSupportBuffsChange={vi.fn()}
            />
          </WorkspaceModeProvider>
        </ProfileProvider>,
      );
    }

    it("reports the chain multiplier that drove the estimate", async () => {
      renderWithEstimate({
        estimated_candidates: 1240,
        sims_per_crew: 1000,
        estimated_seconds: 14.8,
        chain_kills_target: 3,
        chain_fights_per_trial_upper_bound: 3,
      });
      const label = await screen.findByText(/Est\. ~14\.8 s/);
      expect(label.textContent).toContain("1,240 crews");
      expect(label.textContent).toContain("×3 chain");
      // The scaling is an upper bound, and the UI has to say so.
      expect(label.getAttribute("title")).toMatch(/Worst case/);
    });

    it("still reports the chain multiplier when the crew count is unavailable", async () => {
      // A chain multiplier explains the *time*, so a 0 candidate count must not hide it.
      renderWithEstimate({
        estimated_candidates: 0,
        sims_per_crew: 1000,
        estimated_seconds: 0.1,
        chain_kills_target: 5,
        chain_fights_per_trial_upper_bound: 5,
      });
      const label = await screen.findByText(/Est\. ~/);
      expect(label.textContent).toContain("×5 chain");
      expect(label.textContent).not.toContain("crews");
    });

    it("adds no qualifiers for a single-fight run with no crew count", async () => {
      renderWithEstimate({
        estimated_candidates: 0,
        sims_per_crew: 1000,
        estimated_seconds: 0.1,
      });
      const label = await screen.findByText(/Est\. ~/);
      expect(label.textContent).not.toContain("(");
      expect(label.getAttribute("title")).toBeNull();
    });
  });

  describe("auto-inferred target context badges and Wave Defense toggle", () => {
    it("displays inferred mode, hull class, faction, traits, and additive Wave Defense toggle", async () => {
      vi.mocked(api.fetchHostiles).mockResolvedValue([
        {
          id: "1081891879",
          hostile_name: "Jem'Hadar Flagship",
          display_name: "Jem'Hadar Flagship",
          level: 53,
          ship_class: "survey",
          inferred_enemy_type: "solo_armadas",
          faction_tag: "dominion",
          hostile_tags: [],
        },
      ]);
      const onWaveChange = vi.fn();
      const onInferredChange = vi.fn();
      render(
        <ProfileProvider>
          <WorkspaceModeProvider>
            <WorkspaceHeader
              shipId="ship1"
              scenarioId="1081891879"
              onShipIdChange={vi.fn()}
              onScenarioIdChange={vi.fn()}
              enemyType=""
              onEnemyTypeChange={vi.fn()}
              waveDefense={true}
              onWaveDefenseChange={onWaveChange}
              onInferredEnemyTypeChange={onInferredChange}
              shipTier={1}
              onShipTierChange={vi.fn()}
              shipLevel={50}
              onShipLevelChange={vi.fn()}
              onBelowDeckUnlockLevelsChange={vi.fn()}
              crew={emptyCrew}
              simsPerCrew={1000}
              onSimsPerCrewChange={vi.fn()}
              estimate={null}
              lastOptimizeDurationMs={null}
              onRunSim={vi.fn()}
              onRunOptimize={vi.fn()}
              onCancelOptimize={vi.fn()}
              onSavePreset={vi.fn()}
              loadingSim={false}
              loadingOptimize={false}
              optimizeProgress={null}
              optimizeCrewsDone={null}
              optimizeTotalCrews={null}
              selectedSupportBuffs={[]}
              onSelectedSupportBuffsChange={vi.fn()}
            />
          </WorkspaceModeProvider>
        </ProfileProvider>,
      );

      const badges = await screen.findByTestId("target-context-badges");
      expect(badges.textContent).toContain("Solo Armadas");
      expect(badges.textContent).toContain("Waves");
      expect(badges.textContent).toContain("Armada");
      expect(badges.textContent).toContain("Dominion");
      expect(onInferredChange).toHaveBeenCalledWith("solo_armadas");

      const waveBtn = screen.getByRole("button", { name: "Wave Defense mode" });
      expect(waveBtn.getAttribute("aria-pressed")).toBe("true");
      waveBtn.click();
      expect(onWaveChange).toHaveBeenCalledWith(false);
    });

    it("shows a wave-only hostile as moving space plus Waves with the switch locked on", async () => {
      vi.mocked(api.fetchHostiles).mockResolvedValue([
        {
          id: "287240",
          hostile_name: "Romulan Intruder",
          level: 38,
          ship_class: "battleship",
          inferred_enemy_type: "waves",
        },
      ]);
      render(
        <ProfileProvider>
          <WorkspaceModeProvider>
            <WorkspaceHeader
              shipId="ship1"
              scenarioId="287240"
              onShipIdChange={vi.fn()}
              onScenarioIdChange={vi.fn()}
              enemyType=""
              onEnemyTypeChange={vi.fn()}
              waveDefense={false}
              onWaveDefenseChange={vi.fn()}
              shipTier={1}
              onShipTierChange={vi.fn()}
              shipLevel={50}
              onShipLevelChange={vi.fn()}
              onBelowDeckUnlockLevelsChange={vi.fn()}
              crew={emptyCrew}
              simsPerCrew={1000}
              onSimsPerCrewChange={vi.fn()}
              estimate={null}
              lastOptimizeDurationMs={null}
              onRunSim={vi.fn()}
              onRunOptimize={vi.fn()}
              onCancelOptimize={vi.fn()}
              onSavePreset={vi.fn()}
              loadingSim={false}
              loadingOptimize={false}
              optimizeProgress={null}
              optimizeCrewsDone={null}
              optimizeTotalCrews={null}
              selectedSupportBuffs={[]}
              onSelectedSupportBuffsChange={vi.fn()}
            />
          </WorkspaceModeProvider>
        </ProfileProvider>,
      );

      const badges = await screen.findByTestId("target-context-badges");
      expect(badges.textContent).toContain("+ Waves");
      const waveBtn = screen.getByRole("button", { name: "Wave Defense mode" });
      expect(waveBtn.getAttribute("aria-pressed")).toBe("true");
      expect((waveBtn as HTMLButtonElement).disabled).toBe(true);
    });
  });
});
