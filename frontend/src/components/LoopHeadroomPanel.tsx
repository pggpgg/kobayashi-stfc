import { useEffect, useRef, useState } from "react";
import { compareHeadroom, formatApiError } from "../lib/api";
import {
  analyzeHeadroom,
  buildHeadroomRequest,
  describeClearsThrough,
  type HeadroomReport,
} from "../lib/loopHeadroom";
import type { LoopGoalId } from "../lib/loopsCatalog";
import type {
  LoopBestRecord,
  LoopCrewSnapshot,
} from "../lib/loopsWorkspaceStorage";

export interface HeadroomPanelRung {
  id: string;
  level: number;
  name: string;
}

interface LoopHeadroomPanelProps {
  profileId: string | null;
  goalId: LoopGoalId;
  /** The saved best this report is anchored on: ship, tier/level, scenario and chain settings. */
  record: LoopBestRecord;
  /** Crews to test, best first (the saved best, then its run's finalists). */
  crews: readonly LoopCrewSnapshot[];
  /** The target rung and its neighbors, ascending. */
  rungs: readonly HeadroomPanelRung[];
  targetIndex: number;
  /** One CPU permit server-side: a test started mid-climb would hang until the climb ends. */
  disabledReason?: string;
}

type PanelState =
  | { phase: "idle" }
  | { phase: "running" }
  | { phase: "error"; message: string }
  | { phase: "done"; report: HeadroomReport<HeadroomPanelRung> };

function percent(value: number): string {
  return Number.isFinite(value) ? `${Math.round(value * 100)}%` : "—";
}

function crewLabel(crew: {
  captain: string;
  bridge: readonly string[];
}): string {
  const bridge = crew.bridge.filter((name) => name.trim() !== "");
  return bridge.length > 0
    ? `${crew.captain} · ${bridge.join(" · ")}`
    : crew.captain;
}

/**
 * Nearby-level test for one ladder rung: how far up the ladder does each finalist still win?
 *
 * Shows, per crew, the goal's metric with its 95% interval at each neighboring rung and the
 * highest rung cleared continuously from the target upward — so the player can pick the crew
 * with the most margin rather than the one that only just clears the target. A cell counts as
 * cleared by the same rule as the ladder's own badges (lower bound against the goal's bar).
 */
export function LoopHeadroomPanel({
  profileId,
  goalId,
  record,
  crews,
  rungs,
  targetIndex,
  disabledReason,
}: LoopHeadroomPanelProps) {
  const [state, setState] = useState<PanelState>({ phase: "idle" });
  const abortRef = useRef<AbortController | null>(null);

  useEffect(
    () => () => {
      abortRef.current?.abort();
    },
    [],
  );

  const hasNeighbors = rungs.length > 1;
  const blockedReason =
    disabledReason ??
    (hasNeighbors ? undefined : "This ladder has no neighboring rungs to test");

  const run = () => {
    if (blockedReason || crews.length === 0) return;
    abortRef.current?.abort();
    const controller = new AbortController();
    abortRef.current = controller;
    setState({ phase: "running" });

    const request = buildHeadroomRequest({
      record,
      crews,
      rungIds: rungs.map((rung) => rung.id),
    });
    compareHeadroom(request, profileId, controller.signal)
      .then((response) => {
        if (controller.signal.aborted) return;
        setState({
          phase: "done",
          report: analyzeHeadroom({
            goalId,
            response,
            rungs,
            targetIndex,
          }),
        });
      })
      .catch((cause) => {
        if (controller.signal.aborted) return;
        setState({ phase: "error", message: formatApiError(cause) });
      });
  };

  const running = state.phase === "running";
  const level = rungs[targetIndex]?.level;

  return (
    <div className="loop-headroom">
      <div className="loop-headroom__bar">
        <button
          type="button"
          onClick={run}
          disabled={running || Boolean(blockedReason) || crews.length === 0}
          title={
            blockedReason ??
            `Test ${crews.length} saved ${crews.length === 1 ? "crew" : "crews"} against the ${rungs.length - 1} neighboring ${rungs.length === 2 ? "rung" : "rungs"} to see how much margin each has`
          }
        >
          {running
            ? "Testing nearby levels…"
            : state.phase === "done"
              ? "Re-test nearby levels"
              : "Test nearby levels"}
        </button>
        {state.phase === "idle" && !blockedReason && (
          <small>
            How far up does {crews.length === 1 ? "this crew" : "each finalist"}{" "}
            still win?
          </small>
        )}
      </div>

      {state.phase === "error" && (
        <div className="loop-headroom__error" role="alert">
          Could not test nearby levels. {state.message}
        </div>
      )}

      {state.phase === "done" && (
        <HeadroomTable report={state.report} targetLevel={level} />
      )}
    </div>
  );
}

