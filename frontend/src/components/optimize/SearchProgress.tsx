import { Activity, Timer } from "lucide-react";
import { useEffect, useState } from "react";
import {
  type CrewRecommendation,
  formatOptimizePhaseLabel,
} from "../../lib/api";
import { formatRunTime } from "../../lib/runTime";
import "./SearchProgress.css";

interface SearchProgressProps {
  submittedAt?: number | null;
  progress: number | null;
  done: number | null;
  total: number | null;
  phase?: string | null;
  eta?: number | null;
  throughput?: number | null;
  preview?: CrewRecommendation[] | null;
  onCancel?: () => void;
}

function ElapsedTime({ submittedAt }: { submittedAt: number }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const interval = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(interval);
  }, []);
  return (
    <span role="timer">
      <Timer size={15} aria-hidden="true" />
      {formatRunTime(Math.floor((now - submittedAt) / 1000))} elapsed
    </span>
  );
}

export default function SearchProgress({
  submittedAt,
  progress,
  done,
  total,
  phase,
  eta,
  throughput,
  preview,
  onCancel,
}: SearchProgressProps) {
  const genetic = phase === "genetic";
  const racing = phase?.startsWith("portfolio_race_");
  const unit = genetic
    ? "generations"
    : phase === "portfolio_deep_polish"
      ? "seeds"
      : !phase && throughput == null
        ? "units"
        : "crews";
  const measured = progress != null;
  const label =
    formatOptimizePhaseLabel(phase) ||
    (measured ? "Searching crews" : "Waiting for progress");
  return (
    <div className="search-progress">
      <div className="search-progress-title">
        <Activity size={17} aria-hidden="true" />
        <strong role="status">{label}</strong>
        {measured && <b>{Math.round(progress)}%</b>}
      </div>
      <progress
        aria-label="Search progress"
        max={100}
        value={progress ?? undefined}
      />
      <div className="search-progress-stats">
        {done != null && total != null && total > 0 && (
          <span>
            {done.toLocaleString()} / {total.toLocaleString()} {unit}
          </span>
        )}
        {submittedAt != null && <ElapsedTime submittedAt={submittedAt} />}
        {eta != null && (
          <span>
            About {formatRunTime(eta)} left{racing ? " in this round" : ""}
          </span>
        )}
        {unit === "crews" && throughput != null && (
          <span>{throughput.toFixed(1)} crews/s</span>
        )}
        {onCancel && (
          <button type="button" onClick={onCancel}>
            Cancel search
          </button>
        )}
      </div>
      {preview != null && preview.length > 0 && (
        <div className="search-preview">
          <h3>
            Leading crews <span>Preliminary</span>
          </h3>
          <ol>
            {preview.map((row, i) => (
              <li
                key={JSON.stringify([
                  row.captain,
                  row.bridge,
                  row.below_decks,
                  i,
                ])}
              >
                <span className="search-preview-rank">{i + 1}</span>
                <div>
                  <strong>{row.captain}</strong>
                  <span>{row.bridge.join(" · ")}</span>
                </div>
                <div className="search-preview-metric">
                  {row.trials_run > 0 ? (
                    <>
                      <strong>
                        {(
                          (row.chain?.primary_success_rate ?? row.win_rate) *
                          100
                        ).toFixed(1)}
                        %
                      </strong>
                      <span>{row.chain ? "Chain success" : "Win rate"}</span>
                    </>
                  ) : (
                    <span>Estimate</span>
                  )}
                </div>
              </li>
            ))}
          </ol>
        </div>
      )}
    </div>
  );
}
