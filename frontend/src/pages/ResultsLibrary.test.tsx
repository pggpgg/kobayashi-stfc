import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider, useProfile } from "../contexts/ProfileContext";
import type { Preset } from "../lib/api";
import ResultsLibrary from "./ResultsLibrary";

const presetPayload: Preset = {
  id: "p99",
  name: "Loaded",
  ship: "saladin",
  scenario: "2918121098",
  crew: { captain: "c1", bridge: [], below_deck: [] },
  schema_version: 2,
  provenance: {
    saved_at: "2026-01-01T00:00:00Z",
    kobayashi_version: "test",
  },
};

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return {
    ...actual,
    fetchProfiles: vi.fn().mockResolvedValue({
      profiles: [{ id: "prof1", name: "Main", sync_token: "t" }],
      default_id: "prof1",
    }),
    fetchPresets: vi.fn(),
    fetchHostiles: vi.fn().mockResolvedValue([]),
    fetchShips: vi.fn().mockResolvedValue([]),
    fetchPreset: vi.fn(),
    formatApiError: actual.formatApiError,
  };
});

import * as api from "../lib/api";

function SwitchProfile() {
  const { setActiveProfileId } = useProfile();
  return (
    <button type="button" onClick={() => setActiveProfileId("prof2")}>
      Switch profile
    </button>
  );
}

function renderLibrary() {
  const router = createMemoryRouter(
    [
      {
        path: "/results",
        element: (
          <ProfileProvider>
            <SwitchProfile />
            <ResultsLibrary />
          </ProfileProvider>
        ),
      },
      { path: "/", element: <div>Home</div> },
    ],
    { initialEntries: ["/results"] },
  );
  const view = render(<RouterProvider router={router} />);
  return { router, ...view };
}

describe("ResultsLibrary", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.mocked(api.fetchPresets).mockReset();
    vi.mocked(api.fetchPreset).mockReset();
  });

  it("shows loading then empty state when no presets", async () => {
    vi.mocked(api.fetchPresets).mockResolvedValue([]);

    renderLibrary();

    expect(screen.getByText("Loading…")).toBeTruthy();

    await waitFor(() => {
      expect(screen.queryByText("Loading…")).toBeNull();
    });

    expect(
      screen.getByText("No saved presets. Save a crew from the Workspace."),
    ).toBeTruthy();
  });

  it("lists presets and navigates to workspace with preset state", async () => {
    vi.mocked(api.fetchPresets).mockResolvedValue([
      {
        id: "a1",
        name: "Fleet",
        ship: "enterprise",
        scenario: "hostile-1",
        schema_version: 2,
      },
    ]);
    vi.mocked(api.fetchPreset).mockResolvedValue(presetPayload);

    const { router } = renderLibrary();

    await waitFor(() => expect(screen.queryByText("Loading…")).toBeNull());

    expect(screen.getByText("Fleet")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Load" }));

    await waitFor(() => {
      expect(api.fetchPreset).toHaveBeenCalledWith("a1", "prof1");
    });

    await waitFor(() => {
      expect(router.state.location.pathname).toBe("/");
    });

    expect(router.state.location.state).toEqual({ preset: presetPayload });
  });

  it("can find a preset by its target name or the original ID", async () => {
    vi.mocked(api.fetchPresets).mockResolvedValue([
      { ...presetPayload, scenario: "812" },
    ]);
    vi.mocked(api.fetchHostiles).mockResolvedValue([
      {
        id: "812",
        hostile_name: "Borg Cube",
        level: 32,
        ship_class: "interceptor",
      },
    ]);
    renderLibrary();
    await screen.findByText("Lvl 32 · Borg Cube");
    const search = screen.getByRole("searchbox");
    fireEvent.change(search, { target: { value: "borg" } });
    expect(screen.getByText("Loaded")).toBeTruthy();
    fireEvent.change(search, { target: { value: "812" } });
    expect(screen.getByText("Loaded")).toBeTruthy();
    fireEvent.change(search, { target: { value: "XYZ" } });
    expect(screen.queryByText("Loaded")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(screen.getByText("Loaded")).toBeTruthy();
  });

  it("ignores a preset that finishes opening after switching profiles", async () => {
    localStorage.setItem("kobayashi_active_profile", "prof1");
    vi.mocked(api.fetchPresets).mockImplementation(async (id) =>
      id === "prof2" ? [] : [presetPayload],
    );
    let finish!: (preset: Preset) => void;
    vi.mocked(api.fetchPreset).mockImplementation(
      () =>
        new Promise<Preset>((resolve) => {
          finish = resolve;
        }),
    );
    const { router } = renderLibrary();
    await waitFor(() => expect(api.fetchPresets).toHaveBeenCalledWith("prof1"));
    fireEvent.click(await screen.findByRole("button", { name: "Load" }));
    fireEvent.click(screen.getByRole("button", { name: "Switch profile" }));
    expect(await screen.findByText(/No saved presets/)).toBeTruthy();
    expect(screen.queryByText("Loaded")).toBeNull();
    await act(async () => finish(presetPayload));
    expect(router.state.location.pathname).toBe("/results");
  });

  it("shows API error when fetchPresets fails", async () => {
    vi.mocked(api.fetchPresets).mockRejectedValue(new Error("network down"));

    renderLibrary();

    await waitFor(() => {
      expect(screen.getByText(/network down/)).toBeTruthy();
    });
  });
});
