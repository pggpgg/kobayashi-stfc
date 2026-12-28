import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { MemoryRouter } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider, useProfile } from "../contexts/ProfileContext";
import { WorkspaceModeProvider } from "../contexts/WorkspaceModeContext";
import type { Preset } from "./api";
import { getLoopBestRecord, savePendingLoopRun } from "./loopsWorkspaceStorage";
import { persistOptimizeJob } from "./optimizeJobStorage";
import { useWorkspace } from "./useWorkspace";

const { apiMocks, doneOptimizeStatus } = vi.hoisted(() => {
  const doneOptimizeStatus = {
    status: "done" as const,
    result: {
      status: "ok",
      scenario: {
        ship: "saladin",
        hostile: "2918121098",
        sims: 5000,
        seed: 1,
        below_decks_slots: 3,
      },
      recommendations: [] as unknown[],
      duration_ms: 0,
      warnings: [] as string[],
    },
  };
  const apiMocks = {
    mockSimulate: vi.fn().mockResolvedValue({
      stats: {
        win_rate: 0.5,
        stall_rate: 0.1,
        loss_rate: 0.4,
        avg_hull_remaining: 0.3,
        avg_defender_hull_remaining: 0.15,
        n: 100,
      },
      seed: 42,
    }),
    mockSavePreset: vi.fn().mockResolvedValue(undefined),
    mockGetEstimate: vi.fn().mockResolvedValue({
      estimated_candidates: 10,
      sims_per_crew: 5000,
      estimated_seconds: 2,
    }),
    mockFetchHeuristics: vi.fn().mockResolvedValue([]),
    mockFetchOfficers: vi.fn().mockResolvedValue([
      { id: "officer-1", name: "Officer 1", slot: "captain" },
      { id: "bridge-1", name: "Bridge 1", slot: "bridge" },
      { id: "below-1", name: "Below 1", slot: "below_decks" },
      { id: "cerritos_support", name: "Dummy", slot: "bridge" },
    ]),
    mockFetchEligibility: vi
      .fn()
      .mockResolvedValue({ scenarios: [], matrix: {}, officer_abilities: {} }),
    mockOptimizeStart: vi
      .fn()
      .mockRejectedValue(new Error("skip optimize in test")),
    mockGetOptimizeStatus: vi.fn().mockResolvedValue(doneOptimizeStatus),
    mockCancelOptimizeJob: vi.fn().mockResolvedValue(undefined),
  };
  return { apiMocks, doneOptimizeStatus };
});

vi.mock("./api", () => ({
  fetchProfiles: vi.fn().mockResolvedValue({
    profiles: [{ id: "p1", name: "Main", sync_token: "tok" }],
    default_id: "p1",
  }),
  formatApiError: vi.fn((e: unknown) =>
    e instanceof Error ? e.message : String(e),
  ),
  API_ERROR_CPU_BUSY: "cpu_busy",
  ApiError: class extends Error {},
  simulate: apiMocks.mockSimulate,
  savePreset: apiMocks.mockSavePreset,
  getOptimizeEstimate: apiMocks.mockGetEstimate,
  fetchHeuristics: apiMocks.mockFetchHeuristics,
  fetchOfficers: apiMocks.mockFetchOfficers,
  fetchOfficerEligibility: apiMocks.mockFetchEligibility,
  optimizeStart: apiMocks.mockOptimizeStart,
  getOptimizeStatus: apiMocks.mockGetOptimizeStatus,
  getOptimizeStreamUrl: vi.fn(() => "http://test/stream"),
  cancelOptimizeJob: apiMocks.mockCancelOptimizeJob,
}));

function wrapper({ children }: { children: ReactNode }) {
  return (
    <MemoryRouter>
      <ProfileProvider>
        <WorkspaceModeProvider>{children}</WorkspaceModeProvider>
      </ProfileProvider>
    </MemoryRouter>
  );
}

