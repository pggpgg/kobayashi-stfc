import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HeadroomCell, HeadroomResponse } from "../lib/api";
import { compareHeadroom } from "../lib/api";
import type { LoopBestRecord } from "../lib/loopsWorkspaceStorage";
import { LoopHeadroomPanel } from "./LoopHeadroomPanel";

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return { ...actual, compareHeadroom: vi.fn() };
});

const record: LoopBestRecord = {
  id: "best",
  loopId: "loop",
  targetId: "h41",
  targetName: "Target",
  targetLevel: 41,
  goalId: "no_hits",
  shipId: "mantis",
  shipTier: 5,
  shipLevel: 25,
  crew: { captain: "Khan", bridge: ["A", "B"], belowDecks: ["C"] },
  winRate: 0.9,
  winRateCiLow: 0.88,
  winRateCiHigh: 0.92,
  roundOneKillRate: 0.1,
  roundOneKillRateCiLow: 0.1,
  roundOneKillRateCiHigh: 0.1,
  averageHullRemaining: 0.5,
  averageHullRemainingCiLow: 0.5,
  averageHullRemainingCiHigh: 0.5,
  averageDefenderHullRemaining: 0,
  averageDefenderHullRemainingCiLow: 0,
  averageDefenderHullRemainingCiHigh: 0,
  recordedAt: "2026-11-20T00:00:00Z",
};

const crews = [
  { captain: "Khan", bridge: ["A", "B"], belowDecks: ["C"] },
  { captain: "Pike", bridge: ["D", "E"], belowDecks: ["F"] },
];

const rungs = [
  { id: "h40", level: 40, name: "Actian Instigator" },
  { id: "h41", level: 41, name: "Actian Apex" },
  { id: "h42", level: 42, name: "Actian Apex+" },
];

function cell(low: number): HeadroomCell {
  return {
    trials: 3000,
    win_rate: Math.min(1, low + 0.03),
    win_rate_ci_low: low,
    win_rate_ci_high: Math.min(1, low + 0.06),
    stall_rate: 0,
    loss_rate: 0.1,
    r1_kill_rate: 0.1,
    r1_kill_rate_ci_low: 0.1,
    r1_kill_rate_ci_high: 0.1,
    avg_hull_remaining: 0.5,
    avg_hull_remaining_ci_low: 0.47,
    avg_hull_remaining_ci_high: 0.53,
    avg_defender_hull_remaining: 0,
    avg_defender_hull_remaining_ci_low: 0,
    avg_defender_hull_remaining_ci_high: 0,
  };
}

function response(): HeadroomResponse {
  return {
    status: "ok",
    seed: 0,
    num_sims: 3000,
    rungs: rungs.map((rung) => ({
      hostile: rung.id,
      using_placeholder_combatants: false,
    })),
    crews: [
      {
        input_index: 0,
        captain: "Khan",
        bridge: ["A", "B"],
        below_decks: ["C"],
        // Barely clears the target (41) and nothing above it.
        cells: [cell(0.95), cell(0.72), cell(0.3)],
      },
      {
        input_index: 1,
        captain: "Pike",
        bridge: ["D", "E"],
        below_decks: ["F"],
        cells: [cell(0.97), cell(0.9), cell(0.8)],
      },
    ],
    warnings: ["Placeholder note"],
  } as unknown as HeadroomResponse;
}

function renderPanel(
  overrides: Partial<React.ComponentProps<typeof LoopHeadroomPanel>> = {},
) {
  return render(
    <LoopHeadroomPanel
      profileId="p1"
      goalId="no_hits"
      record={record}
      crews={crews}
      rungs={rungs}
      targetIndex={1}
      {...overrides}
    />,
  );
}

describe("LoopHeadroomPanel", () => {
  beforeEach(() => {
    vi.mocked(compareHeadroom).mockReset();
  });

  it("sends the saved scenario against the target and its neighbors", async () => {
    vi.mocked(compareHeadroom).mockResolvedValue(response());
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    await screen.findByRole("table");

    expect(compareHeadroom).toHaveBeenCalledTimes(1);
    const [body, profileId] = vi.mocked(compareHeadroom).mock.calls[0];
    expect(profileId).toBe("p1");
    expect(body).toMatchObject({
      ship: "mantis",
      ship_tier: 5,
      ship_level: 25,
      hostiles: ["h40", "h41", "h42"],
    });
    expect(body.crews.map((crew) => crew.captain)).toEqual(["Khan", "Pike"]);
  });

  it("shows each crew's rung matrix and how far up it still clears", async () => {
    vi.mocked(compareHeadroom).mockResolvedValue(response());
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    await screen.findByRole("table");

    // The crew that holds three rungs of margin ranks above the one that barely clears.
    const rows = screen.getAllByRole("row").slice(1);
    expect(rows).toHaveLength(2);
    expect(rows[0].textContent).toContain("Pike");
    expect(rows[0].textContent).toContain("Clears up to level 42 (+1 rung)");
    expect(rows[0].textContent).toContain("most margin");
    expect(rows[1].textContent).toContain("Khan");
    expect(rows[1].textContent).toContain("saved best");
    expect(rows[1].textContent).toContain("Clears level 41 only");

    expect(
      screen.getByRole("columnheader", { name: /L41\s*target/ }),
    ).toBeTruthy();
    expect(screen.getByText(/trials per cell/).textContent).toContain(
      "lower 95% bound is at least 70%",
    );
    expect(screen.getByText("Placeholder note")).toBeTruthy();
    // Not colour alone: each cell says whether it cleared.
    expect(screen.getAllByText(/not cleared/).length).toBeGreaterThan(0);
  });

  it("reports a failed request and lets the player retry", async () => {
    vi.mocked(compareHeadroom).mockRejectedValueOnce(new Error("boom"));
    renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("Could not test nearby levels");
    expect(alert.textContent).toContain("boom");

    vi.mocked(compareHeadroom).mockResolvedValueOnce(response());
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    await screen.findByRole("table");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Re-test nearby levels" }),
    ).toBeTruthy();
  });

  it("stays disabled with a reason while a climb holds the CPU permit", () => {
    renderPanel({ disabledReason: "Unavailable while this loop is climbing" });
    const button = screen.getByRole("button", {
      name: "Test nearby levels",
    }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.title).toBe("Unavailable while this loop is climbing");
    fireEvent.click(button);
    expect(compareHeadroom).not.toHaveBeenCalled();
  });

  it("does not offer a test when the rung has no neighbors", () => {
    renderPanel({ rungs: [rungs[1]], targetIndex: 0 });
    const button = screen.getByRole("button", {
      name: "Test nearby levels",
    }) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(button.title).toContain("no neighboring rungs");
  });

  it("aborts the in-flight request when it unmounts", async () => {
    let signal: AbortSignal | undefined;
    vi.mocked(compareHeadroom).mockImplementation((_body, _profile, sig) => {
      signal = sig;
      return new Promise<HeadroomResponse>(() => {});
    });
    const { unmount } = renderPanel();
    fireEvent.click(screen.getByRole("button", { name: "Test nearby levels" }));
    await waitFor(() => expect(signal).toBeDefined());
    expect(signal?.aborted).toBe(false);
    unmount();
    expect(signal?.aborted).toBe(true);
  });
});
