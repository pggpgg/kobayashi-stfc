import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider } from "../contexts/ProfileContext";
import {
  compareHeadroom,
  fetchDataVersion,
  fetchProfiles,
  getOptimizeStatus,
  type OptimizeStatusResponse,
  optimizeStart,
} from "../lib/api";
import { loopWorkspaceStorageKey } from "../lib/loopsWorkspaceStorage";
import LoopsWorkspace from "./LoopsWorkspace";

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return {
    ...actual,
    fetchDataVersion: vi.fn(),
    fetchProfiles: vi.fn().mockResolvedValue({
      profiles: [{ id: "p1", name: "Main", sync_token: "token" }],
      default_id: "p1",
    }),
    fetchHostiles: vi.fn().mockResolvedValue([
      {
        id: "52312852",
        hostile_name: "Suliban Stealth Cruiser",
        level: 32,
        ship_class: "battleship",
        hostile_tags: ["transogen_chaser"],
        system_names: ["Epic node"],
        has_loot: true,
        primary_resource_name: "Transogen Manipulator",
      },
      {
        id: "2147122864",
        hostile_name: "Acrocanth",
        level: 40,
        ship_class: "battleship",
        hostile_tags: ["gorn_hunter"],
        system_names: ["Pentasto"],
        warp: 70,
        has_loot: true,
        primary_resource_name: "Volatile Isomatter",
      },
      {
        id: "4135534512",
        hostile_name: "Macronyx",
        level: 70,
        ship_class: "interceptor",
        hostile_tags: ["gorn_hunter"],
        system_names: ["Rioha"],
        warp: 1495,
        has_loot: true,
      },
      {
        id: "3292059899",
        hostile_name: "Pteran",
        level: 48,
        ship_class: "explorer",
        hostile_tags: ["gorn_hunter"],
        has_loot: false,
      },
      {
        id: "367296919",
        hostile_name: "Gorn Hunter",
        level: 71,
        ship_class: "battleship",
      },
      {
        id: "actian-40",
        hostile_name: "Actian Instigator",
        level: 40,
        ship_class: "explorer",
      },
      {
        id: "actian-49",
        hostile_name: "Actian Apex",
        level: 49,
        ship_class: "interceptor",
      },
      {
        id: "607623533",
        hostile_name: "Imperial Starfleet Planet Harvester",
        level: 51,
        ship_class: "survey",
      },
      {
        id: "3294438884",
        hostile_name: "Xindi-Aquatic Cruiser",
        level: 62,
        ship_class: "interceptor",
        system_names: [],
        warp: 0,
        has_loot: false,
        primary_resource_name: null,
      },
      {
        id: "3919830203",
        hostile_name: "Xindi-Aquatic Cruiser",
        level: 62,
        ship_class: "interceptor",
        system_names: ["Yoton"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Tech Module",
      },
      {
        id: "565037258",
        hostile_name: "Hijacked D7 Class",
        level: 40,
        ship_class: "interceptor",
        system_names: ["Philo"],
        warp: 70,
        has_loot: true,
        primary_resource_name: "Common Hijacked Splicer",
      },
      {
        id: "2399975665",
        hostile_name: "Hijacked D3 Class",
        level: 40,
        ship_class: "interceptor",
        system_names: ["Sandweiss"],
        warp: 70,
        has_loot: true,
        primary_resource_name: "Common Hijacked Splicer",
      },
      {
        id: "210011678",
        hostile_name: "Klingon Polaron Prototype ∃",
        level: 51,
        ship_class: "interceptor",
        system_names: ["Vok'Tosh"],
        warp: 185,
        has_loot: true,
      },
      {
        id: "3798667077",
        hostile_name: "Federation Polaron Solo Squadron",
        level: 51,
        ship_class: "survey",
        hostile_tags: ["polaron_solo_squadron"],
        inferred_enemy_type: "invading_entities",
        system_names: ["Lancis ∃"],
        has_loot: true,
      },
      {
        id: "892763923",
        hostile_name: "Klingon Polaron Solo Squadron",
        level: 51,
        ship_class: "survey",
        hostile_tags: ["polaron_solo_squadron"],
        inferred_enemy_type: "invading_entities",
        system_names: ["K'Tarath ∃"],
        has_loot: true,
      },
      {
        id: "25478842",
        hostile_name: "Federation Polaron War Stronghold ∃",
        level: 51,
        ship_class: "survey",
        system_names: ["Haltorol"],
        warp: 185,
        has_loot: true,
      },
      {
        id: "1086833165",
        hostile_name: "Federation Polaron War Open Stronghold ∃",
        level: 51,
        ship_class: "survey",
        system_names: ["Haltorol"],
        warp: 185,
        has_loot: true,
      },
      {
        id: "agg-pawn-bs",
        hostile_name: "Aggregation Pawn",
        level: 45,
        ship_class: "battleship",
      },
      {
        id: "agg-pawn-int",
        hostile_name: "Aggregation Pawn",
        level: 45,
        ship_class: "interceptor",
      },
      {
        id: "agg-extractor-47",
        hostile_name: "Aggregation Extractor ★",
        level: 47,
        ship_class: "survey",
      },
      {
        id: "agg-capo-int",
        hostile_name: "Aggregation Capo",
        level: 51,
        ship_class: "interceptor",
      },
      {
        id: "agg-exploiter-exp",
        hostile_name: "Aggregation Exploiter",
        level: 61,
        ship_class: "explorer",
      },
      {
        id: "acad-space-bs",
        hostile_name: "Academy Training Drone",
        level: 61,
        ship_class: "battleship",
      },
      {
        id: "acad-wave-training",
        hostile_name: "Academy Training Drone ↿",
        level: 61,
        ship_class: "battleship",
      },
      {
        id: "acad-wave-combat",
        hostile_name: "Academy Combat Drone ⇆ ↿↿",
        level: 61,
        ship_class: "battleship",
      },
      {
        id: "3479229573",
        hostile_name: "Borg Sphere",
        level: 35,
        ship_class: "survey",
        inferred_enemy_type: "solo_armadas",
        system_names: ["Megnomis"],
        warp: 35,
        has_loot: true,
      },
      {
        id: "709781707",
        hostile_name: "Borg Type 03.0",
        level: 42,
        ship_class: "survey",
        inferred_enemy_type: "solo_armadas",
        system_names: ["Nova Kron"],
        warp: 105,
        has_loot: true,
        primary_resource_name: "Borg Type 03 Solo Armada Credits",
      },
      {
        id: "125194787",
        hostile_name: "Borg Type 03.1",
        level: 44,
        ship_class: "survey",
        inferred_enemy_type: "solo_armadas",
        system_names: ["Neco"],
        warp: 150,
        has_loot: true,
        primary_resource_name: "Borg Type 03 Solo Armada Credits",
      },
      {
        id: "970413135",
        hostile_name: "Borg Type 03.2",
        level: 54,
        ship_class: "survey",
        inferred_enemy_type: "solo_armadas",
        system_names: ["Toralia"],
        warp: 295,
        has_loot: true,
        primary_resource_name: "Borg Type 03 Solo Armada Credits",
      },
      {
        id: "1366188504",
        hostile_name: "Borg Polygon 1.0",
        level: 42,
        ship_class: "survey",
        inferred_enemy_type: "group_armadas",
        system_names: ["Neco"],
        warp: 150,
        has_loot: true,
        primary_resource_name: "Borg Polygon Group Armada Credits",
      },
      {
        id: "349605756",
        hostile_name: "Borg Polygon 1.1",
        level: 44,
        ship_class: "survey",
        inferred_enemy_type: "group_armadas",
        system_names: ["Toralia"],
        warp: 150,
        has_loot: true,
        primary_resource_name: "Borg Polygon Group Armada Credits",
      },
      {
        id: "1063917329",
        hostile_name: "Borg Polygon 1.2",
        level: 66,
        ship_class: "survey",
        inferred_enemy_type: "group_armadas",
        system_names: ["Unimatrix 12"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Borg Polygon Group Armada Credits",
      },
      {
        id: "995216036",
        hostile_name: "Xindi-Reptilian Warship",
        level: 62,
        ship_class: "battleship",
        system_names: ["Duroa"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Xindi Scraps",
      },
      {
        id: "331553574",
        hostile_name: "Xindi-Reptilian Warship",
        level: 62,
        ship_class: "explorer",
        system_names: ["Duroa"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Xindi Scraps",
      },
      {
        id: "3163269849",
        hostile_name: "Wanted Xindi-Reptilian Warship",
        level: 61,
        ship_class: "survey",
        system_names: ["Duroa"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Xindi Scraps",
      },
      {
        id: "1295067482",
        hostile_name: "Assimilated Coryn-class",
        level: 62,
        ship_class: "explorer",
        hostile_tags: ["q_continuum"],
        system_names: ["Jibey"],
        warp: 1000,
        has_loot: true,
        primary_resource_name: "Chaos Module",
      },
      {
        id: "630566615",
        hostile_name: "Assimilated Prohibitor-class",
        level: 64,
        ship_class: "interceptor",
        hostile_tags: ["q_continuum"],
        system_names: ["Sotama"],
        warp: 1320,
        has_loot: true,
        primary_resource_name: "Chaos Module",
      },
      {
        id: "743684358",
        hostile_name: "Assimilated Frohmun-class",
        level: 70,
        ship_class: "battleship",
        hostile_tags: ["q_continuum"],
        system_names: ["Unimatrix 12"],
        warp: 1585,
        has_loot: true,
        primary_resource_name: "Chaos Module",
      },
      {
        id: "3357864389",
        hostile_name: "Imperial Starfleet Capital Cruiser",
        level: 40,
        ship_class: "explorer",
        system_names: ["Mirror Psi Velorum"],
        warp: 75,
        has_loot: true,
        primary_resource_name: "Raw Omega-Trellium",
      },
      {
        id: "4013189312",
        hostile_name: "Imperial Starfleet Ω-Warship",
        level: 65,
        ship_class: "battleship",
        system_names: ["Mirror Alpha Centauri"],
        warp: 850,
        has_loot: true,
        primary_resource_name: "Raw Omega-Trellium",
      },
      {
        id: "135624368",
        hostile_name: "Alliance Veteran Ω-Galor-class",
        level: 70,
        ship_class: "battleship",
        system_names: ["Mirror Bajor"],
        warp: 1300,
        has_loot: true,
        primary_resource_name: "Raw Omega-Trellium",
      },
      {
        id: "1717541641",
        hostile_name: "Alliance Ω-Bird-of-Prey",
        level: 70,
        ship_class: "interceptor",
        system_names: ["Mirror Bajor"],
        warp: 1300,
        has_loot: true,
        primary_resource_name: "Raw Omega-Trellium",
      },
    ]),
    fetchShips: vi.fn().mockResolvedValue([
      {
        id: "serene_squall",
        ship_name: "SERENE SQUALL",
        ship_class: "survey",
        tier: 5,
        level: 21,
      },
      { id: "mantis", ship_name: "MANTIS", ship_class: "battleship" },
      { id: "saladin", ship_name: "SALADIN", ship_class: "interceptor" },
      {
        id: "ss_revenant",
        ship_name: "SS REVENANT",
        ship_class: "interceptor",
        tier: 6,
        level: 30,
      },
      {
        id: "nsea_protector",
        ship_name: "NSEA PROTECTOR",
        ship_class: "explorer",
        tier: 8,
        level: 40,
      },
      {
        id: "borg_cube",
        ship_name: "BORG CUBE",
        ship_class: "battleship",
        tier: 5,
        level: 25,
      },
      {
        id: "gorn_eviscerator",
        ship_name: "GORN EVISCERATOR",
        ship_class: "interceptor",
        tier: 7,
        level: 35,
      },
      {
        id: "uss_dauntless",
        ship_name: "USS Dauntless",
        ship_class: "interceptor",
        tier: 6,
        level: 30,
      },
      {
        id: "enterprise_nx_01",
        ship_name: "Enterprise NX-01",
        ship_class: "explorer",
      },
      {
        id: "uss_reliant",
        ship_name: "U.S.S. RELIANT",
        ship_class: "explorer",
      },
    ]),
    // Never settles, so a started climb stays in flight for assertions about the
    // in-flight UI. Without this the real call fails immediately against no server
    // and the climb is over before it can be observed.
    optimizeStart: vi.fn(() => new Promise(() => {})),
    getOptimizeStatus: vi.fn(() => new Promise(() => {})),
    cancelOptimizeJob: vi.fn().mockResolvedValue(undefined),
    compareHeadroom: vi.fn(),
  };
});

function WorkspaceStateProbe() {
  const location = useLocation();
  const state = location.state as {
    loopRun?: {
      loopId: string;
      targetId: string;
      shipId: string;
      shipTier?: number;
      shipLevel?: number;
    };
  } | null;
  return (
    <div
      data-ship={state?.loopRun?.shipId}
      data-tier={state?.loopRun?.shipTier ?? ""}
      data-level={state?.loopRun?.shipLevel ?? ""}
    >
      handoff:{state?.loopRun?.loopId}:{state?.loopRun?.targetId}
    </div>
  );
}

const inputs = "1:1111111111111111:2222222222222222:3333333333333333";
const runFingerprint = `${inputs}:4444444444444444`;

function seedActianRecordWithFinalists() {
  const crew = (captain: string) => ({
    captain,
    bridge: ["Khan", "Georgiou"],
    belowDecks: ["The Doctor"],
  });
  localStorage.setItem(
    loopWorkspaceStorageKey("p1"),
    JSON.stringify({
      version: 2,
      records: {
        "actian|actian-49|kills_per_hull": [
          {
            id: "best",
            inputFingerprint: inputs,
            loopId: "actian",
            targetId: "actian-49",
            targetName: "Actian Apex",
            targetLevel: 49,
            goalId: "kills_per_hull",
            shipId: "mantis",
            shipTier: 5,
            shipLevel: 25,
            crew: crew("Five of Eleven"),
            finalists: [crew("Five of Eleven"), crew("Pike")],
            scenario: { supportBuffs: ["cerritos_support"] },
            winRate: 1,
            winRateCiLow: 0.99,
            winRateCiHigh: 1,
            chainSuccessRate: 0.95,
            chainSuccessRateCiLow: 0.9,
            chainSuccessRateCiHigh: 0.98,
            chainKillsTarget: 5,
            chainSecondaryObjective: "min_hull_damage",
            roundOneKillRate: 1,
            roundOneKillRateCiLow: 1,
            roundOneKillRateCiHigh: 1,
            averageHullRemaining: 0.9,
            averageHullRemainingCiLow: 0.9,
            averageHullRemainingCiHigh: 0.9,
            averageDefenderHullRemaining: 0,
            averageDefenderHullRemainingCiLow: 0,
            averageDefenderHullRemainingCiHigh: 0,
            recordedAt: "2026-11-20T00:00:00Z",
          },
        ],
      },
    }),
  );
}

describe("LoopsWorkspace", () => {
  beforeEach(() => {
    localStorage.clear();
    sessionStorage.clear();
    vi.mocked(optimizeStart).mockClear();
    vi.mocked(fetchDataVersion)
      .mockReset()
      .mockResolvedValue({ mechanics: [], optimize_input_fingerprint: inputs });
  });

  it("keeps a previous crew but withdraws clearance when the catalog changes on focus", async () => {
    seedActianRecordWithFinalists();
    render(
      <MemoryRouter>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: /ACT Venom Mantis.*1 saved/ }),
    );
    await screen.findByText("Saved best");
    expect(screen.getByText(/1 cleared ·/)).toBeTruthy();
    expect(fetchDataVersion).toHaveBeenCalledWith("p1");
    vi.mocked(fetchDataVersion).mockResolvedValue({
      mechanics: [],
      optimize_input_fingerprint: inputs.replace(/2/g, "5"),
    });
    fireEvent.focus(window);
    await screen.findByText("Previous result");
    expect(screen.getByText("Recheck")).toBeTruthy();
    expect(screen.getByText(/0 cleared ·/)).toBeTruthy();
    expect(screen.getByText(/Five of Eleven ·/)).toBeTruthy();
  });

  it("renders a high-to-low ladder and hands a rung to the optimizer", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    await screen.findByText("Actian Apex");
    const levels = screen
      .getAllByText(/^(49|40)$/)
      .map((node) => node.textContent);
    expect(levels).toEqual(["49", "40"]);

    const optimizeButtons = screen.getAllByRole("button", { name: "Optimize" });
    fireEvent.click(optimizeButtons[0]);
    await waitFor(() => {
      expect(screen.getByText("handoff:actian:actian-49")).toBeTruthy();
    });
  });

  it("shows progress status per rung and points at the next target", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    await screen.findByText("Actian Apex");

    // Nothing measured yet: the lowest rung is the one to attack, and the rung
    // above it is not reachable.
    expect(screen.getAllByText("· untried")).toHaveLength(1);
    expect(screen.getAllByText("🔒 locked")).toHaveLength(1);
    expect(screen.getByLabelText("Next rung to attack")).toBeTruthy();
    expect(screen.getByText(/0 cleared/)).toBeTruthy();
  });

  it("locks MU Rep Grind to the Dauntless and links each target's system", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "MU Rep Grind USS Dauntless" }),
    );
    const system = await screen.findByRole("link", {
      name: "Mirror P'Jem [Extract]",
    });
    expect(system.getAttribute("href")).toBe(
      "https://stfc.space/systems/538197195",
    );
    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(true);
    expect(ship.value).toBe("uss_dauntless");

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText("handoff:mu-rep-grind:607623533");
    expect(handoff.getAttribute("data-ship")).toBe("uss_dauntless");
    expect(handoff.getAttribute("data-tier")).toBe("6");
    expect(handoff.getAttribute("data-level")).toBe("30");
  });

  it("keeps Epic raw material and loot separate and hands off the owned Squall", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      screen.getByRole("button", {
        name: "SULI Epic Transogen Automated Defenses Serene Squall",
      }),
    );
    await screen.findByText("Suliban Stealth Cruiser");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Ship to test").disabled,
    ).toBe(true);
    fireEvent.click(screen.getByText(/Plan an exchange/));
    expect(screen.getByText(/The Refined Rare offer is unlocked/)).toBeTruthy();
    const resource = screen.getByLabelText<HTMLSelectElement>("Refinery input");
    expect(resource.value).toBe("Transogen Manipulator");
    fireEvent.change(screen.getByLabelText("In inventory"), {
      target: { value: "7" },
    });
    fireEvent.change(screen.getByLabelText("Cost per exchange"), {
      target: { value: "20" },
    });
    expect(screen.getByText(/Need 13 more/)).toBeTruthy();
    expect(screen.getByText(/T5 gives 19 Refined Epic/)).toBeTruthy();
    fireEvent.change(resource, { target: { value: "Raw Epic Transogen" } });
    expect(screen.getByLabelText<HTMLInputElement>("In inventory").value).toBe(
      "0",
    );
    expect(
      screen.getByLabelText<HTMLInputElement>("Cost per exchange").value,
    ).toBe("");
    expect(screen.getByText(/produce Refined Epic Transogen/)).toBeTruthy();
    expect(screen.getByText(/T5 gives 25 Refined Epic/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Cost per exchange"), {
      target: { value: "10" },
    });
    fireEvent.change(screen.getByLabelText("Mining rate per hour"), {
      target: { value: "120" },
    });
    expect(screen.getByText(/5 min of uninterrupted mining/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("In inventory"), {
      target: { value: "25" },
    });
    expect(screen.getByText(/50 total/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText("Preview refinery tier"), {
      target: { value: "18" },
    });
    expect(screen.getByText(/T18 gives 113 Refined Epic/)).toBeTruthy();
    expect(
      screen.getByLabelText<HTMLInputElement>("Cost per exchange").value,
    ).toBe("");
    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText("handoff:transogen-epic:52312852");
    expect(handoff.dataset.ship).toBe("serene_squall");
    expect(handoff.dataset.tier).toBe("5");
    expect(handoff.dataset.level).toBe("21");
  });

  it("opens the selected Gorn Hunting Pack target with the recommended Eviscerator", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "GOR Isomatter Gorn Eviscerator" }),
    );
    await screen.findByText("Pentasto · W70 · Volatile Isomatter");
    expect(screen.getByText("Rioha · W1495")).toBeTruthy();
    expect(screen.queryByText("Gorn Hunter")).toBeNull();
    expect(screen.queryByText("Pteran")).toBeNull();
    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("gorn_eviscerator");
    fireEvent.change(screen.getByLabelText("Target hostile"), {
      target: { value: "acrocanth" },
    });
    expect(screen.queryByText("Macronyx")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const target = await screen.findByText("handoff:gorn-hunters:2147122864");
    expect(target.dataset.ship).toBe("gorn_eviscerator");
    expect(target.dataset.tier).toBe("7");
    expect(target.dataset.level).toBe("35");
  });

  it("asks before resetting the selected ladder and returns it to the first rung", async () => {
    localStorage.setItem(
      loopWorkspaceStorageKey("p1"),
      JSON.stringify({
        version: 1,
        records: {
          "actian|actian-40|kills_per_hull": [
            {
              id: "result",
              loopId: "actian",
              targetId: "actian-40",
              targetName: "Actian Instigator",
              targetLevel: 40,
              goalId: "kills_per_hull",
              shipId: "mantis",
              shipTier: 5,
              shipLevel: 25,
              crew: { captain: "Khan", bridge: [], belowDecks: [] },
              winRate: 1,
              chainSuccessRate: 1,
              chainKillsTarget: 5,
              roundOneKillRate: 1,
              averageHullRemaining: 0.9,
              averageDefenderHullRemaining: 0,
              recordedAt: "2026-11-20T00:00:00Z",
            },
          ],
        },
      }),
    );
    const confirm = vi
      .spyOn(window, "confirm")
      .mockReturnValueOnce(false)
      .mockReturnValue(true);
    try {
      render(
        <MemoryRouter initialEntries={["/loops"]}>
          <ProfileProvider>
            <LoopsWorkspace />
          </ProfileProvider>
        </MemoryRouter>,
      );

      await screen.findByRole("button", { name: /ACT Venom Mantis.*1 saved/ });
      fireEvent.click(
        screen.getByRole("button", { name: /ACT Venom Mantis.*1 saved/ }),
      );
      await screen.findByText("Previous result");
      expect(screen.getByText("0 cleared · 1 / 2 recorded")).toBeTruthy();
      const reset = screen.getByRole("button", { name: "Reset ladder" });
      fireEvent.click(reset);
      expect(confirm).toHaveBeenCalledWith(
        expect.stringContaining("Reset the ACT Venom Mantis ladder"),
      );
      expect(screen.getByText("Previous result")).toBeTruthy();

      fireEvent.click(reset);
      expect(screen.queryByText("Previous result")).toBeNull();
      expect(screen.getByText("ACT Venom Mantis ladder reset.")).toBeTruthy();
      expect(screen.getByText("0 cleared · 0 / 2 recorded")).toBeTruthy();
      expect(screen.getByLabelText("Next rung to attack")).toBeTruthy();
      expect((reset as HTMLButtonElement).disabled).toBe(true);
    } finally {
      confirm.mockRestore();
    }
  });

  it("tests a rung's saved finalists against its neighbors and shows how far each clears", async () => {
    seedActianRecordWithFinalists();
    const cell = (low: number) => ({
      trials: 2000,
      win_rate: Math.min(1, low + 0.03),
      win_rate_ci_low: low,
      win_rate_ci_high: Math.min(1, low + 0.06),
      stall_rate: 0,
      loss_rate: 0,
      r1_kill_rate: 1,
      r1_kill_rate_ci_low: 1,
      r1_kill_rate_ci_high: 1,
      avg_hull_remaining: 0.9,
      avg_defender_hull_remaining: 0,
      avg_defender_hull_remaining_ci_low: 0,
      avg_defender_hull_remaining_ci_high: 0,
    });
    vi.mocked(compareHeadroom).mockResolvedValue({
      status: "ok",
      seed: 0,
      num_sims: 2000,
      chain_kills_target: 5,
      rungs: [],
      crews: [
        {
          input_index: 0,
          captain: "Five of Eleven",
          bridge: ["Khan", "Georgiou"],
          below_decks: ["The Doctor"],
          cells: [cell(0.97), cell(0.9)],
        },
        {
          input_index: 1,
          captain: "Pike",
          bridge: ["Khan", "Georgiou"],
          below_decks: ["The Doctor"],
          cells: [cell(0.97), cell(0.5)],
        },
      ],
    } as unknown as Awaited<ReturnType<typeof compareHeadroom>>);

    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      await screen.findByRole("button", { name: /ACT Venom Mantis.*1 saved/ }),
    );
    await screen.findByText("Saved best");
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    await screen.findByRole("table");

    // Same scenario as the optimize run: its ship, support buffs and 5-kill chain, against the
    // Actian ladder's two rungs in ascending order.
    expect(compareHeadroom).toHaveBeenCalledTimes(1);
    const [body, profileId] = vi.mocked(compareHeadroom).mock.calls[0];
    expect(profileId).toBe("p1");
    expect(body).toMatchObject({
      ship: "mantis",
      ship_tier: 5,
      ship_level: 25,
      hostiles: ["actian-40", "actian-49"],
      support_buffs: ["cerritos_support"],
      chain: { enabled: true, kills_target: 5, secondary: "min_hull_damage" },
    });
    expect(body.crews.map((c) => c.captain)).toEqual([
      "Five of Eleven",
      "Pike",
    ]);

    expect(
      screen.getByRole("columnheader", { name: /L49\s*target/ }),
    ).toBeTruthy();
    const rows = screen.getAllByRole("row").slice(1);
    expect(rows[0].textContent).toContain("Five of Eleven");
    expect(rows[0].textContent).toContain("Clears level 49 only");
    expect(rows[1].textContent).toContain("Pike");
    expect(rows[1].textContent).toContain("Misses the target level");
    expect(screen.getByText(/5-kill chain/)).toBeTruthy();
  });

  it("holds the nearby-level test while a climb owns the server's CPU permit", async () => {
    seedActianRecordWithFinalists();
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      await screen.findByRole("button", { name: /ACT Venom Mantis.*1 saved/ }),
    );
    await screen.findByText("Saved best");
    const test = screen.getByRole("button", {
      name: "Test nearby levels",
    }) as HTMLButtonElement;
    expect(test.disabled).toBe(false);

    const climb = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() => expect(climb.hasAttribute("disabled")).toBe(false));
    fireEvent.click(climb);
    await waitFor(() => expect(test.disabled).toBe(true));
    expect(test.title).toBe("Unavailable while this loop is climbing");
  });

  it("keeps the climb disabled until the active profile resolves", async () => {
    vi.mocked(fetchProfiles).mockImplementationOnce(
      () => new Promise(() => {}),
    );
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    await screen.findByText("Actian Apex");
    expect(
      screen
        .getByRole("button", { name: "Climb this loop" })
        .hasAttribute("disabled"),
    ).toBe(true);
  });

  it("explains an optimizer start failure beside the ladder controls", async () => {
    vi.mocked(optimizeStart).mockRejectedValueOnce(
      new Error("No legal crews for this profile"),
    );
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    const climbButton = await screen.findByRole("button", {
      name: "Climb this loop",
    });
    await waitFor(() =>
      expect(climbButton.hasAttribute("disabled")).toBe(false),
    );
    fireEvent.click(climbButton);
    expect((await screen.findByRole("alert")).textContent).toContain(
      "Stopped at level 40. No legal crews for this profile",
    );
  });

  it("offers a whole-ladder climb and locks manual runs while it is in flight", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    await screen.findByText("Actian Apex");

    const climbButton = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() =>
      expect(climbButton.hasAttribute("disabled")).toBe(false),
    );
    fireEvent.click(climbButton);
    expect(screen.getByRole("status").textContent).toContain(
      "Starting optimizer",
    );

    // The server holds a single CPU permit for a running job, so a manual run
    // started mid-climb would hang rather than queue.
    await waitFor(() => {
      const optimizeButtons = screen.getAllByRole("button", {
        name: /Optimize/,
      });
      expect(
        optimizeButtons.every((button) => button.hasAttribute("disabled")),
      ).toBe(true);
    });
    expect(screen.getByRole("button", { name: "Cancel climb" })).toBeTruthy();
  });

  it("#414/#415 resolves the Yoton L62 Xindi cruiser with system metadata and displays saved farming loot", async () => {
    localStorage.setItem(
      loopWorkspaceStorageKey("p1"),
      JSON.stringify({
        version: 2,
        records: {
          "xindi-aquatic|3919830203|farming_loot": [
            {
              id: "yoton-loot",
              loopId: "xindi-aquatic",
              targetId: "3919830203",
              targetName: "Xindi-Aquatic Cruiser",
              targetLevel: 62,
              goalId: "farming_loot",
              shipId: "enterprise_nx_01",
              shipTier: 12,
              shipLevel: 60,
              crew: {
                captain: "Jonathan Archer",
                bridge: ["Spock", "Bones"],
                belowDecks: ["Ent-E Data"],
              },
              winRate: 1,
              winRateCiLow: 0.99,
              winRateCiHigh: 1,
              roundOneKillRate: 0.5,
              roundOneKillRateCiLow: 0.45,
              roundOneKillRateCiHigh: 0.55,
              averageHullRemaining: 0.8,
              averageHullRemainingCiLow: 0.78,
              averageHullRemainingCiHigh: 0.82,
              averageDefenderHullRemaining: 0,
              averageDefenderHullRemainingCiLow: 0,
              averageDefenderHullRemainingCiHigh: 0,
              chainSuccessRate: 1,
              chainSuccessRateCiLow: 0.99,
              chainSuccessRateCiHigh: 1,
              chainKillsTarget: 4,
              chainSecondaryObjective: "max_expected_loot",
              chainEndingHull: 0.8,
              chainExpectedLoot: 17_736_376,
              chainLootResourceName: "Tech Module",
              chainCargoCapped: false,
              recordedAt: "2026-11-23T00:00:00Z",
            },
          ],
        },
      }),
    );

    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      await screen.findByRole("button", {
        name: /Xindi-Aquatic Enterprise NX-01.*1 saved/,
      }),
    );
    await screen.findByText("Yoton · W1000 · Tech Module");
    expect(screen.getByText(/3919830203/)).toBeTruthy();
    expect(screen.queryByText(/3294438884/)).toBeNull();

    fireEvent.change(screen.getByLabelText("Rank crews by"), {
      target: { value: "farming_loot" },
    });
    expect(await screen.findByText(/17\.74M Tech Module/)).toBeTruthy();
    expect(screen.getByText(/100% P\(4-kill\)/)).toBeTruthy();
    expect(screen.getByText(/80% hull/)).toBeTruthy();
    expect(screen.getByText(/Below decks:/)).toBeTruthy();
    expect(screen.getByText(/Ent-E Data/)).toBeTruthy();
  });

  it("displays saved below-decks officers on each ladder rung and omits the row when empty", async () => {
    localStorage.setItem(
      loopWorkspaceStorageKey("p1"),
      JSON.stringify({
        version: 2,
        records: {
          "actian|actian-49|kills_per_hull": [
            {
              id: "with-bd",
              loopId: "actian",
              targetId: "actian-49",
              targetName: "Actian Apex",
              targetLevel: 49,
              goalId: "kills_per_hull",
              shipId: "mantis",
              shipTier: 6,
              shipLevel: 30,
              crew: {
                captain: "SNW M'Benga",
                bridge: ["SNW James Kirk", "Moreau"],
                belowDecks: ["SNW Nurse Chapel", "Hugh", "B'Elanna Torres"],
              },
              winRate: 1,
              winRateCiLow: 0.99,
              winRateCiHigh: 1,
              roundOneKillRate: 0.93,
              roundOneKillRateCiLow: 0.9,
              roundOneKillRateCiHigh: 0.95,
              averageHullRemaining: 0.72,
              averageHullRemainingCiLow: 0.7,
              averageHullRemainingCiHigh: 0.74,
              averageDefenderHullRemaining: 0,
              averageDefenderHullRemainingCiLow: 0,
              averageDefenderHullRemainingCiHigh: 0,
              chainSuccessRate: 1,
              chainSuccessRateCiLow: 0.99,
              chainSuccessRateCiHigh: 1,
              chainKillsTarget: 5,
              chainEndingHull: 0.72,
              recordedAt: "2026-11-27T00:00:00Z",
            },
          ],
          "actian|actian-40|kills_per_hull": [
            {
              id: "without-bd",
              loopId: "actian",
              targetId: "actian-40",
              targetName: "Actian Instigator",
              targetLevel: 40,
              goalId: "kills_per_hull",
              shipId: "mantis",
              shipTier: 6,
              shipLevel: 30,
              crew: {
                captain: "Khan",
                bridge: ["Spock", "Kirk"],
                belowDecks: [],
              },
              winRate: 1,
              winRateCiLow: 0.99,
              winRateCiHigh: 1,
              roundOneKillRate: 1,
              roundOneKillRateCiLow: 0.99,
              roundOneKillRateCiHigh: 1,
              averageHullRemaining: 0.95,
              averageHullRemainingCiLow: 0.94,
              averageHullRemainingCiHigh: 0.96,
              averageDefenderHullRemaining: 0,
              averageDefenderHullRemainingCiLow: 0,
              averageDefenderHullRemainingCiHigh: 0,
              chainSuccessRate: 1,
              chainSuccessRateCiLow: 0.99,
              chainSuccessRateCiHigh: 1,
              chainKillsTarget: 5,
              chainEndingHull: 0.95,
              recordedAt: "2026-11-27T00:00:00Z",
            },
          ],
        },
      }),
    );

    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      await screen.findByRole("button", { name: /ACT Venom Mantis.*2 saved/ }),
    );
    await screen.findByText("SNW M'Benga · SNW James Kirk · Moreau");
    expect(
      screen.getByText(/SNW Nurse Chapel · Hugh · B'Elanna Torres/),
    ).toBeTruthy();
    expect(screen.getAllByText("Below decks:")).toHaveLength(1);
  });

  it("defaults Augment Exiles to Hijacked D7 Class and lets the player switch hostile variants", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "WOK Exiles U.S.S. Reliant" }),
    );
    await screen.findByText("Hijacked D7 Class");
    expect(screen.queryByText("Hijacked D3 Class")).toBeNull();

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("hijacked-d7");

    fireEvent.change(targetSelect, { target: { value: "hijacked-regular" } });
    await screen.findByText("Hijacked D3 Class");
    expect(screen.queryByText("Hijacked D7 Class")).toBeNull();

    fireEvent.change(targetSelect, { target: { value: "all" } });
    await screen.findByText("Hijacked D7 Class");
    expect(screen.getByText("Hijacked D3 Class")).toBeTruthy();
  });

  it("filters AGG Recon Locus by grade band and ship class from the Target hostile drop-down", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "AGG Recon Locus" }));
    await screen.findByText("Battleship · agg-pawn-bs");

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    const options = [...targetSelect.options].map((option) => option.text);
    expect(options).toEqual([
      "All Aggregation Hostiles (L45–70)",
      "All G4 Hostiles (L45–49)",
      "All G5 Hostiles (L51–59)",
      "All G6 Hostiles (L61–70)",
      "Battleships (L45–70)",
      "Interceptors (L45–70)",
      "Explorers (L45–70)",
      "Aggregation Extractor ★ — Survey (L47–70)",
    ]);
    // Combined default shows all grade bands and classes.
    expect(screen.getByText("Interceptor · agg-pawn-int")).toBeTruthy();
    expect(screen.getByText("Survey · agg-extractor-47")).toBeTruthy();
    expect(screen.getByText("Interceptor · agg-capo-int")).toBeTruthy();
    expect(screen.getByText("Explorer · agg-exploiter-exp")).toBeTruthy();

    // Grade band filter isolates G4 (including the L47 Extractor).
    fireEvent.change(targetSelect, { target: { value: "g4" } });
    expect(screen.getByText("Battleship · agg-pawn-bs")).toBeTruthy();
    expect(screen.getByText("Survey · agg-extractor-47")).toBeTruthy();
    expect(screen.queryByText("Interceptor · agg-capo-int")).toBeNull();
    expect(screen.queryByText("Explorer · agg-exploiter-exp")).toBeNull();

    // Grade band filter isolates G5 and climbs only that subset.
    fireEvent.change(targetSelect, { target: { value: "g5" } });
    await screen.findByText("Interceptor · agg-capo-int");
    expect(screen.queryByText("Battleship · agg-pawn-bs")).toBeNull();
    expect(screen.queryByText("Explorer · agg-exploiter-exp")).toBeNull();
    expect(
      JSON.parse(
        localStorage.getItem("kobayashi_loops_selected_variants") ?? "{}",
      ),
    ).toEqual({ aggregation: "g5" });

    // The climb simulates the chosen filter, not the whole Aggregation family.
    const climbButton = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() =>
      expect(climbButton.hasAttribute("disabled")).toBe(false),
    );
    fireEvent.click(climbButton);
    await waitFor(() => expect(optimizeStart).toHaveBeenCalledTimes(1));
    expect(vi.mocked(optimizeStart).mock.calls[0][0]).toMatchObject({
      hostile: "agg-capo-int",
    });
  });

  it("hands the selected Aggregation filter target to the optimizer", async () => {
    localStorage.setItem(
      "kobayashi_loops_selected_variants",
      JSON.stringify({ aggregation: "extractor-survey" }),
    );
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "AGG Recon Locus" }));
    await screen.findByText("Survey · agg-extractor-47");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Target hostile").value,
    ).toBe("extractor-survey");

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    expect(
      await screen.findByText("handoff:aggregation:agg-extractor-47"),
    ).toBeTruthy();
  });

  it("filters ACT Venom Mantis targets from the Target hostile drop-down", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByRole("button", { name: "ACT Venom Mantis" }));
    await screen.findByText("Actian Apex");
    expect(screen.getByText("Actian Instigator")).toBeTruthy();

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    expect([...targetSelect.options].map((option) => option.value)).toEqual([
      "all",
      "chrysalis",
      "apex",
      "instigator",
    ]);

    fireEvent.change(targetSelect, { target: { value: "apex" } });
    expect(screen.getByText("Actian Apex")).toBeTruthy();
    expect(screen.queryByText("Actian Instigator")).toBeNull();

    fireEvent.change(targetSelect, { target: { value: "instigator" } });
    expect(screen.getByText("Actian Instigator")).toBeTruthy();
    expect(screen.queryByText("Actian Apex")).toBeNull();
  });

  it("excludes Duo Wave Defense drones and filters from ACAD Training Drones", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "ACAD Training Drones" }),
    );
    await screen.findByText("Battleship · acad-space-bs");
    expect(screen.queryByText("Battleship · acad-wave-training")).toBeNull();
    expect(screen.queryByText("Battleship · acad-wave-combat")).toBeNull();

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect([...targetSelect.options].map((option) => option.value)).toEqual([
      "all",
      "battleship",
      "explorer",
      "interceptor",
      "survey",
    ]);
    expect(
      [...targetSelect.options].some((option) =>
        /duo wave defense/i.test(option.text),
      ),
    ).toBe(false);
  });

  it("sends the per-kill objective without starting a chain for token-limited climbs", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "FKR Polaron Solo Squadrons" }),
    );
    await screen.findByText("Federation Polaron Solo Squadron");
    fireEvent.change(screen.getByLabelText("Rank crews by"), {
      target: { value: "loot_per_kill" },
    });
    const climb = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() => expect(climb.hasAttribute("disabled")).toBe(false));
    fireEvent.click(climb);
    await waitFor(() => expect(optimizeStart).toHaveBeenCalledTimes(1));
    const request = vi.mocked(optimizeStart).mock.calls[0][0];
    expect(request.objective).toBe("loot_per_kill");
    expect(request.chain).toBeUndefined();
  });

  it("starts a Polaron Solo Squadron climb against the selected faction", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "FKR Polaron Solo Squadrons" }),
    );
    await screen.findByText("Federation Polaron Solo Squadron");
    expect(
      screen.queryByText("Federation Polaron War Stronghold ∃"),
    ).toBeNull();
    expect(screen.queryByText("Klingon Polaron Prototype ∃")).toBeNull();
    fireEvent.change(screen.getByLabelText("Target hostile"), {
      target: { value: "klingon" },
    });
    expect(screen.queryByText("Federation Polaron Solo Squadron")).toBeNull();
    expect(screen.getByText("Klingon Polaron Solo Squadron")).toBeTruthy();
    const climb = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() => expect(climb.hasAttribute("disabled")).toBe(false));
    fireEvent.click(climb);
    await waitFor(() => expect(optimizeStart).toHaveBeenCalledTimes(1));
    expect(vi.mocked(optimizeStart).mock.calls[0][0]).toMatchObject({
      hostile: "892763923",
      objective: "damage_dealt",
    });
  });

  it("keeps Polaron armadas separate from Polaron Prototypes, defaults to damage_dealt, and climbs past contested rungs", async () => {
    vi.mocked(optimizeStart)
      .mockResolvedValueOnce({ job_id: "polaron-job-1" })
      .mockResolvedValueOnce({ job_id: "polaron-job-2" });
    vi.mocked(getOptimizeStatus)
      .mockResolvedValueOnce({
        status: "done",
        progress: 100,
        result: {
          status: "ok",
          scenario: {
            optimize_reuse_fingerprint: runFingerprint,
            ship: "mantis",
            hostile: "1086833165",
            sims: 1000,
            seed: 1,
          },
          recommendations: [
            {
              captain: "Nero",
              bridge: ["Georgiou", "Kirk"],
              below_decks: [],
              win_rate: 0,
              win_rate_ci_low: 0,
              win_rate_ci_high: 0,
              stall_rate: 0,
              stall_rate_ci_low: 0,
              stall_rate_ci_high: 0,
              loss_rate: 1,
              loss_rate_ci_low: 0.99,
              loss_rate_ci_high: 1,
              r1_kill_rate: 0,
              r1_kill_rate_ci_low: 0,
              r1_kill_rate_ci_high: 0,
              avg_hull_remaining: 0,
              avg_hull_remaining_ci_low: 0,
              avg_hull_remaining_ci_high: 0,
              avg_defender_hull_remaining: 0.9,
              avg_defender_hull_remaining_ci_low: 0.9,
              avg_defender_hull_remaining_ci_high: 0.9,
            },
          ],
        },
      } as unknown as OptimizeStatusResponse)
      .mockResolvedValueOnce({
        status: "done",
        progress: 100,
        result: {
          status: "ok",
          scenario: {
            optimize_reuse_fingerprint: runFingerprint,
            ship: "mantis",
            hostile: "25478842",
            sims: 1000,
            seed: 1,
          },
          recommendations: [
            {
              captain: "Nero",
              bridge: ["Georgiou", "Kirk"],
              below_decks: [],
              win_rate: 0,
              win_rate_ci_low: 0,
              win_rate_ci_high: 0,
              stall_rate: 0,
              stall_rate_ci_low: 0,
              stall_rate_ci_high: 0,
              loss_rate: 1,
              loss_rate_ci_low: 0.99,
              loss_rate_ci_high: 1,
              r1_kill_rate: 0,
              r1_kill_rate_ci_low: 0,
              r1_kill_rate_ci_high: 0,
              avg_hull_remaining: 0,
              avg_hull_remaining_ci_low: 0,
              avg_hull_remaining_ci_high: 0,
              avg_defender_hull_remaining: 0.9,
              avg_defender_hull_remaining_ci_low: 0.9,
              avg_defender_hull_remaining_ci_high: 0.9,
            },
          ],
        },
      } as unknown as OptimizeStatusResponse);

    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "POL War Strongholds" }),
    );
    await screen.findByText("Federation Polaron War Stronghold ∃");
    expect(
      screen.getByText("Federation Polaron War Open Stronghold ∃"),
    ).toBeTruthy();
    expect(screen.queryByText("Klingon Polaron Prototype ∃")).toBeNull();

    const goalSelect =
      screen.getByLabelText<HTMLSelectElement>("Rank crews by");
    expect(goalSelect.value).toBe("damage_dealt");
    // Both rungs are reachable (neither locked).
    expect(screen.getAllByText("· untried")).toHaveLength(2);
    expect(screen.queryByText("🔒 locked")).toBeNull();

    const climbButton = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() =>
      expect(climbButton.hasAttribute("disabled")).toBe(false),
    );
    fireEvent.click(climbButton);

    await screen.findByText("Last climb: 2 of 2 rungs recorded");
    expect(screen.getAllByText("10.0% dmg")).toHaveLength(2);
    expect(
      screen.getByRole("button", { name: "Re-climb this loop" }),
    ).toBeTruthy();
  });

  it("lists loops in alphabetical order and styles species prefixes in gray", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    const sidebar = screen.getByRole("complementary", {
      name: "Gameplay loops",
    });
    const loopButtons = sidebar.querySelectorAll("button.loop-picker");
    const names = Array.from(loopButtons).map(
      (btn) => btn.querySelector(".loop-picker__name")?.textContent ?? "",
    );

    expect(names.length).toBe(30);
    const expected = [...names].sort((a, b) =>
      a.localeCompare(b, undefined, { sensitivity: "base" }),
    );
    expect(names).toEqual(expected);
    expect(names[0]).toBe("ACAD Training Drones");

    // Tagged loops render their species prefix in a `.loop-species-tag` span in both
    // the sidebar button and the overview heading.
    const acadBtn = screen.getByRole("button", {
      name: "ACAD Training Drones",
    });
    expect(acadBtn.querySelector(".loop-species-tag")?.textContent).toBe(
      "ACAD",
    );
    const initialHeading = screen.getByRole("heading", { level: 2 });
    expect(initialHeading.textContent).toBe("ACAD Training Drones");
    expect(initialHeading.querySelector(".loop-species-tag")?.textContent).toBe(
      "ACAD",
    );

    // Untagged loops render without a `.loop-species-tag` span.
    const silentBtn = screen.getByRole("button", { name: "Silent Enemies" });
    expect(silentBtn.querySelector(".loop-species-tag")).toBeNull();
    fireEvent.click(silentBtn);
    const silentHeading = screen.getByRole("heading", { level: 2 });
    expect(silentHeading.textContent).toBe("Silent Enemies");
    expect(silentHeading.querySelector(".loop-species-tag")).toBeNull();
  });

  it("sends loot_per_hull without a chain and renders the saved loot-per-hull summary", async () => {
    vi.mocked(optimizeStart).mockResolvedValueOnce({ job_id: "lph-job-1" });
    vi.mocked(getOptimizeStatus).mockResolvedValueOnce({
      status: "done",
      progress: 100,
      result: {
        status: "ok",
        scenario: {
          optimize_reuse_fingerprint: runFingerprint,
          ship: "enterprise_nx_01",
          hostile: "3919830203",
          sims: 1000,
          seed: 1,
          objective: "loot_per_hull",
        },
        recommendations: [
          {
            captain: "Five of Eleven",
            bridge: ["Khan", "Georgiou"],
            below_decks: ["The Doctor"],
            trials_run: 1000,
            win_rate: 0.96,
            win_rate_ci_low: 0.94,
            win_rate_ci_high: 0.98,
            stall_rate: 0,
            stall_rate_ci_low: 0,
            stall_rate_ci_high: 0,
            loss_rate: 0.04,
            loss_rate_ci_low: 0.02,
            loss_rate_ci_high: 0.06,
            r1_kill_rate: 0.25,
            r1_kill_rate_ci_low: 0.22,
            r1_kill_rate_ci_high: 0.28,
            avg_hull_remaining: 0.92,
            avg_hull_remaining_ci_low: 0.9,
            avg_hull_remaining_ci_high: 0.94,
            avg_defender_hull_remaining: 0.02,
            avg_defender_hull_remaining_ci_low: 0.01,
            avg_defender_hull_remaining_ci_high: 0.03,
            loot_per_hull: {
              resource_id: 103783761,
              resource_name: "Tech Module",
              expected_loot_per_hull: 18_500_000,
              expected_loot_per_hull_ci_low: 17_200_000,
              expected_loot_per_hull_ci_high: 19_400_000,
              normalized_score: 0.925,
              normalized_score_ci_low: 0.86,
              normalized_score_ci_high: 0.97,
              expected_kills_per_hull: 12.0,
              base_drop_per_kill: 1_000_000,
              loot_multiplier: 2.0,
              cargo_capacity: 20_000_000,
              cargo_capped: true,
              loot_sources: ["Five of Eleven (+100% loot)"],
            },
          },
        ],
      },
    } as unknown as OptimizeStatusResponse);

    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <LoopsWorkspace />
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Xindi-Aquatic Enterprise NX-01" }),
    );
    await screen.findByText("Xindi-Aquatic Cruiser");
    fireEvent.change(screen.getByLabelText("Rank crews by"), {
      target: { value: "loot_per_hull" },
    });

    const climbButton = screen.getByRole("button", { name: "Climb this loop" });
    await waitFor(() =>
      expect(climbButton.hasAttribute("disabled")).toBe(false),
    );
    fireEvent.click(climbButton);

    await screen.findByText("Last climb: 1 cleared of 1 attempted");
    expect(optimizeStart).toHaveBeenCalledTimes(1);
    const request = vi.mocked(optimizeStart).mock.calls[0][0];
    expect(request.objective).toBe("loot_per_hull");
    expect(request.chain).toBeUndefined();

    expect(
      screen.getByText(/18\.50M Tech Module \/ hull \(cargo full\)/),
    ).toBeTruthy();
    expect(screen.getByTitle(/Est\. kills \/ hull: 12\.00/)).toBeTruthy();
    const killsBadge = screen.getByText("~9.3 kills");
    expect(killsBadge.getAttribute("title")).toBe(
      "Estimated hostile kills required to reach 18.50M Tech Module (2.00M / kill) · Hull survives ~12 kills",
    );
  });

  it("defaults QC Continuum Solo Armadas to SS Revenant, filters Borg Type 03 variants, and excludes them from BRG Solo Armadas", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Solo Armadas SS Revenant",
      }),
    );
    await screen.findByText("Borg Type 03.0");
    expect(screen.getByText("Borg Type 03.1")).toBeTruthy();
    expect(screen.getByText("Borg Type 03.2")).toBeTruthy();
    expect(screen.queryByText("Borg Sphere")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.0")).toBeNull();
    expect(screen.getByText("solo armada")).toBeTruthy();

    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("ss_revenant");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("no_hits");

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    expect([...targetSelect.options].map((option) => option.value)).toEqual([
      "all",
      "borg-type-03-0",
      "borg-type-03-1",
      "borg-type-03-2",
    ]);

    fireEvent.change(targetSelect, { target: { value: "borg-type-03-0" } });
    expect(screen.getByText("Borg Type 03.0")).toBeTruthy();
    expect(screen.queryByText("Borg Type 03.1")).toBeNull();
    expect(screen.queryByText("Borg Type 03.2")).toBeNull();

    fireEvent.change(targetSelect, { target: { value: "borg-type-03-1" } });
    expect(screen.getByText("Borg Type 03.1")).toBeTruthy();
    expect(screen.queryByText("Borg Type 03.0")).toBeNull();
    expect(screen.queryByText("Borg Type 03.2")).toBeNull();

    fireEvent.change(targetSelect, { target: { value: "borg-type-03-2" } });
    expect(screen.getByText("Borg Type 03.2")).toBeTruthy();
    expect(screen.queryByText("Borg Type 03.0")).toBeNull();
    expect(screen.queryByText("Borg Type 03.1")).toBeNull();

    // Switching to BRG Solo Armadas confirms Borg Type 03 and Borg Polygon targets were removed there.
    fireEvent.click(
      screen.getByRole("button", { name: "BRG Solo Armadas Borg Cube" }),
    );
    await screen.findByText("Borg Sphere");
    expect(screen.queryByText("Borg Type 03.0")).toBeNull();
    expect(screen.queryByText("Borg Type 03.1")).toBeNull();
    expect(screen.queryByText("Borg Type 03.2")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.0")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.1")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.2")).toBeNull();

    // Switch back to QC Solo Armadas and hand off Borg Type 03.2 with SS Revenant selected by default.
    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Solo Armadas SS Revenant",
      }),
    );
    await screen.findByText("Borg Type 03.2");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "ss_revenant",
    );
    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText(
      "handoff:ss-revenant-q-continuum-solo-armadas:970413135",
    );
    expect(handoff.dataset.ship).toBe("ss_revenant");
    expect(handoff.dataset.tier).toBe("6");
    expect(handoff.dataset.level).toBe("30");
  });

  it("defaults QC Continuum Group Armadas to SS Revenant and damage_dealt and filters Borg Polygon variants", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Group Armadas SS Revenant",
      }),
    );
    await screen.findByText("Borg Polygon 1.0");
    expect(screen.getByText("Borg Polygon 1.1")).toBeTruthy();
    expect(screen.getByText("Borg Polygon 1.2")).toBeTruthy();
    expect(screen.queryByText("Borg Type 03.0")).toBeNull();
    expect(screen.queryByText("Borg Sphere")).toBeNull();
    expect(screen.getByText("armada")).toBeTruthy();
    expect(
      screen
        .getByRole("heading", { level: 2 })
        .querySelector(".loop-species-tag")?.textContent,
    ).toBe("QC");

    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("ss_revenant");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("damage_dealt");
    // Group armadas do not lock rungs on non-kills.
    expect(screen.getAllByText("· untried")).toHaveLength(3);
    expect(screen.queryByText("🔒 locked")).toBeNull();

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    expect([...targetSelect.options].map((option) => option.value)).toEqual([
      "all",
      "borg-polygon-1-0",
      "borg-polygon-1-1",
      "borg-polygon-1-2",
    ]);

    fireEvent.change(targetSelect, { target: { value: "borg-polygon-1-2" } });
    expect(screen.getByText("Borg Polygon 1.2")).toBeTruthy();
    expect(screen.queryByText("Borg Polygon 1.0")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.1")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText(
      "handoff:qc-continuum-group-armadas:1063917329",
    );
    expect(handoff.dataset.ship).toBe("ss_revenant");
    expect(handoff.dataset.tier).toBe("6");
    expect(handoff.dataset.level).toBe("30");
  });

  it("defaults Xindi-Reptilian Enterprise NX-01 to an editable NX-01 and filters by Target hostile", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", { name: "Xindi-Reptilian Enterprise NX-01" }),
    );
    await screen.findByText("Battleship · 995216036");
    expect(screen.getByText("Explorer · 331553574")).toBeTruthy();
    expect(screen.getByText("Wanted Xindi-Reptilian Warship")).toBeTruthy();
    expect(screen.queryByText("Xindi-Aquatic Cruiser")).toBeNull();
    expect(
      screen
        .getByRole("heading", { level: 2 })
        .querySelector(".loop-species-tag")?.textContent,
    ).toBe("Xindi-Reptilian");

    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("enterprise_nx_01");

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    fireEvent.change(targetSelect, { target: { value: "wanted" } });
    expect(screen.getByText("Wanted Xindi-Reptilian Warship")).toBeTruthy();
    expect(screen.queryByText("Battleship · 995216036")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText(
      "handoff:xindi-reptilian:3163269849",
    );
    expect(handoff.dataset.ship).toBe("enterprise_nx_01");
  });

  it("defaults QC Continuum Chaos Module SS Revenant to SS Revenant and loot_per_hull and filters Assimilated classes", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Chaos Module SS Revenant",
      }),
    );
    await screen.findByText("Assimilated Coryn-class");
    expect(screen.getByText("Assimilated Prohibitor-class")).toBeTruthy();
    expect(screen.getByText("Assimilated Frohmun-class")).toBeTruthy();
    expect(screen.queryByText("Borg Type 03.0")).toBeNull();
    expect(screen.queryByText("Borg Polygon 1.0")).toBeNull();
    expect(
      screen
        .getByRole("heading", { level: 2 })
        .querySelector(".loop-species-tag")?.textContent,
    ).toBe("QC");

    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("ss_revenant");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("loot_per_hull");

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    fireEvent.change(targetSelect, {
      target: { value: "assimilated-frohmun" },
    });
    expect(screen.getByText("Assimilated Frohmun-class")).toBeTruthy();
    expect(screen.queryByText("Assimilated Coryn-class")).toBeNull();
    expect(screen.queryByText("Assimilated Prohibitor-class")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText(
      "handoff:qc-continuum-chaos-module:743684358",
    );
    expect(handoff.dataset.ship).toBe("ss_revenant");
    expect(handoff.dataset.tier).toBe("6");
    expect(handoff.dataset.level).toBe("30");
  });

  it("defaults MU Omega-Trellium NSEA Protector to NSEA Protector and loot_per_hull and filters variants", async () => {
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "MU Omega-Trellium NSEA Protector",
      }),
    );
    await screen.findByText("Imperial Starfleet Ω-Warship");
    expect(screen.getByText("Imperial Starfleet Capital Cruiser")).toBeTruthy();
    expect(screen.getByText("Alliance Veteran Ω-Galor-class")).toBeTruthy();
    expect(screen.getByText("Alliance Ω-Bird-of-Prey")).toBeTruthy();
    expect(
      screen.queryByText("Imperial Starfleet Planet Harvester"),
    ).toBeNull();
    expect(
      screen
        .getByRole("heading", { level: 2 })
        .querySelector(".loop-species-tag")?.textContent,
    ).toBe("MU");

    const ship = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(ship.disabled).toBe(false);
    expect(ship.value).toBe("nsea_protector");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("loot_per_hull");

    const targetSelect =
      screen.getByLabelText<HTMLSelectElement>("Target hostile");
    expect(targetSelect.value).toBe("all");
    fireEvent.change(targetSelect, { target: { value: "battleship" } });
    expect(screen.getByText("Imperial Starfleet Ω-Warship")).toBeTruthy();
    expect(screen.getByText("Alliance Veteran Ω-Galor-class")).toBeTruthy();
    expect(screen.queryByText("Imperial Starfleet Capital Cruiser")).toBeNull();
    expect(screen.queryByText("Alliance Ω-Bird-of-Prey")).toBeNull();

    fireEvent.change(targetSelect, { target: { value: "alliance-veteran" } });
    expect(screen.getByText("Alliance Veteran Ω-Galor-class")).toBeTruthy();
    expect(screen.queryByText("Imperial Starfleet Ω-Warship")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Optimize" }));
    const handoff = await screen.findByText(
      "handoff:mu-omega-trellium:135624368",
    );
    expect(handoff.dataset.ship).toBe("nsea_protector");
    expect(handoff.dataset.tier).toBe("8");
    expect(handoff.dataset.level).toBe("40");
  });

  it("remembers Target hostile, Rank crews by, and Ship to test per loop across loop switches and remounts", async () => {
    const { unmount } = render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "MU Omega-Trellium NSEA Protector",
      }),
    );
    await screen.findByText("Imperial Starfleet Ω-Warship");

    fireEvent.change(screen.getByLabelText("Target hostile"), {
      target: { value: "battleship" },
    });
    fireEvent.change(screen.getByLabelText("Rank crews by"), {
      target: { value: "farming_loot" },
    });
    fireEvent.change(screen.getByLabelText("Ship to test"), {
      target: { value: "uss_dauntless" },
    });

    // Switching to another loop keeps that loop's own defaults (does not leak MU selections).
    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Chaos Module SS Revenant",
      }),
    );
    await screen.findByText("Assimilated Coryn-class");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Target hostile").value,
    ).toBe("all");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("loot_per_hull");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "ss_revenant",
    );

    // Customize QC Continuum Chaos Module too, then switch back to MU Omega-Trellium.
    fireEvent.change(screen.getByLabelText("Target hostile"), {
      target: { value: "assimilated-prohibitor" },
    });
    fireEvent.change(screen.getByLabelText("Rank crews by"), {
      target: { value: "one_round" },
    });
    fireEvent.change(screen.getByLabelText("Ship to test"), {
      target: { value: "saladin" },
    });

    fireEvent.click(
      screen.getByRole("button", {
        name: "MU Omega-Trellium NSEA Protector",
      }),
    );
    await screen.findByText("Imperial Starfleet Ω-Warship");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Target hostile").value,
    ).toBe("battleship");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("farming_loot");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "uss_dauntless",
    );

    // Simulate leaving /loops (e.g. clicking Optimize or reloading) and remounting.
    unmount();
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    await screen.findByText("Imperial Starfleet Ω-Warship");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Target hostile").value,
    ).toBe("battleship");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("farming_loot");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "uss_dauntless",
    );

    // And QC Continuum Chaos Module also retained its remembered selections across remount.
    fireEvent.click(
      screen.getByRole("button", {
        name: "QC Continuum Chaos Module SS Revenant",
      }),
    );
    await screen.findByText("Assimilated Prohibitor-class");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Target hostile").value,
    ).toBe("assimilated-prohibitor");
    expect(
      screen.getByLabelText<HTMLSelectElement>("Rank crews by").value,
    ).toBe("one_round");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "saladin",
    );
  });

  it("ignores stored ship overrides on required-ship loops and falls back when a saved ship is unavailable", async () => {
    localStorage.setItem("kobayashi_loops_selected", "mu-omega-trellium");
    localStorage.setItem(
      "kobayashi_loops_selected_ships",
      JSON.stringify({
        "mu-rep-grind": "saladin",
        "mu-omega-trellium": "nonexistent_hull",
      }),
    );
    render(
      <MemoryRouter initialEntries={["/loops"]}>
        <ProfileProvider>
          <Routes>
            <Route path="/loops" element={<LoopsWorkspace />} />
            <Route path="/" element={<WorkspaceStateProbe />} />
          </Routes>
        </ProfileProvider>
      </MemoryRouter>,
    );

    await screen.findByText("Imperial Starfleet Ω-Warship");
    expect(screen.getByLabelText<HTMLSelectElement>("Ship to test").value).toBe(
      "nsea_protector",
    );

    fireEvent.click(
      screen.getByRole("button", { name: "MU Rep Grind USS Dauntless" }),
    );
    await screen.findByText("Imperial Starfleet Planet Harvester");
    const lockedShip = screen.getByLabelText<HTMLSelectElement>("Ship to test");
    expect(lockedShip.disabled).toBe(true);
    expect(lockedShip.value).toBe("uss_dauntless");
  });
});
