import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CrewRecommendation, SimulateStats } from "../lib/api";
import SimResults from "./SimResults";

/** Minimal valid optimize row for tests (CI bounds bracket the point estimate). */
function crewRec(p: {
  captain: string;
  bridge: string | string[];
  below_decks: string | string[];
  win_rate: number;
  stall_rate: number;
  loss_rate: number;
  avg_hull_remaining: number;
  avg_defender_hull_remaining?: number;
  r1_kill_rate?: number;
}): CrewRecommendation {
  const w = p.win_rate;
  const s = p.stall_rate;
  const l = p.loss_rate;
  const h = p.avg_hull_remaining;
  const dh = p.avg_defender_hull_remaining ?? 0.25;
  const r1 = p.r1_kill_rate ?? 0.05;
  return {
    captain: p.captain,
    bridge: typeof p.bridge === "string" ? [p.bridge] : p.bridge,
    below_decks:
      typeof p.below_decks === "string" ? [p.below_decks] : p.below_decks,
    method_provenance: "exhaustive_mc",
    trials_run: 100,
    win_rate: w,
    win_rate_ci_low: Math.max(0, w - 0.02),
    win_rate_ci_high: Math.min(1, w + 0.02),
    stall_rate: s,
    stall_rate_ci_low: Math.max(0, s - 0.02),
    stall_rate_ci_high: Math.min(1, s + 0.02),
    loss_rate: l,
    loss_rate_ci_low: Math.max(0, l - 0.02),
    loss_rate_ci_high: Math.min(1, l + 0.02),
    r1_kill_rate: r1,
    r1_kill_rate_ci_low: Math.max(0, r1 - 0.02),
    r1_kill_rate_ci_high: Math.min(1, r1 + 0.02),
    avg_hull_remaining: h,
    avg_hull_remaining_ci_low: Math.max(0, h - 0.02),
    avg_hull_remaining_ci_high: Math.min(1, h + 0.02),
    avg_defender_hull_remaining: dh,
    avg_defender_hull_remaining_ci_low: Math.max(0, dh - 0.02),
    avg_defender_hull_remaining_ci_high: Math.min(1, dh + 0.02),
  };
}

const baseProps = {
  simResult: null as SimulateStats | null,
  recommendations: [] as CrewRecommendation[],
  loadingSim: false,
  loadingOptimize: false,
  optimizeProgress: null as number | null,
  optimizeCrewsDone: null as number | null,
  optimizeTotalCrews: null as number | null,
};

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function selectionRows(prefix = "Crew", count = 3) {
  return Array.from({ length: count }, (_, i) =>
    crewRec({
      captain: `${prefix}${i}`,
      bridge: `Bridge${i}`,
      below_decks: `Below${i}`,
      win_rate: 0.9 - i * 0.1,
      stall_rate: 0.05,
      loss_rate: 0.05 + i * 0.1,
      avg_hull_remaining: 0.5,
    }),
  );
}

const compareWorkspace = {
  ship: "realta",
  hostile: "bandit",
  shipTier: 4,
  shipLevel: 20,
  numSims: 10,
  belowDecksSlots: 2,
  profileId: "profile-1",
};

function deferredFetch() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>((done) => {
    resolve = done;
  });
  return {
    promise,
    finish(seed: number, captain: string) {
      resolve(
        new Response(
          JSON.stringify({
            status: "ok",
            seed,
            crews: [
              {
                captain,
                trials: 10,
                wins: 8,
                stalls: 1,
                losses: 1,
                rounds_histogram: [[1, 8]],
                hull_remaining_bins: [1, 7],
              },
            ],
          }),
          { headers: { "Content-Type": "application/json" } },
        ),
      );
    },
    fail(message: string) {
      resolve(new Response(JSON.stringify({ message }), { status: 400 }));
    },
  };
}

