import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider } from "../contexts/ProfileContext";
import { WorkspaceModeProvider } from "../contexts/WorkspaceModeContext";
import type { CrewState } from "../lib/types";
import { defaultOptimizerSettings } from "../lib/useOptimizerSettings";
import CrewBuilder from "./CrewBuilder";

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return {
    ...actual,
    fetchOfficers: vi.fn(),
    fetchProfiles: vi.fn(),
  };
});

import * as api from "../lib/api";

const emptyCrew: CrewState = {
  captain: null,
  bridge: [null, null],
  belowDeck: [null, null, null],
};

describe("CrewBuilder", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    vi.mocked(api.fetchProfiles).mockResolvedValue({
      profiles: [{ id: "p1", name: "Test", sync_token: "t" }],
      default_id: "p1",
    });
  });

  function renderBuilder(guided = false) {
    return render(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <CrewBuilder
            guided={guided}
            belowDecksSlots={2}
            crew={emptyCrew}
            onCrewChange={vi.fn()}
            officerOptions={[
              { id: "kirk", name: "Kirk" },
              { id: "spock", name: "Spock" },
            ]}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );
  }

  it("swaps a bridge officer with the captain and leaves pins alone", () => {
    const change = vi.fn(),
      settings = vi.fn();
    const crew: CrewState = {
      ...emptyCrew,
      captain: "picard",
      bridge: ["data", "troi"],
    };
    render(
      <CrewBuilder
        belowDecksSlots={0}
        crew={crew}
        onCrewChange={change}
        constraints={{
          ...defaultOptimizerSettings(),
          optimizeCaptainMust: "Picard",
        }}
        onConstraintsChange={settings}
        officerOptions={[
          { id: "picard", name: "Picard" },
          { id: "data", name: "Data" },
          { id: "troi", name: "Troi" },
        ]}
      />,
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Make captain · Data" }),
    );
    expect(change).toHaveBeenCalledWith({
      ...crew,
      captain: "data",
      bridge: ["picard", "troi"],
    });
    fireEvent.click(screen.getByRole("button", { name: "Clear Bridge 2" }));
    expect(change).toHaveBeenLastCalledWith({
      ...crew,
      bridge: ["data", null],
    });
    expect(settings).not.toHaveBeenCalled();
  });

  it("finds names past the old cutoff and prefers exact punctuation-insensitive matches", () => {
    const change = vi.fn();
    const officers = Array.from({ length: 201 }, (_, i) => ({
      id: `o${i}`,
      name: `Officer ${i}`,
    }));
    render(
      <CrewBuilder
        belowDecksSlots={0}
        crew={emptyCrew}
        onCrewChange={change}
        officerOptions={[
          ...officers,
          { id: "alt", name: "Mirror T'Pol" },
          { id: "tpol", name: "T'Pol" },
        ]}
      />,
    );
    const box = screen.getByRole("combobox", { name: "Captain" });
    fireEvent.focus(box);
    expect(screen.queryByRole("option", { name: "Officer 200" })).toBeNull();
    fireEvent.keyDown(box, { key: "ArrowUp" });
    expect(box.getAttribute("aria-activedescendant")).toBe(
      screen.getByRole("option", { name: "T'Pol" }).id,
    );
    expect(screen.getByRole("option", { name: "Officer 200" })).toBeTruthy();
    fireEvent.change(box, { target: { value: "-" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(change).not.toHaveBeenCalled();
    fireEvent.change(box, { target: { value: "tpol" } });
    fireEvent.keyDown(box, { key: "Enter" });
    expect(change).toHaveBeenCalledWith({ ...emptyCrew, captain: "tpol" });
  });

  it("navigates a named seat with the keyboard and cancels without changing it", () => {
    const change = vi.fn();
    render(
      <CrewBuilder
        crew={emptyCrew}
        belowDecksSlots={0}
        onCrewChange={change}
        officerOptions={[
          { id: "kirk", name: "Kirk" },
          { id: "spock", name: "Spock" },
        ]}
      />,
    );
    const captain = screen.getByRole("combobox", { name: "Captain" });
    fireEvent.focus(captain);
    fireEvent.keyDown(captain, { key: "ArrowDown" });
    fireEvent.keyDown(captain, { key: "ArrowDown" });
    expect(captain.getAttribute("aria-activedescendant")).toBe(
      screen.getByRole("option", { name: "Spock" }).id,
    );
    fireEvent.keyDown(captain, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(change).not.toHaveBeenCalled();
    fireEvent.change(captain, { target: { value: "spoc" } });
    fireEvent.keyDown(captain, { key: "Enter" });
    expect(change).toHaveBeenCalledWith({ ...emptyCrew, captain: "spock" });
  });

  it("pins officer names in the existing role constraints and keeps captain alternatives", () => {
    const update = vi.fn();
    const settings = {
      ...defaultOptimizerSettings(),
      optimizeCaptainMust: "Janeway",
      optimizeBridgeMust: "Pike",
    };
    render(
      <CrewBuilder
        crew={{ captain: "k", bridge: ["s", null], belowDeck: ["h"] }}
        belowDecksSlots={1}
        onCrewChange={vi.fn()}
        constraints={settings}
        onConstraintsChange={update}
        officerOptions={[
          { id: "k", name: "Kirk" },
          { id: "s", name: "Spock" },
          { id: "h", name: "Harry Kim" },
        ]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Allow captain Kirk/ }));
    expect(update).toHaveBeenLastCalledWith({
      optimizeCaptainMust: "Janeway, Kirk",
    });
    fireEvent.click(screen.getByRole("button", { name: /Pin Spock/ }));
    expect(update).toHaveBeenLastCalledWith({
      optimizeBridgeMust: "Pike, Spock",
    });
    fireEvent.click(screen.getByRole("button", { name: /Pin Harry Kim/ }));
    expect(update).toHaveBeenLastCalledWith({ optimizeBelowMust: "Harry Kim" });
    fireEvent.click(screen.getByRole("button", { name: /Remove Pike/ }));
    expect(update).toHaveBeenLastCalledWith({ optimizeBridgeMust: "" });
  });

  it("renders captain slot label", () => {
    renderBuilder();
    expect(screen.getByText(/captain/i)).toBeTruthy();
  });

  it("progressively reveals optional below-deck slots in guided mode", () => {
    renderBuilder(true);

    expect(screen.getByText("Choose your bridge crew")).toBeTruthy();
    expect(screen.getAllByRole("combobox")).toHaveLength(3);
    expect(screen.queryByRole("button", { name: "Pin" })).toBeNull();

    fireEvent.click(
      screen.getByRole("button", {
        name: "Add optional below-deck officers (2 slots)",
      }),
    );

    expect(screen.getAllByRole("combobox")).toHaveLength(5);
  });

  it("evaluates eligibility badges across inferred enemy type and additive Wave Defense", () => {
    const eligibility: api.OfficerEligibilityResponse = {
      scenarios: ["solo_armadas", "red_moving_space", "waves"],
      officer_abilities: {
        trelane: { captain: "ab_waves", officer: [] },
        dezoc: { captain: "ab_solo", officer: [] },
      },
      matrix: {
        ab_waves: {
          ability_id: "ab_waves",
          slot: "captain",
          scenarios: {
            solo_armadas: {
              verdict: "does_not_work",
              reason: "Wave Defense only",
            },
            waves: { verdict: "works" },
          },
        },
        ab_solo: {
          ability_id: "ab_solo",
          slot: "captain",
          scenarios: {
            solo_armadas: { verdict: "works" },
            red_moving_space: {
              verdict: "does_not_work",
              reason: "Solo Armadas only",
            },
            waves: { verdict: "does_not_work", reason: "Solo Armadas only" },
          },
        },
      },
    };

    // Without Wave Defense on a Solo Armada: Dezoc works (no warning), Trelane warns.
    const { rerender } = render(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <CrewBuilder
            belowDecksSlots={1}
            crew={{
              captain: "trelane",
              bridge: ["dezoc", null],
              belowDeck: [null],
            }}
            onCrewChange={vi.fn()}
            officerOptions={[
              { id: "trelane", name: "Trelane" },
              { id: "dezoc", name: "Dezoc" },
            ]}
            enemyType=""
            inferredEnemyType="solo_armadas"
            waveDefense={false}
            eligibility={eligibility}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );
    expect(screen.getByText("✕ may not work")).toBeTruthy();

    // Enabling additive Wave Defense lets BOTH Trelane (waves) and Dezoc (solo_armadas) work.
    rerender(
      <ProfileProvider>
        <WorkspaceModeProvider>
          <CrewBuilder
            belowDecksSlots={1}
            crew={{
              captain: "trelane",
              bridge: ["dezoc", null],
              belowDeck: [null],
            }}
            onCrewChange={vi.fn()}
            officerOptions={[
              { id: "trelane", name: "Trelane" },
              { id: "dezoc", name: "Dezoc" },
            ]}
            enemyType=""
            inferredEnemyType="solo_armadas"
            waveDefense={true}
            eligibility={eligibility}
          />
        </WorkspaceModeProvider>
      </ProfileProvider>,
    );
    expect(screen.queryByText("✕ may not work")).toBeNull();
  });
});