function HeadroomTable({
  report,
  targetLevel,
}: {
  report: HeadroomReport<HeadroomPanelRung>;
  targetLevel: number | undefined;
}) {
  const rungs = report.rungs.map((view) => view.rung);
  return (
    <div className="loop-headroom__result">
      <div className="loop-headroom__legend">
        <strong>{report.metricLabel}</strong> by level · {report.numSims} trials
        per cell · ✓ means the lower 95% bound is at least{" "}
        {percent(report.threshold)}
      </div>
      <div className="loop-headroom__scroll">
        <table className="loop-headroom__table">
          <caption className="loop-headroom__caption">
            Nearby-level test around level {targetLevel}
          </caption>
          <thead>
            <tr>
              <th scope="col">Crew</th>
              {report.rungs.map(({ rung, isTarget }) => (
                <th
                  scope="col"
                  key={rung.id}
                  className={isTarget ? "loop-headroom__target" : undefined}
                  title={`${rung.name} · ${rung.id}`}
                >
                  L{rung.level}
                  {isTarget && <small> target</small>}
                </th>
              ))}
              <th scope="col">Clears up to</th>
            </tr>
          </thead>
          <tbody>
            {report.rows.map((row, position) => (
              <tr key={row.inputIndex}>
                <th scope="row" className="loop-headroom__crew">
                  <span
                    title={
                      row.belowDecks.filter(Boolean).length > 0
                        ? `${crewLabel(row)} — below decks: ${row.belowDecks.filter(Boolean).join(", ")}`
                        : crewLabel(row)
                    }
                  >
                    {crewLabel(row)}
                  </span>
                  {row.inputIndex === 0 && <small> saved best</small>}
                  {position === 0 &&
                    report.rows.length > 1 &&
                    row.clearsThroughIndex != null && (
                      <small className="loop-headroom__top"> most margin</small>
                    )}
                </th>
                {row.cells.map((cell, index) => (
                  <td
                    key={report.rungs[index].rung.id}
                    className={
                      cell.cleared
                        ? "loop-headroom__cell loop-headroom__cell--cleared"
                        : "loop-headroom__cell loop-headroom__cell--missed"
                    }
                    title={`${percent(cell.metric.value)} (95% CI ${percent(cell.metric.ciLow)}–${percent(cell.metric.ciHigh)}) at level ${report.rungs[index].rung.level}`}
                  >
                    <span aria-hidden="true">{cell.cleared ? "✓" : "✗"}</span>{" "}
                    {percent(cell.metric.value)}
                    <small>
                      {" "}
                      {percent(cell.metric.ciLow)}–{percent(cell.metric.ciHigh)}
                    </small>
                    <span className="loop-headroom__sr">
                      {cell.cleared ? " cleared" : " not cleared"}
                    </span>
                  </td>
                ))}
                <td className="loop-headroom__through">
                  {describeClearsThrough(row, rungs)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {report.warnings.length > 0 && (
        <ul className="loop-headroom__warnings">
          {report.warnings.map((warning) => (
            <li key={warning}>{warning}</li>
          ))}
        </ul>
      )}
    </div>
  );
}
