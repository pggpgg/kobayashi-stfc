import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  deleteFleetShip,
  type FleetLoadouts as FleetLoadoutsData,
  fetchFleetLoadouts,
  saveFleetLoadouts,
} from "../lib/api";
import FleetLoadouts from "./FleetLoadouts";

vi.mock("../contexts/ProfileContext", () => ({
  useProfile: () => ({ activeProfileId: "player" }),
}));

vi.mock("../lib/api", () => ({
  fetchFleetLoadouts: vi.fn(),
  saveFleetLoadouts: vi.fn(),
  deleteFleetShip: vi.fn(),
  formatApiError: (error: Error) => error.message,
}));

describe("Fleet Loadouts", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("moves each item to the selected ship and saves both slot edits", async () => {
    const dauntless = "9007199254740993";
    const realta = "9007199254740994";
    const equipped = { forbidden_fid: 1, chaos_fid: 2 };
    const empty = { forbidden_fid: null, chaos_fid: null };
    const initial: FleetLoadoutsData = {
      ships: [
        {
          psid: dauntless,
          ship_id: "uss_dauntless",
          ship_name: "USS Dauntless",
          tier: 6,
          level: 30,
          loadout: equipped,
        },
        {
          psid: realta,
          ship_id: "realta",
          ship_name: "Realta",
          tier: 2,
          level: 5,
          loadout: empty,
        },
      ],
      inventory: [
        { fid: 1, name: "AGIMUS", tier: 3, level: 15, slot: "forbidden" },
        { fid: 2, name: "Thought Maker", tier: 1, level: 5, slot: "chaos" },
      ],
      legacy: empty,
    };
    vi.mocked(fetchFleetLoadouts).mockResolvedValue(initial);
    vi.mocked(saveFleetLoadouts).mockResolvedValue({
      ...initial,
      ships: [
        { ...initial.ships[0], loadout: empty },
        { ...initial.ships[1], loadout: equipped },
      ],
    });
    render(<FleetLoadouts />);
    const realtaFt = await screen.findByRole<HTMLSelectElement>("combobox", {
      name: "Realta Forbidden Tech",
    });
    const realtaCt = screen.getByRole<HTMLSelectElement>("combobox", {
      name: "Realta Chaos Tech",
    });
    expect(realtaFt.querySelector('option[value="2"]')).toBeNull();
    expect(realtaCt.querySelector('option[value="1"]')).toBeNull();
    fireEvent.change(realtaFt, { target: { value: "1" } });
    fireEvent.change(realtaCt, { target: { value: "2" } });
    for (const slot of ["Forbidden Tech", "Chaos Tech"]) {
      expect(
        screen.getByRole<HTMLSelectElement>("combobox", {
          name: `USS Dauntless ${slot}`,
        }).value,
      ).toBe("");
    }
    expect(screen.getByRole("status").textContent).toContain("will move");
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() => {
      expect(saveFleetLoadouts).toHaveBeenCalledWith(
        [
          { psid: realta, slot: "forbidden", fid: 1 },
          { psid: realta, slot: "chaos", fid: 2 },
        ],
        "player",
      );
      expect(screen.getByRole("status").textContent).toBe(
        "Fleet loadouts saved.",
      );
    });
  });

  it("confirms before scrapping a duplicate ship and keeps other unsaved edits", async () => {
    const revT10 = "2744147260836496513";
    const revT3 = "2658624654088160309";
    const empty = { forbidden_fid: null, chaos_fid: null };
    const initial: FleetLoadoutsData = {
      ships: [
        {
          psid: revT10,
          ship_id: "ss_revenant",
          ship_name: "SS REVENANT",
          tier: 10,
          level: 50,
          loadout: empty,
        },
        {
          psid: revT3,
          ship_id: "ss_revenant",
          ship_name: "SS REVENANT",
          tier: 3,
          level: 15,
          loadout: empty,
        },
      ],
      inventory: [
        {
          fid: 10,
          name: "Borg Nanoplating",
          tier: 2,
          level: 10,
          slot: "forbidden",
        },
      ],
      legacy: empty,
    };
    vi.mocked(fetchFleetLoadouts).mockResolvedValue(initial);
    vi.mocked(deleteFleetShip).mockResolvedValue({
      ...initial,
      ships: [initial.ships[0]],
    });

    render(<FleetLoadouts />);
    const scrapOld = await screen.findByRole("button", {
      name: "Scrap SS REVENANT (Tier 3 · Level 15)",
    });

    // Make an unsaved edit on the kept copy and on the old copy before scrapping.
    const t10Select = screen.getByRole<HTMLSelectElement>("combobox", {
      name: "SS REVENANT Forbidden Tech (Tier 10 · Level 50)",
    });
    fireEvent.change(t10Select, { target: { value: "10" } });

    // Clicking Scrap then Cancel does not call deleteFleetShip.
    fireEvent.click(scrapOld);
    fireEvent.click(
      screen.getByRole("button", {
        name: "Cancel scrap SS REVENANT (Tier 3 · Level 15)",
      }),
    );
    expect(deleteFleetShip).not.toHaveBeenCalled();

    // Clicking Scrap then Confirm removes only the old T3 copy.
    fireEvent.click(
      screen.getByRole("button", {
        name: "Scrap SS REVENANT (Tier 3 · Level 15)",
      }),
    );
    fireEvent.click(
      screen.getByRole("button", {
        name: "Confirm scrap SS REVENANT (Tier 3 · Level 15)",
      }),
    );

    await waitFor(() => {
      expect(deleteFleetShip).toHaveBeenCalledWith(revT3, "player");
      expect(
        screen.queryByRole("button", {
          name: /Tier 3 · Level 15/,
        }),
      ).toBeNull();
      expect(screen.getByRole("status").textContent).toBe(
        "Removed SS REVENANT (Tier 3 · Level 15) from this profile.",
      );
    });
    // Unsaved edit on the remaining T10 copy is preserved.
    expect(
      screen.getByRole<HTMLSelectElement>("combobox", {
        name: "SS REVENANT Forbidden Tech",
      }).value,
    ).toBe("10");
  });

  it("reports scrap errors without removing the ship from the table", async () => {
    const revT3 = "2658624654088160309";
    const initial: FleetLoadoutsData = {
      ships: [
        {
          psid: revT3,
          ship_id: "ss_revenant",
          ship_name: "SS REVENANT",
          tier: 3,
          level: 15,
          loadout: { forbidden_fid: null, chaos_fid: null },
        },
      ],
      inventory: [],
      legacy: { forbidden_fid: null, chaos_fid: null },
    };
    vi.mocked(fetchFleetLoadouts).mockResolvedValue(initial);
    vi.mocked(deleteFleetShip).mockRejectedValue(
      new Error("Profile storage error"),
    );

    render(<FleetLoadouts />);
    fireEvent.click(
      await screen.findByRole("button", { name: "Scrap SS REVENANT" }),
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Confirm scrap SS REVENANT" }),
    );

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toBe(
        "Profile storage error",
      );
    });
    expect(screen.getByText("SS REVENANT")).toBeTruthy();
  });
});
