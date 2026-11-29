import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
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
  formatApiError: (error: Error) => error.message,
}));

describe("Fleet Loadouts", () => {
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
});