describe("SimResults result ownership regressions", () => {
  it("#333 clears selection before rendering fewer replacement rows", () => {
    const { rerender } = render(
      <SimResults {...baseProps} recommendations={selectionRows()} />,
    );
    const boxes = screen.getAllByRole("checkbox");
    fireEvent.click(boxes[1]);
    fireEvent.click(boxes[2]);
    expect(screen.getByText("Compare (delta)")).toBeTruthy();
    rerender(
      <SimResults {...baseProps} recommendations={selectionRows("New", 1)} />,
    );
    expect(screen.queryByText("Compare (delta)")).toBeNull();
    expect((screen.getByRole("checkbox") as HTMLInputElement).checked).toBe(
      false,
    );
  });

  it("#333 does not transfer selected positions to different crews in a same-sized run", () => {
    const { rerender } = render(
      <SimResults {...baseProps} recommendations={selectionRows()} />,
    );
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    fireEvent.click(screen.getAllByRole("checkbox")[1]);
    rerender(
      <SimResults {...baseProps} recommendations={selectionRows("New")} />,
    );
    expect(screen.queryByText("Compare (delta)")).toBeNull();
    expect(
      screen
        .getAllByRole("checkbox")
        .every((box) => !(box as HTMLInputElement).checked),
    ).toBe(true);
  });

  it("#333 does not restore old selections when a prior result set is shown again", () => {
    const original = selectionRows();
    const { rerender } = render(
      <SimResults {...baseProps} recommendations={original} />,
    );
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    fireEvent.click(screen.getAllByRole("checkbox")[1]);
    rerender(
      <SimResults {...baseProps} recommendations={selectionRows("New")} />,
    );
    rerender(<SimResults {...baseProps} recommendations={original} />);
    expect(screen.queryByText("Compare (delta)")).toBeNull();
  });

  it("#363 ignores a late comparison after the scenario changes", async () => {
    const pending = deferredFetch();
    vi.stubGlobal("fetch", vi.fn().mockReturnValue(pending.promise));
    const recommendations = selectionRows();
    const { rerender } = render(
      <SimResults
        {...baseProps}
        recommendations={recommendations}
        compareWorkspace={compareWorkspace}
      />,
    );
    fireEvent.click(screen.getAllByRole("checkbox")[0]);
    fireEvent.click(screen.getAllByRole("checkbox")[1]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    rerender(
      <SimResults
        {...baseProps}
        recommendations={recommendations}
        compareWorkspace={{ ...compareWorkspace, hostile: "new-hostile" }}
      />,
    );
    await act(async () => pending.finish(123, "Old scenario"));
    expect(screen.queryByText("Distribution comparison")).toBeNull();
    expect(screen.queryByText("seed=123")).toBeNull();
  });

  it("#363 ignores a late comparison after the selected crews change", async () => {
    const pending = deferredFetch();
    const fetchMock = vi.fn().mockReturnValue(pending.promise);
    vi.stubGlobal("fetch", fetchMock);
    render(
      <SimResults
        {...baseProps}
        recommendations={selectionRows()}
        compareWorkspace={compareWorkspace}
      />,
    );
    const boxes = screen.getAllByRole("checkbox");
    fireEvent.click(boxes[0]);
    fireEvent.click(boxes[1]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(
      JSON.parse(fetchMock.mock.calls[0][1].body).crews.map(
        (c: { captain: string }) => c.captain,
      ),
    ).toEqual(["Crew0", "Crew1"]);
    fireEvent.click(boxes[0]);
    fireEvent.click(boxes[2]);
    await act(async () => pending.finish(123, "Old comparison"));
    expect(screen.queryByText("Distribution comparison")).toBeNull();
    expect(screen.queryByText("seed=123")).toBeNull();
  });

  it("#363 keeps a newer compare response when an older request finishes later", async () => {
    const first = deferredFetch(),
      second = deferredFetch();
    const fetchMock = vi
      .fn()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    vi.stubGlobal("fetch", fetchMock);
    render(
      <SimResults
        {...baseProps}
        recommendations={selectionRows()}
        compareWorkspace={compareWorkspace}
      />,
    );
    const boxes = screen.getAllByRole("checkbox");
    fireEvent.click(boxes[0]);
    fireEvent.click(boxes[1]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    fireEvent.click(boxes[1]);
    fireEvent.click(boxes[2]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    expect(fetchMock).toHaveBeenCalledTimes(2);
    await act(async () => second.finish(222, "New comparison"));
    expect(screen.getByText("seed=222")).toBeTruthy();
    await act(async () => first.finish(111, "Old comparison"));
    expect(screen.getByText("seed=222")).toBeTruthy();
    expect(screen.queryByText("seed=111")).toBeNull();
  });

  it("#363 ignores an older failure while the current comparison is still loading", async () => {
    const first = deferredFetch(),
      second = deferredFetch();
    const fetchMock = vi
      .fn()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    vi.stubGlobal("fetch", fetchMock);
    render(
      <SimResults
        {...baseProps}
        recommendations={selectionRows()}
        compareWorkspace={compareWorkspace}
      />,
    );
    const boxes = screen.getAllByRole("checkbox");
    fireEvent.click(boxes[0]);
    fireEvent.click(boxes[1]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    fireEvent.click(boxes[1]);
    fireEvent.click(boxes[2]);
    fireEvent.click(
      screen.getByRole("button", { name: "Compare distributions (MC)" }),
    );
    await act(async () => first.fail("outdated comparison failed"));
    expect(screen.queryByText("outdated comparison failed")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Running compare…" }),
    ).toBeTruthy();
    await act(async () => second.finish(222, "Current comparison"));
    expect(screen.getByText("seed=222")).toBeTruthy();
  });
});

describe("SimResults", () => {
  it("keeps selection and loads the original crew after sorting in card view", () => {
    const load = vi.fn();
    const first = crewRec({
      captain: "Data",
      bridge: ["Troi", "Riker"],
      below_decks: ["Crusher"],
      win_rate: 0.7,
      stall_rate: 0,
      loss_rate: 0.3,
      avg_hull_remaining: 0.6,
    });
    const second = crewRec({
      captain: "Janeway",
      bridge: ["Kim", "Chakotay"],
      below_decks: ["Paris"],
      win_rate: 0.85,
      stall_rate: 0,
      loss_rate: 0.15,
      avg_hull_remaining: 0.8,
    });
    render(
      <SimResults
        {...baseProps}
        recommendations={[first, second]}
        onLoadCrew={load}
      />,
    );
    fireEvent.click(screen.getByRole("checkbox", { name: "Select row 1" }));
    fireEvent.click(screen.getByRole("button", { name: "Cards" }));
    fireEvent.click(screen.getByRole("button", { name: "Win %" }));
    fireEvent.click(
      screen.getByRole("button", { name: "Load crew 2 with Janeway" }),
    );
    expect(load).toHaveBeenCalledWith({
      captain: "Janeway",
      bridge: ["Kim", "Chakotay"],
      below_decks: ["Paris"],
    });
    fireEvent.click(screen.getByRole("button", { name: "Table" }));
    expect(
      screen.getByRole("checkbox", { name: "Select row 1" }),
    ).toHaveProperty("checked", true);
    expect(
      screen.getByRole("checkbox", { name: "Select row 2" }),
    ).toHaveProperty("checked", false);
  });

  it("distinguishes an empty completed search from a fresh workspace", () => {
    const { rerender } = render(<SimResults {...baseProps} />);
    expect(screen.getByText(/Choose a captain and select/)).toBeTruthy();
    rerender(<SimResults {...baseProps} optimizeObjective="balanced" />);
    expect(screen.getByText(/No crews matched this search/)).toBeTruthy();
    expect(screen.queryByText(/Choose a captain and select/)).toBeNull();
  });

  it("renders empty state message when no results", () => {
    render(<SimResults {...baseProps} />);
    expect(screen.getByText(/Choose a captain and select/)).toBeTruthy();
  });

  it("shows API warnings and unresolved officers above results", () => {
    render(
      <SimResults
        {...baseProps}
        warnings={[
          "Ship data fell back to placeholder stats.",
          "Officer(s) with no LCARS combat definition contributed no effects: Mystery Officer",
        ]}
        unresolvedOfficers={["Mystery Officer"]}
      />,
    );

    expect(screen.getByText("Review these results")).toBeTruthy();
    expect(
      screen.getByText(
        "Unresolved officers contributed no combat effects: Mystery Officer.",
      ),
    ).toBeTruthy();
    expect(
      screen.getByText("Ship data fell back to placeholder stats."),
    ).toBeTruthy();
    expect(screen.getAllByText(/Mystery Officer/)).toHaveLength(1);
  });

  it('shows "Running..." when loadingSim is true', () => {
    render(<SimResults {...baseProps} loadingSim={true} />);
    expect(screen.getByText("Running\u2026")).toBeTruthy();
  });

  it("shows optimization progress bar when loadingOptimize", () => {
    render(
      <SimResults
        {...baseProps}
        loadingOptimize={true}
        optimizeProgress={45}
        optimizeCrewsDone={90}
        optimizeTotalCrews={200}
      />,
    );
    expect(screen.getByText(/90 \/ 200 units/)).toBeTruthy();
    expect(screen.getByText(/45%/)).toBeTruthy();
  });

  it("keeps time during a long search and distinguishes the live bridge preview", () => {
    vi.useFakeTimers();
    try {
      const cancel = vi.fn();
      const submittedAt = Date.now() - 3599000;
      const { unmount, rerender } = render(
        <SimResults
          {...baseProps}
          loadingOptimize
          optimizeSubmittedAt={submittedAt}
          onCancelOptimize={cancel}
        />,
      );
      expect(screen.getByRole("progressbar").hasAttribute("value")).toBe(false);
      expect(screen.getByRole("timer").textContent).toContain(
        "59m 59s elapsed",
      );
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(screen.getByRole("timer").textContent).toContain("1h 0m elapsed");
      rerender(
        <SimResults
          {...baseProps}
          loadingOptimize
          optimizeSubmittedAt={submittedAt}
          optimizeProgress={42}
          optimizeEtaSeconds={307}
          optimizePhase="tiered_scout"
          optimizeThroughput={18.42}
          optimizePreview={selectionRows("Archer", 1)}
          onCancelOptimize={cancel}
        />,
      );
      expect(screen.getByRole("progressbar").getAttribute("value")).toBe("42");
      expect(screen.getByText("About 5m 7s left")).toBeTruthy();
      expect(screen.getByText("18.4 crews/s")).toBeTruthy();
      expect(screen.getByText("Bridge0")).toBeTruthy();
      expect(screen.getByText("90.0%")).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "Cancel search" }));
      expect(cancel).toHaveBeenCalledTimes(1);
      unmount();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("labels the portfolio race estimate as one round", () => {
    render(
      <SimResults
        {...baseProps}
        loadingOptimize
        optimizePhase="portfolio_race_refine"
        optimizeTotalCrews={80}
        optimizeCrewsDone={20}
        optimizeEtaSeconds={61}
      />,
    );
    expect(screen.getByText("Portfolio refinement")).toBeTruthy();
    expect(screen.getByText("20 / 80 crews")).toBeTruthy();
    expect(screen.getByText("About 1m 1s left in this round")).toBeTruthy();
  });

  it("does not describe generations as crews", () => {
    render(
      <SimResults
        {...baseProps}
        loadingOptimize
        optimizePhase="genetic"
        optimizeTotalCrews={20}
        optimizeCrewsDone={5}
        optimizeThroughput={2}
      />,
    );
    expect(screen.getByText("5 / 20 generations")).toBeTruthy();
    expect(screen.queryByText(/crews\/s/)).toBeNull();
  });

  it("displays sim result stats", () => {
    const simResult: SimulateStats = {
      win_rate: 0.85,
      stall_rate: 0.1,
      loss_rate: 0.05,
      avg_hull_remaining: 0.42,
      avg_defender_hull_remaining: 0.18,
      n: 5000,
    };
    render(<SimResults {...baseProps} simResult={simResult} />);
    for (const [label, value] of [
      ["Win rate", "85.00%"],
      ["Stall rate", "10.00%"],
      ["Loss rate", "5.00%"],
      ["Your average hull left", "42.00%"],
      ["Enemy average hull left", "18.00%"],
    ]) {
      expect(screen.getByText(label).nextElementSibling?.textContent).toBe(
        value,
      );
    }
    expect(screen.getByText(/count as zero/)).toBeTruthy();
    expect(screen.getByText(`${(5000).toLocaleString()} fights`)).toBeTruthy();
    expect(
      screen.queryByRole("link", { name: "Download request JSON" }),
    ).toBeNull();
  });

  it("displays 95% CI when present", () => {
    const simResult: SimulateStats = {
      win_rate: 0.85,
      stall_rate: 0.1,
      loss_rate: 0.05,
      avg_hull_remaining: 0.42,
      avg_defender_hull_remaining: 0.2,
      n: 5000,
      win_rate_95_ci: [0.83, 0.87],
    };
    render(<SimResults {...baseProps} simResult={simResult} />);
    expect(screen.getByText("83.00% – 87.00%")).toBeTruthy();
  });

  it("renders recommendation rows with array bridge/below_decks (API shape) as comma-separated", () => {
    const recs: CrewRecommendation[] = [
      crewRec({
        captain: "Janeway",
        bridge: ["Ent-E Data", "Tuvok"],
        below_decks: ["Seven", "Neelix", "Chakotay"],
        win_rate: 0.88,
        stall_rate: 0.06,
        loss_rate: 0.06,
        avg_hull_remaining: 0.5,
      }),
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("Janeway")).toBeTruthy();
    expect(screen.getByText("Ent-E Data, Tuvok")).toBeTruthy();
    expect(screen.getByText("Seven, Neelix, Chakotay")).toBeTruthy();
  });

  it("renders full long below-decks lists in table cells so wide viewports do not middle-truncate names", () => {
    const belowDecks = [
      "Black Ops Chapel",
      "Dezoc",
      "Odo",
      "PIC Hugh",
      "Beckett Mariner",
      "SNW Pelia",
      "SNW Hemmer",
    ];
    const recs: CrewRecommendation[] = [
      crewRec({
        captain: "Harcourt Fenton Mudd",
        bridge: ["Chen", "Mara"],
        below_decks: belowDecks,
        win_rate: 0.99,
        stall_rate: 0,
        loss_rate: 0.01,
        avg_hull_remaining: 0.94,
      }),
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText(belowDecks.join(", "))).toBeTruthy();
  });

  it("renders method provenance when optimize rows include it", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Janeway",
          bridge: ["Ent-E Data", "Tuvok"],
          below_decks: ["Seven"],
          win_rate: 0.88,
          stall_rate: 0.06,
          loss_rate: 0.06,
          avg_hull_remaining: 0.5,
        }),
        method_provenance: "tiered_confirmed",
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("Method")).toBeTruthy();
    expect(screen.getByText("Tiered")).toBeTruthy();
  });

  it("labels a refined row with its neighborhood and measured gain", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Janeway",
          bridge: ["Ent-E Data", "Tuvok"],
          below_decks: ["Seven"],
          win_rate: 0.91,
          stall_rate: 0.05,
          loss_rate: 0.04,
          avg_hull_remaining: 0.55,
        }),
        method_provenance: "local_swap",
        refinement: {
          kind: "local_swap",
          source_captain: "Janeway",
          source_bridge: ["Ent-E Data", "Kim"],
          source_below_decks: ["Seven"],
          changed_slots: [
            { slot: "bridge", index: 1, from: "Kim", to: "Tuvok" },
          ],
          baseline_score: 0.72,
          refined_score: 0.765,
          gain: 0.045,
        },
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    // The raw label `local_swap` would be meaningless in the table.
    expect(screen.getByText("Seat swap")).toBeTruthy();
    expect(screen.getByText("+4.5")).toBeTruthy();
    // Which officer moved lives in the tooltip so the cell stays narrow.
    expect(screen.getByTitle(/Bridge 2: Kim → Tuvok/)).toBeTruthy();
  });

  it("badges recommendation views and keeps the reason in the tooltip", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Kirk",
          bridge: ["Spock"],
          below_decks: ["Scotty"],
          win_rate: 0.9,
          stall_rate: 0.05,
          loss_rate: 0.05,
          avg_hull_remaining: 0.3,
        }),
        pareto_tags: ["pareto_optimal"],
        recommendation_reason: "No other crew is at least as good everywhere.",
      },
      {
        ...crewRec({
          captain: "Picard",
          bridge: ["Riker"],
          below_decks: ["Worf"],
          win_rate: 0.87,
          stall_rate: 0.12,
          loss_rate: 0.01,
          avg_hull_remaining: 0.8,
        }),
        pareto_tags: ["pareto_optimal", "safest"],
        recommendation_reason:
          "Lowest loss rate at 1.0%, keeping 80.0% hull on average.",
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("Why")).toBeTruthy();
    // A named view says more than front membership, so it replaces the generic badge.
    expect(screen.getByText("Safest")).toBeTruthy();
    expect(screen.getByText("Pareto")).toBeTruthy();
    expect(screen.getByTitle(/Lowest loss rate at 1\.0%/)).toBeTruthy();
  });

  it("omits the Why column when no row carries a recommendation tag", () => {
    const recs: CrewRecommendation[] = [
      crewRec({
        captain: "Kirk",
        bridge: ["Spock"],
        below_decks: ["Scotty"],
        win_rate: 0.9,
        stall_rate: 0.05,
        loss_rate: 0.05,
        avg_hull_remaining: 0.3,
      }),
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.queryByText("Why")).toBeNull();
  });

  it("shows a trials column only when rows differ in confirmation depth", () => {
    const shallow = {
      ...crewRec({
        captain: "Kirk",
        bridge: ["Spock"],
        below_decks: ["Scotty"],
        win_rate: 0.8,
        stall_rate: 0.1,
        loss_rate: 0.1,
        avg_hull_remaining: 0.4,
      }),
      trials_run: 60,
    };
    const deep = {
      ...crewRec({
        captain: "Picard",
        bridge: ["Riker"],
        below_decks: ["Worf"],
        win_rate: 0.85,
        stall_rate: 0.1,
        loss_rate: 0.05,
        avg_hull_remaining: 0.45,
      }),
      trials_run: 4000,
    };

    const uniform = render(
      <SimResults
        {...baseProps}
        recommendations={[shallow, { ...deep, trials_run: 60 }]}
      />,
    );
    expect(screen.queryByText("Trials")).toBeNull();
    uniform.unmount();

    render(<SimResults {...baseProps} recommendations={[shallow, deep]} />);
    expect(screen.getByText("Trials")).toBeTruthy();
    expect(screen.getByText("60")).toBeTruthy();
    expect(screen.getByText("4k")).toBeTruthy();
  });

  it("renders recommendation rows", () => {
    const recs: CrewRecommendation[] = [
      crewRec({
        captain: "Kirk",
        bridge: "Spock, Uhura",
        below_decks: "Scotty, McCoy, Sulu",
        win_rate: 0.95,
        stall_rate: 0.03,
        loss_rate: 0.02,
        avg_hull_remaining: 0.6,
      }),
      crewRec({
        captain: "Picard",
        bridge: "Riker, Data",
        below_decks: "Worf, Crusher, LaForge",
        win_rate: 0.9,
        stall_rate: 0.05,
        loss_rate: 0.05,
        avg_hull_remaining: 0.55,
      }),
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("Kirk")).toBeTruthy();
    expect(screen.getByText("Picard")).toBeTruthy();
    expect(screen.getByText("Spock, Uhura")).toBeTruthy();
    expect(screen.getByText(/Select 2\u20135 rows to compare/)).toBeTruthy();
  });

  it("shows compare section when 2+ rows selected", () => {
    const recs: CrewRecommendation[] = [
      crewRec({
        captain: "Kirk",
        bridge: "Spock, Uhura",
        below_decks: "Scotty, McCoy, Sulu",
        win_rate: 0.95,
        stall_rate: 0.03,
        loss_rate: 0.02,
        avg_hull_remaining: 0.6,
      }),
      crewRec({
        captain: "Picard",
        bridge: "Riker, Data",
        below_decks: "Worf, Crusher, LaForge",
        win_rate: 0.9,
        stall_rate: 0.05,
        loss_rate: 0.05,
        avg_hull_remaining: 0.55,
      }),
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);

    // Select both rows
    const checkboxes = screen.getAllByRole("checkbox");
    fireEvent.click(checkboxes[0]);
    fireEvent.click(checkboxes[1]);

    expect(screen.getByText("Compare (delta)")).toBeTruthy();
  });

  it("shows chain grind column headers when recommendations include chain", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Kirk",
          bridge: "Spock",
          below_decks: "McCoy",
          win_rate: 0.4,
          stall_rate: 0.1,
          loss_rate: 0.5,
          avg_hull_remaining: 0.7,
        }),
        chain: {
          kills_target: 4,
          secondary_objective: "min_hull_damage",
          primary_success_rate: 0.4,
          primary_ci_low: 0.35,
          primary_ci_high: 0.45,
          secondary_mean_given_primary: 0.7,
          secondary_ci_low: 0.65,
          secondary_ci_high: 0.75,
          n_primary_successes: 100,
        },
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("P(4-kill)")).toBeTruthy();
    expect(screen.getByText("Hull %*|hit")).toBeTruthy();
  });

  it("#415 renders expected farming resource column alongside P(N-kill) and ending hull", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Jonathan Archer",
          bridge: ["Spock", "Bones"],
          below_decks: ["Ent-E Data"],
          win_rate: 1.0,
          stall_rate: 0.0,
          loss_rate: 0.0,
          avg_hull_remaining: 0.82,
        }),
        chain: {
          kills_target: 4,
          secondary_objective: "max_expected_loot",
          primary_success_rate: 1.0,
          primary_ci_low: 0.99,
          primary_ci_high: 1.0,
          secondary_mean_given_primary: 4_141_806,
          secondary_ci_low: 4_141_806,
          secondary_ci_high: 4_141_806,
          n_primary_successes: 100,
          ending_hull_mean_given_primary: 0.82,
          loot: {
            resource_id: 103783761,
            resource_name: "Tech Module",
            expected_loot_mean: 4_141_806,
            expected_loot_ci_low: 4_141_806,
            expected_loot_ci_high: 4_141_806,
            base_drop_per_kill: 1_108_523.5,
            loot_multiplier: 4.0,
            cargo_capacity: 4_240_000,
            cargo_capped: true,
            loot_sources: [
              "Reliant Payoff (+600% Hijacked Splicers)",
              "Jonathan Archer (+300% loot)",
            ],
          },
        },
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("P(4-kill)")).toBeTruthy();
    expect(screen.getByText("Expected Tech Module")).toBeTruthy();
    expect(screen.getByText("Hull %*|hit")).toBeTruthy();
    expect(screen.getByText(/4\.14M/)).toBeTruthy();
    expect(screen.getByText("(full)")).toBeTruthy();
    const tooltipCell = screen.getByTitle(/Cargo capacity: 4,240,000/);
    expect(tooltipCell.getAttribute("title")).toContain(
      "Reliant Payoff (+600% Hijacked Splicers)",
    );
    expect(tooltipCell.getAttribute("title")).not.toContain("Officer bonuses:");
  });

  it("limits selection to 5 rows", () => {
    const recs: CrewRecommendation[] = Array.from({ length: 7 }, (_, i) =>
      crewRec({
        captain: `Cap${i}`,
        bridge: `B${i}`,
        below_decks: `BD${i}`,
        win_rate: 0.9 - i * 0.05,
        stall_rate: 0.05,
        loss_rate: 0.05,
        avg_hull_remaining: 0.5,
      }),
    );
    render(<SimResults {...baseProps} recommendations={recs} />);

    const checkboxes = screen.getAllByRole("checkbox");
    // Select first 5
    for (let i = 0; i < 5; i++) {
      fireEvent.click(checkboxes[i]);
    }
    // 6th click should not add (cap at 5)
    fireEvent.click(checkboxes[5]);
    // The 6th checkbox should not be checked
    expect((checkboxes[5] as HTMLInputElement).checked).toBe(false);
  });

  it("reports enemy hull removed with the interval endpoints reversed", () => {
    const row = crewRec({
      captain: "Kirk",
      bridge: ["Spock", "McCoy"],
      below_decks: [],
      win_rate: 0.12,
      stall_rate: 0,
      loss_rate: 0.88,
      avg_hull_remaining: 0.04,
      avg_defender_hull_remaining: 0.25,
    });
    render(
      <SimResults
        {...baseProps}
        recommendations={[row]}
        optimizeObjective="damage_dealt"
      />,
    );
    expect(screen.getByText(/Optimized for enemy hull removed/)).toBeTruthy();
    expect(screen.getByText("Enemy hull removed %")).toBeTruthy();
    expect(screen.getByText("75.00 (73.0–77.0)")).toBeTruthy();
  });

  it("linear eval mode shows expected hull damage column only", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Kirk",
          bridge: ["Spock", "McCoy"],
          below_decks: ["Scotty", "Sulu", "Uhura"],
          win_rate: 0,
          stall_rate: 0,
          loss_rate: 0,
          avg_hull_remaining: 0,
        }),
        expected_hull_damage: 125_000,
      },
    ];
    render(
      <SimResults
        {...baseProps}
        recommendations={recs}
        optimizeEffectiveStrategy="linear_eval"
      />,
    );
    expect(screen.getByText("Expected hull damage")).toBeTruthy();
    expect(screen.queryByText("Win %")).toBeNull();
    expect(screen.getByText("125,000")).toBeTruthy();
    expect(
      screen.getByText(/Approximate ranking by expected hull damage/i),
    ).toBeTruthy();
  });

  it("renders fidelity grade badge and multi-method provenance tooltip when present", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Kirk",
          bridge: ["Spock", "McCoy"],
          below_decks: ["Uhura"],
          win_rate: 0.94,
          stall_rate: 0.0,
          loss_rate: 0.06,
          avg_hull_remaining: 0.72,
        }),
        method_provenance: "beam_diversity",
        trials_run: 1000,
        proposing_methods: ["beam_diversity", "qd_archive"],
        evidence_level: "confirmed",
        qd_cell: "tos|fast|high_hull",
        fidelity: {
          implemented: 4,
          partial: 1,
          ignored: 0,
          total_combat_effects: 5,
          coverage_pct: 90,
          grade: "A",
          caveats: ["Spock (bridge): partial (proxy)"],
        },
      },
    ];
    render(<SimResults {...baseProps} recommendations={recs} />);
    expect(screen.getByText("Fidelity")).toBeTruthy();
    const badge = screen.getByText("A 90%");
    expect(badge).toBeTruthy();
    const methodCell = screen.getByText("Beam").closest("td");
    expect(methodCell?.getAttribute("title")).toContain(
      "Archive cell: tos|fast|high_hull",
    );
    expect(methodCell?.getAttribute("title")).toContain("Beam, Archive");
  });

  it("marks rows certified as a local optimum by deep search", () => {
    const certified = {
      ...crewRec({
        captain: "Kirk",
        bridge: ["Spock", "McCoy"],
        below_decks: ["Uhura"],
        win_rate: 0.9,
        stall_rate: 0,
        loss_rate: 0.1,
        avg_hull_remaining: 0.7,
      }),
      method_provenance: "deep_polish",
      proposing_methods: ["deep_polish"],
      local_optimum_certified: true,
    } satisfies CrewRecommendation;
    const other = {
      ...certified,
      captain: "Picard",
      local_optimum_certified: false,
    } satisfies CrewRecommendation;
    render(<SimResults {...baseProps} recommendations={[certified, other]} />);
    const marks = screen.getAllByText("✓ local optimum");
    expect(marks).toHaveLength(1);
    expect(marks[0].getAttribute("title")).toBe(
      "No tested single or paired swap beat this crew",
    );
  });

  it("supports portfolio archive exploration, lane filtering, and one-click diverse side-by-side comparison", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Kirk",
          bridge: ["Spock", "McCoy"],
          below_decks: ["Uhura", "Scotty"],
          win_rate: 0.96,
          stall_rate: 0.01,
          loss_rate: 0.03,
          avg_hull_remaining: 0.78,
        }),
        method_provenance: "beam_diversity",
        proposing_methods: ["beam_diversity", "qd_archive"],
        evidence_level: "deep_confirmed",
        trials_run: 5000,
        qd_cell: "tos|fast|high_hull",
        pareto_tags: ["pareto_optimal", "fastest_farming"],
        fidelity: {
          implemented: 5,
          partial: 0,
          ignored: 0,
          total_combat_effects: 5,
          coverage_pct: 100,
          grade: "A",
        },
      },
      {
        ...crewRec({
          captain: "TOS Kirk",
          bridge: ["Spock", "Uhura"],
          below_decks: ["Scotty", "Sulu"],
          win_rate: 0.94,
          stall_rate: 0.02,
          loss_rate: 0.04,
          avg_hull_remaining: 0.75,
        }),
        method_provenance: "portfolio_neighbor",
        proposing_methods: ["portfolio_neighbor"],
        evidence_level: "deep_confirmed",
        trials_run: 5000,
        qd_cell: "tos|fast|high_hull",
        fidelity: {
          implemented: 5,
          partial: 0,
          ignored: 0,
          total_combat_effects: 5,
          coverage_pct: 100,
          grade: "A",
        },
      },
      {
        ...crewRec({
          captain: "Picard",
          bridge: ["Spock", "Data"],
          below_decks: ["Uhura", "Worf"],
          win_rate: 0.92,
          stall_rate: 0.06,
          loss_rate: 0.02,
          avg_hull_remaining: 0.85,
        }),
        method_provenance: "random_stratified",
        proposing_methods: ["random_stratified", "qd_archive"],
        evidence_level: "confirmed",
        trials_run: 5000,
        qd_cell: "tng|medium|high_hull",
        pareto_tags: ["safest"],
        uncertainty_reason: "1 active combat effect(s) ignored or unmodeled",
        fidelity: {
          implemented: 3,
          partial: 0,
          ignored: 1,
          total_combat_effects: 4,
          coverage_pct: 75,
          grade: "C",
          caveats: ["Data: 1 ignored effect"],
        },
      },
    ];

    render(<SimResults {...baseProps} recommendations={recs} />);

    // Insights bar summarizes archetypes, cells, and fidelity counts.
    expect(screen.getByText("Portfolio insights")).toBeTruthy();
    expect(screen.getByText(/2 archetypes · 2 archive cells/)).toBeTruthy();

    // Open archive explorer and filter to the TNG cell.
    fireEvent.click(
      screen.getByRole("button", { name: /Explore archive \(2 cells\)/i }),
    );
    fireEvent.click(screen.getByRole("button", { name: /TNG/i }));
    expect(screen.getByText("Showing 1–1 of 1")).toBeTruthy();
    // Preserves global rank #3 even while filtered to 1 visible row.
    expect(screen.getByRole("checkbox", { name: "Select row 3" })).toBeTruthy();

    // Clear filter restores all 3 rows.
    fireEvent.click(screen.getByRole("button", { name: /Clear filters/i }));
    expect(screen.getByText("Showing 1–3 of 3")).toBeTruthy();

    // One-click diverse comparison selects row #1 (TOS) and row #3 (TNG), skipping duplicate TOS row #2.
    fireEvent.click(
      screen.getByRole("button", { name: /Compare top diverse \(2\)/i }),
    );
    expect(screen.getByText("Compare (delta)")).toBeTruthy();
    expect(screen.getByText("Baseline")).toBeTruthy();
    expect(screen.getByText(/3 swaps vs #1/)).toBeTruthy();
    expect(screen.getByText(/\+Data/)).toBeTruthy();
    expect(screen.getByText(/-McCoy/)).toBeTruthy();
    expect(
      screen.getByText(/Caveat: 1 active combat effect\(s\) ignored/i),
    ).toBeTruthy();
  });

  it("distinguishes the win payout from the token-weighted return", () => {
    const row = crewRec({
      captain: "Geordi La Forge",
      bridge: ["FCM Data"],
      below_decks: [],
      win_rate: 0.8,
      stall_rate: 0,
      loss_rate: 0.2,
      avg_hull_remaining: 0.1,
    });
    row.loot_per_kill = {
      resource_name: "Credits",
      base_drop_per_kill: 100,
      loot_multiplier: 2,
      loot_per_kill: 200,
      expected_loot_per_attempt: 160,
      expected_loot_per_attempt_ci_low: 140,
      expected_loot_per_attempt_ci_high: 180,
      cargo_capped: false,
      loot_sources: ["FCM Data (+50% loot)"],
    };
    render(
      <SimResults
        {...baseProps}
        recommendations={[row]}
        optimizeObjective="loot_per_kill"
      />,
    );
    expect(screen.getByText("Credits / attempt")).toBeTruthy();
    expect(screen.getByText("Credits / kill")).toBeTruthy();
    expect(screen.getByText("160").title).toContain("140–180");
    expect(
      screen.getByText("200", { selector: '[data-label="Credits / kill"]' })
        .title,
    ).toContain("FCM Data");
  });

  it("renders single-fight loot per hull column and tooltip when loot_per_hull is present", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Jonathan Archer",
          bridge: ["5 of 11", "T'Pol"],
          below_decks: ["The Doctor"],
          win_rate: 0.95,
          stall_rate: 0.0,
          loss_rate: 0.05,
          avg_hull_remaining: 0.8,
        }),
        loot_per_hull: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_per_hull: 18_500_000,
          expected_loot_per_hull_ci_low: 17_200_000,
          expected_loot_per_hull_ci_high: 19_400_000,
          normalized_score: 0.925,
          normalized_score_ci_low: 0.86,
          normalized_score_ci_high: 0.97,
          expected_kills_per_hull: 4.75,
          base_drop_per_kill: 1_100_000,
          loot_multiplier: 4.0,
          cargo_capacity: 20_000_000,
          cargo_capped: true,
          loot_sources: ["Jonathan Archer (+300% loot)"],
        },
      },
    ];

    render(
      <SimResults
        {...baseProps}
        recommendations={recs}
        optimizeObjective="loot_per_hull"
      />,
    );

    expect(screen.getByText(/Optimized for loot per hull/i)).toBeTruthy();
    expect(screen.getByText("Tech Module / hull")).toBeTruthy();
    expect(screen.getByText(/18\.50M/)).toBeTruthy();
    expect(screen.getByText("(full)")).toBeTruthy();
    expect(screen.getByTitle(/Est\. kills \/ hull: 4\.75/)).toBeTruthy();
    const hullTooltipCell = screen.getByTitle(/Cargo capacity: 20,000,000/);
    expect(hullTooltipCell.getAttribute("title")).toContain(
      "Jonathan Archer (+300% loot)",
    );
    expect(hullTooltipCell.getAttribute("title")).not.toContain(
      "Officer bonuses:",
    );
  });

  it("supports accessible multi-column sorting, toggling, selection preservation, and reset", () => {
    const recs: CrewRecommendation[] = [
      {
        ...crewRec({
          captain: "Zora",
          bridge: ["Spock", "McCoy"],
          below_decks: ["Scotty"],
          win_rate: 0.85,
          stall_rate: 0.0,
          loss_rate: 0.15,
          avg_hull_remaining: 0.9,
          r1_kill_rate: 0.2,
        }),
        loot_per_hull: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_per_hull: 12_000_000,
          expected_loot_per_hull_ci_low: 11_000_000,
          expected_loot_per_hull_ci_high: 13_000_000,
          normalized_score: 0.6,
          normalized_score_ci_low: 0.55,
          normalized_score_ci_high: 0.65,
          expected_kills_per_hull: 8.5,
          base_drop_per_kill: 1_000_000,
          loot_multiplier: 1.5,
          cargo_capacity: 20_000_000,
          cargo_capped: false,
          loot_sources: [],
        },
      },
      {
        ...crewRec({
          captain: "Archer",
          bridge: ["T'Pol", "Trip"],
          below_decks: ["Phlox"],
          win_rate: 0.98,
          stall_rate: 0.0,
          loss_rate: 0.02,
          avg_hull_remaining: 0.4,
          r1_kill_rate: 0.7,
        }),
        loot_per_hull: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_per_hull: 19_000_000,
          expected_loot_per_hull_ci_low: 18_000_000,
          expected_loot_per_hull_ci_high: 19_500_000,
          normalized_score: 0.95,
          normalized_score_ci_low: 0.9,
          normalized_score_ci_high: 0.975,
          expected_kills_per_hull: 1.63,
          base_drop_per_kill: 1_000_000,
          loot_multiplier: 4.0,
          cargo_capacity: 20_000_000,
          cargo_capped: false,
          loot_sources: [],
        },
      },
      {
        ...crewRec({
          captain: "Kirk",
          bridge: ["Uhura", "Sulu"],
          below_decks: ["Chekov"],
          win_rate: 0.7,
          stall_rate: 0.05,
          loss_rate: 0.25,
          avg_hull_remaining: 0.65,
          r1_kill_rate: 0.45,
        }),
        loot_per_hull: {
          resource_id: 103783761,
          resource_name: "Tech Module",
          expected_loot_per_hull: 8_000_000,
          expected_loot_per_hull_ci_low: 7_000_000,
          expected_loot_per_hull_ci_high: 9_000_000,
          normalized_score: 0.4,
          normalized_score_ci_low: 0.35,
          normalized_score_ci_high: 0.45,
          expected_kills_per_hull: 2.0,
          base_drop_per_kill: 1_000_000,
          loot_multiplier: 2.0,
          cargo_capacity: 20_000_000,
          cargo_capped: false,
          loot_sources: [],
        },
      },
    ];

    const { container, rerender } = render(
      <SimResults {...baseProps} recommendations={recs} />,
    );

    const captainOrder = () =>
      Array.from(container.querySelectorAll("tbody tr")).map(
        (tr) => tr.querySelectorAll("td")[2]?.textContent,
      );
    const sortedHeaders = () =>
      Array.from(container.querySelectorAll("thead th[aria-sort]")).map(
        (th) => ({
          text: th.textContent?.trim(),
          dir: th.getAttribute("aria-sort"),
        }),
      );

    // Default order is rank ascending (server order), aria-sort only on "#".
    expect(captainOrder()).toEqual(["Zora", "Archer", "Kirk"]);
    expect(sortedHeaders()).toEqual([{ text: "#", dir: "ascending" }]);
    expect(screen.queryByRole("button", { name: "Reset sort" })).toBeNull();

    // Select row #1 (Zora) before sorting to confirm selection stays with Zora.
    fireEvent.click(screen.getByRole("checkbox", { name: "Select row 1" }));

    // Sort by Win % -> descending on first click.
    const winBtn = screen.getByRole("button", { name: "Win %" });
    fireEvent.click(winBtn);
    expect(captainOrder()).toEqual(["Archer", "Zora", "Kirk"]);
    expect(sortedHeaders()).toEqual([{ text: "Win %", dir: "descending" }]);
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Select row 1",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(screen.getByRole("status").textContent).toContain(
      "Sorted by Win %, descending, 3 rows",
    );

    // Second click on Win % toggles to ascending.
    fireEvent.click(winBtn);
    expect(captainOrder()).toEqual(["Kirk", "Zora", "Archer"]);
    expect(sortedHeaders()).toEqual([{ text: "Win %", dir: "ascending" }]);

    // Sort by Captain -> alphabetical ascending.
    fireEvent.click(screen.getByRole("button", { name: "Captain" }));
    expect(captainOrder()).toEqual(["Archer", "Kirk", "Zora"]);
    expect(sortedHeaders()).toEqual([{ text: "Captain", dir: "ascending" }]);

    // Sort by Tech Module / hull -> descending.
    fireEvent.click(screen.getByRole("button", { name: "Tech Module / hull" }));
    expect(captainOrder()).toEqual(["Archer", "Zora", "Kirk"]);

    // Sort by Your hull % -> descending.
    fireEvent.click(screen.getByRole("button", { name: "Your hull %" }));
    expect(captainOrder()).toEqual(["Zora", "Kirk", "Archer"]);

    // Reset sort restores original optimizer order.
    fireEvent.click(screen.getByRole("button", { name: "Reset sort" }));
    expect(captainOrder()).toEqual(["Zora", "Archer", "Kirk"]);
    expect(sortedHeaders()).toEqual([{ text: "#", dir: "ascending" }]);

    // Sort again, then pass a fresh result array: sort resets automatically.
    fireEvent.click(screen.getByRole("button", { name: "Win %" }));
    expect(captainOrder()).toEqual(["Archer", "Zora", "Kirk"]);
    rerender(<SimResults {...baseProps} recommendations={[...recs]} />);
    expect(captainOrder()).toEqual(["Zora", "Archer", "Kirk"]);
    expect(sortedHeaders()).toEqual([{ text: "#", dir: "ascending" }]);
  });
});