describe("useWorkspace", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    sessionStorage.clear();
    apiMocks.mockGetOptimizeStatus.mockResolvedValue(doneOptimizeStatus);
  });

  it("cancels a job accepted after the pending start was cancelled", async () => {
    let resolveStart!: (value: { job_id: string }) => void;
    apiMocks.mockOptimizeStart.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveStart = resolve;
      }),
    );
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    let pending!: Promise<void>;
    act(() => {
      pending = result.current.handleRunOptimize();
    });
    expect(apiMocks.mockOptimizeStart).toHaveBeenCalled();
    act(() => result.current.handleCancelOptimize());
    await act(async () => {
      resolveStart({ job_id: "late-job" });
      await pending;
    });
    expect(apiMocks.mockCancelOptimizeJob).toHaveBeenCalledWith("late-job");
    expect(result.current.loadingOptimize).toBe(false);
    expect(
      sessionStorage.getItem("kobayashi_active_optimize_job_v1"),
    ).toBeNull();
  });

  it("ignores a delayed status response after cancellation", async () => {
    let resolveStatus!: (value: typeof doneOptimizeStatus) => void;
    apiMocks.mockOptimizeStart.mockResolvedValueOnce({ job_id: "old-job" });
    apiMocks.mockGetOptimizeStatus.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveStatus = resolve;
      }),
    );
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    await act(async () => {
      await result.current.handleRunOptimize();
    });
    await waitFor(() =>
      expect(apiMocks.mockGetOptimizeStatus).toHaveBeenCalledWith("old-job"),
    );
    act(() => result.current.handleCancelOptimize());
    await act(async () => {
      resolveStatus({
        ...doneOptimizeStatus,
        result: { ...doneOptimizeStatus.result, warnings: ["old result"] },
      });
    });
    expect(result.current.recommendations).toEqual([]);
    expect(result.current.resultWarnings).toEqual([]);
    expect(result.current.loadingOptimize).toBe(false);
    expect(apiMocks.mockCancelOptimizeJob).toHaveBeenCalledWith("old-job");
  });

  it("cancels the old profile's active job when the profile changes", async () => {
    apiMocks.mockOptimizeStart.mockResolvedValueOnce({ job_id: "profile-job" });
    apiMocks.mockGetOptimizeStatus.mockReturnValueOnce(new Promise(() => {}));
    const { result } = renderHook(
      () => ({ workspace: useWorkspace(), profile: useProfile() }),
      { wrapper },
    );
    await waitFor(() =>
      expect(result.current.workspace.activeProfileId).toBe("p1"),
    );
    await act(async () => {
      await result.current.workspace.handleRunOptimize();
    });
    act(() => result.current.profile.setActiveProfileId("p2"));
    expect(apiMocks.mockCancelOptimizeJob).toHaveBeenCalledWith("profile-job");
    expect(result.current.workspace.loadingOptimize).toBe(false);
  });

  it("cancels an active job when the scenario changes and ignores its response", async () => {
    let resolveStatus!: (value: typeof doneOptimizeStatus) => void;
    apiMocks.mockOptimizeStart.mockResolvedValueOnce({
      job_id: "scenario-job",
    });
    apiMocks.mockGetOptimizeStatus.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveStatus = resolve;
      }),
    );
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    await act(async () => {
      await result.current.handleRunOptimize();
    });
    await waitFor(() =>
      expect(apiMocks.mockGetOptimizeStatus).toHaveBeenCalledWith(
        "scenario-job",
      ),
    );
    act(() => result.current.setScenarioId("new-scenario"));
    await act(async () => {
      resolveStatus({
        ...doneOptimizeStatus,
        result: { ...doneOptimizeStatus.result, warnings: ["old result"] },
      });
    });
    expect(apiMocks.mockCancelOptimizeJob).toHaveBeenCalledWith("scenario-job");
    expect(result.current.resultWarnings).toEqual([]);
    expect(result.current.loadingOptimize).toBe(false);
  });

  it("sets error and does not call simulate when captain is missing", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await act(async () => {
      await result.current.handleRunSim();
    });

    expect(result.current.error).toBe("Select a captain first");
    expect(result.current.errorSeverity).toBe("error");
    expect(apiMocks.mockSimulate).not.toHaveBeenCalled();
  });

  it("calls simulate when captain is set", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.setCrew({
        captain: "officer-1",
        bridge: ["bridge-1", null],
        belowDeck: [null, null, null],
      });
    });

    await act(async () => {
      await result.current.handleRunSim();
    });

    expect(apiMocks.mockSimulate).toHaveBeenCalled();
    expect(result.current.error).toBeNull();
    expect(result.current.errorSeverity).toBeNull();
    expect(result.current.simResult).not.toBeNull();
    expect(result.current.simResult?.n).toBe(100);
    expect(result.current.simRequest).toEqual({
      ...apiMocks.mockSimulate.mock.calls[0][0],
      seed: 42,
    });
    act(() => result.current.setShipLevel(2));
    expect(result.current.simRequest).toBeNull();
    expect(result.current.simResult).toBeNull();
  });

  it("preserves simulation warnings and unresolved officers", async () => {
    apiMocks.mockSimulate.mockResolvedValueOnce({
      stats: {
        win_rate: 0.5,
        stall_rate: 0.1,
        loss_rate: 0.4,
        avg_hull_remaining: 0.3,
        avg_defender_hull_remaining: 0.15,
        n: 100,
      },
      seed: 42,
      warnings: ["Placeholder combatants were used."],
      unresolved_officers: ["mystery-officer"],
    });
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });
    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.setCrew({
        captain: "officer-1",
        bridge: ["bridge-1", null],
        belowDeck: [null, null, null],
      });
    });

    await act(async () => {
      await result.current.handleRunSim();
    });

    const request = result.current.simRequest;
    expect(request).not.toBeNull();
    act(() => {
      result.current.updateOptimizerSettings({
        optimizeCaptainMust: "Officer 1",
      });
    });
    expect(result.current.simRequest).toEqual(request);
    expect(result.current.resultWarnings).toEqual([
      "Placeholder combatants were used.",
    ]);
    expect(result.current.unresolvedOfficers).toEqual(["mystery-officer"]);
    act(() => result.current.setShipLevel(2));
    expect(result.current.resultWarnings).toEqual([]);
    expect(result.current.unresolvedOfficers).toEqual([]);
  });

  it("rejects roster-illegal seat assignments before simulate", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.setCrew({
        captain: "below-1",
        bridge: [null, null],
        belowDeck: [null, null, null],
      });
    });

    await act(async () => {
      await result.current.handleRunSim();
    });

    expect(result.current.error).toMatch(/not legal for that seat/i);
    expect(apiMocks.mockSimulate).not.toHaveBeenCalled();
  });

  it("validates support buff selections before storing workspace state", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setSelectedSupportBuffs([
        "titan_a_fortification",
        "titan_a_max_fortification",
        "unknown_buff",
        "titan_a_max_fortification",
      ]);
    });

    expect(result.current.selectedSupportBuffs).toEqual([
      "titan_a_max_fortification",
    ]);
  });

  it("passes selected support buffs through simulate requests", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.setSelectedSupportBuffs(["cerritos_support"]);
      result.current.setCrew({
        captain: "officer-1",
        bridge: ["bridge-1", null],
        belowDeck: [null, null, null],
      });
    });

    await act(async () => {
      await result.current.handleRunSim();
    });

    expect(apiMocks.mockSimulate).toHaveBeenCalledWith(
      expect.objectContaining({
        support_buffs: ["cerritos_support"],
      }),
      "p1",
    );
  });

  it("sends explicit below-decks slot count on optimize/start", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.setShipLevel(30);
      result.current.setBelowDeckUnlockLevels([5, 10, 20, 30, 40, 45]);
    });

    await act(async () => {
      await result.current.handleRunOptimize();
    });

    expect(apiMocks.mockOptimizeStart).toHaveBeenCalled();
    const firstArg = apiMocks.mockOptimizeStart.mock.calls[0]?.[0] as {
      below_decks_slots?: number;
    };
    expect(firstArg.below_decks_slots).toBe(4);
  });

  it("never saves a fallback ship or target during catalog loading", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    act(() => {
      result.current.setShipId("enterprise");
      result.current.setScenarioId("");
    });
    await act(async () => result.current.handleSavePreset());
    expect(apiMocks.mockSavePreset).not.toHaveBeenCalled();
    expect(result.current.error).toMatch(/choose a ship and a target/i);
  });

  it("calls savePreset when saving a preset", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.activeProfileId).toBe("p1");
    });

    act(() => {
      result.current.setShipId("enterprise");
      result.current.setScenarioId("hostile-x");
      result.current.setSavePresetName("My crew");
      result.current.setCrew({
        captain: "c1",
        bridge: ["b1", null],
        belowDeck: [null, null, null],
      });
    });

    await act(async () => {
      await result.current.handleSavePreset();
    });

    expect(apiMocks.mockSavePreset).toHaveBeenCalledWith(
      expect.objectContaining({
        name: "My crew",
        ship: "enterprise",
        scenario: "hostile-x",
        crew: expect.objectContaining({ captain: "c1" }),
      }),
      "p1",
    );
    expect(result.current.error).toBeNull();
  });

  it("hydrates ship, scenario, and crew from location state preset", async () => {
    const preset: Preset = {
      id: "preset-1",
      name: "Saved",
      ship: "mayflower",
      scenario: "999",
      crew: {
        captain: "cap-99",
        bridge: ["br1", "br2"],
        below_deck: [null, null, null, null],
      },
      schema_version: 2,
      provenance: {
        saved_at: "2026-01-01T00:00:00Z",
        kobayashi_version: "test",
      },
    };

    const { result } = renderHook(() => useWorkspace(), {
      wrapper: ({ children }) => (
        <MemoryRouter initialEntries={[{ pathname: "/", state: { preset } }]}>
          <ProfileProvider>
            <WorkspaceModeProvider>{children}</WorkspaceModeProvider>
          </ProfileProvider>
        </MemoryRouter>
      ),
    });

    await waitFor(() => {
      expect(result.current.shipId).toBe("mayflower");
      expect(result.current.scenarioId).toBe("999");
      expect(result.current.crew.captain).toBe("cap-99");
      expect(result.current.crew.bridge).toEqual(["br1", "br2"]);
    });
  });

  it("normalizes officer display names from Loops Re-optimize preset into canonical IDs so Run Optimize and Simulate succeed", async () => {
    const preset: Preset = {
      id: "loop-mu-rep-grind-1883361634",
      name: "MU Rep Grind L65",
      ship: "uss_dauntless",
      scenario: "1883361634",
      crew: {
        captain: "Officer 1",
        bridge: ["Bridge 1"],
        below_deck: ["Below 1"],
      },
      schema_version: 2,
      provenance: {
        saved_at: "2026-11-27T00:00:00Z",
        kobayashi_version: "loops-workspace",
      },
    };
    const loopRun = {
      loopId: "mu-rep-grind",
      loopName: "MU Rep Grind",
      targetId: "1883361634",
      targetName: "Imperial Starfleet Planet Harvester",
      targetLevel: 65,
      goalId: "kills_per_hull" as const,
      shipId: "uss_dauntless",
      shipTier: 6,
      shipLevel: 30,
      shipPolicy: "required" as const,
      specialtyShipIds: ["uss_dauntless"],
    };

    const { result } = renderHook(() => useWorkspace(), {
      wrapper: ({ children }) => (
        <MemoryRouter
          initialEntries={[{ pathname: "/", state: { preset, loopRun } }]}
        >
          <ProfileProvider>
            <WorkspaceModeProvider>{children}</WorkspaceModeProvider>
          </ProfileProvider>
        </MemoryRouter>
      ),
    });

    await waitFor(() => {
      expect(result.current.shipTier).toBe(6);
      expect(result.current.shipLevel).toBe(30);
      expect(result.current.crew.captain).toBe("officer-1");
      expect(result.current.crew.bridge).toEqual(["bridge-1", null]);
      expect(result.current.crew.belowDeck[0]).toBe("below-1");
    });

    await act(async () => {
      await result.current.handleRunOptimize();
    });
    expect(apiMocks.mockOptimizeStart).toHaveBeenCalled();

    await act(async () => {
      await result.current.handleRunSim();
    });
    expect(apiMocks.mockSimulate).toHaveBeenCalled();
    expect(result.current.error).toBeNull();
  });

  it("resumes persisted job: fetches status and clears storage when job is already done", async () => {
    sessionStorage.setItem(
      "kobayashi_active_optimize_job_v1",
      JSON.stringify({ jobId: "job-resume-1", profileId: "p1" }),
    );

    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(apiMocks.mockGetOptimizeStatus).toHaveBeenCalledWith(
        "job-resume-1",
      );
    });
    expect(
      sessionStorage.getItem("kobayashi_active_optimize_job_v1"),
    ).toBeNull();
    expect(result.current.loadingOptimize).toBe(false);
  });

  it("keeps the original submission time across a refresh", async () => {
    const submittedAt = Date.now() - 302000;
    persistOptimizeJob("running-job", "p1", 8192, submittedAt);
    apiMocks.mockGetOptimizeStatus.mockResolvedValue({
      status: "running",
      progress: 22,
      crews_done: 220,
      total_crews: 1000,
    });
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() =>
      expect(result.current.optimizeSubmittedAt).toBe(submittedAt),
    );
    expect(
      JSON.parse(
        sessionStorage.getItem("kobayashi_active_optimize_job_v1") ?? "{}",
      ).submittedAt,
    ).toBe(submittedAt);
    act(() => result.current.handleCancelOptimize());
    expect(result.current.optimizeSubmittedAt).toBeNull();
  });

  it("keeps the submitted search with the returned seed until the results are cleared", async () => {
    apiMocks.mockOptimizeStart.mockResolvedValueOnce({
      job_id: "request-download",
    });
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.updateOptimizerSettings({
        maxCandidates: 12,
        optimizeCaptainMust: "Annorax",
      });
    });
    await act(async () => result.current.handleRunOptimize());
    await waitFor(() => expect(result.current.optimizeRequest).toBeDefined());
    const submitted = apiMocks.mockOptimizeStart.mock.lastCall?.[0];
    expect(result.current.optimizeRequest).toEqual({
      ...submitted,
      seed: doneOptimizeStatus.result.scenario.seed,
    });
    expect(result.current.optimizeRequest?.max_candidates).toBe(12);
    act(() => result.current.setShipLevel(2));
    expect(result.current.optimizeRequest).toBeUndefined();
  });

  it("preserves warnings from a completed optimize job", async () => {
    sessionStorage.setItem(
      "kobayashi_active_optimize_job_v1",
      JSON.stringify({ jobId: "job-warning-1", profileId: "p1" }),
    );
    apiMocks.mockGetOptimizeStatus.mockResolvedValueOnce({
      ...doneOptimizeStatus,
      result: {
        ...doneOptimizeStatus.result,
        warnings: ["Roster fallback was used."],
      },
    });

    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(result.current.resultWarnings).toEqual([
        "Roster fallback was used.",
      ]);
    });
    expect(result.current.optimizeRequest).toBeUndefined();
  });

  it("restores a pending loop run and saves its completed optimizer best", async () => {
    persistOptimizeJob("job-loop-1", "p1", 8192);
    savePendingLoopRun("p1", {
      loopId: "actian",
      loopName: "Actian",
      targetId: "2918121098",
      targetName: "Actian Apex",
      targetLevel: 49,
      goalId: "one_round",
      shipId: "mantis",
      shipPolicy: "recommended",
      specialtyShipIds: ["mantis"],
    });
    apiMocks.mockGetOptimizeStatus.mockResolvedValueOnce({
      ...doneOptimizeStatus,
      result: {
        ...doneOptimizeStatus.result,
        scenario: {
          ...doneOptimizeStatus.result.scenario,
          ship: "mantis",
          hostile: "2918121098",
          effective_strategy: "exhaustive",
          optimize_reuse_fingerprint:
            "1:1111111111111111:2222222222222222:3333333333333333:4444444444444444",
          objective: "round_one",
          sims: 10_000,
        },
        recommendations: [
          {
            captain: "Five of Eleven",
            bridge: ["Khan", "Georgiou"],
            below_decks: ["The Doctor"],
            trials_run: 750,
            win_rate: 0.96,
            r1_kill_rate: 0.72,
            avg_hull_remaining: 0.81,
            avg_defender_hull_remaining: 0,
          },
        ],
      },
    });

    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      expect(
        getLoopBestRecord("p1", "actian", "2918121098", "one_round"),
      ).toMatchObject({
        roundOneKillRate: 0.72,
        inputFingerprint:
          "1:1111111111111111:2222222222222222:3333333333333333",
        trialsRun: 750,
        simsPerCrew: 10_000,
        strategy: "exhaustive",
        maxCandidates: 8192,
      });
    });
    expect(result.current.workspaceInfo).toMatch(/New Actian best saved/);
    expect(result.current.lastOptimizeObjective).toBe("round_one");
    expect(result.current.optimizerSettings.objective).toBe("round_one");
    await act(async () => {
      await result.current.handleRunOptimize();
    });
    expect(apiMocks.mockOptimizeStart.mock.calls[0][0]).toMatchObject({
      objective: "round_one",
      strategy: "portfolio",
    });
  });

  it("#301 forwards grouped settings without resetting refinement, history or group constraints", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    act(() => {
      result.current.setShipId("saladin");
      result.current.setScenarioId("2918121098");
      result.current.updateOptimizerSettings({
        maxCandidates: 250,
        localRefinement: true,
        tieredScoutSims: 50,
      });
      result.current.updateOptimizerSettings({
        noveltyLambdaText: "0.6",
        noveltyHistoryAnchors: true,
      });
      result.current.updateOptimizerSettings({
        optimizeGroupsJson:
          '[{"officers":["Officer 1","Bridge 1"],"min_count":2}]',
      });
    });
    await act(async () => {
      await result.current.handleRunOptimize();
    });
    expect(apiMocks.mockOptimizeStart).toHaveBeenCalledWith(
      expect.objectContaining({
        max_candidates: 250,
        local_refinement: true,
        tiered_scout_sims: 50,
        novelty_lambda: 0.6,
        novelty_history_anchors: true,
        optimize_cache_key: expect.any(String),
        constraints: {
          groups: [{ officers: ["Officer 1", "Bridge 1"], min_count: 2 }],
        },
      }),
      "p1",
      expect.any(Object),
    );
  });

  it("#302 blocks invalid group settings before starting an optimizer job", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });
    await waitFor(() => expect(result.current.activeProfileId).toBe("p1"));
    act(() => {
      result.current.updateOptimizerSettings({
        optimizeGroupsJson: '[{"officers":[],"min_count":1}]',
      });
    });
    await act(async () => {
      await result.current.handleRunOptimize();
    });
    expect(apiMocks.mockOptimizeStart).not.toHaveBeenCalled();
    expect(result.current.error).toMatch(/choose at least one officer/i);
    expect(result.current.loadingOptimize).toBe(false);
  });

  it("trims below-deck slots when ship level decreases", async () => {
    const { result } = renderHook(() => useWorkspace(), { wrapper });

    await waitFor(() => {
      // Level 50: unlocks at 5,10,20,30,40,45 → 6 BD slots (default STFC schedule).
      expect(result.current.crew.belowDeck.length).toBe(6);
    });

    await act(async () => {
      result.current.setShipLevel(34);
    });

    await waitFor(() => {
      // Level 34: first four unlocks only → 4 slots.
      expect(result.current.crew.belowDeck.length).toBe(4);
    });
  });
});
