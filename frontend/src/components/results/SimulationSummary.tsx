import { Download } from "lucide-react";
import type { SimulateStats } from "../../lib/api";
import type { components } from "../../lib/api/schema";
import "./SimulationSummary.css";

export type SimulationRequest = components["schemas"]["SimulateRequest"];

function percent(rate: number) {
  return `${(rate * 100).toFixed(2)}%`;
}

export default function SimulationSummary({
  stats,
  request,
}: {
  stats: SimulateStats;
  request?: SimulationRequest | null;
}) {
  const outcomes = [
    { label: "Win rate", rate: stats.win_rate, color: "var(--success)" },
    { label: "Stall rate", rate: stats.stall_rate, color: "var(--warning)" },
    { label: "Loss rate", rate: stats.loss_rate, color: "var(--error)" },
  ];
  const interval = stats.win_rate_95_ci;
  return (
    <div className="sim-summary">
      <div className="sim-summary-heading">
        <strong>
          {stats.n.toLocaleString()} {stats.n === 1 ? "fight" : "fights"}
        </strong>
        {request && (
          <>
            <span>Seed {request.seed}</span>
            <a
              download="kobayashi-simulation.json"
              href={`data:application/json;charset=utf-8,${encodeURIComponent(JSON.stringify(request, null, 2))}`}
              title="Replay with kobayashi evaluate and the same local profile. The download excludes profile data."
            >
              <Download size={15} /> Download request JSON
            </a>
          </>
        )}
      </div>
      <div className="sim-outcome-bar" aria-hidden="true">
        {outcomes.map(({ label, rate, color }) => (
          <span
            key={label}
            style={{ width: percent(rate), background: color }}
          />
        ))}
      </div>
      <dl className="sim-outcomes">
        {outcomes.map(({ label, rate, color }) => (
          <div key={label}>
            <dt>
              <span style={{ background: color }} />
              {label}
            </dt>
            <dd>{percent(rate)}</dd>
          </div>
        ))}
      </dl>
      {interval && (
        <p>
          95% confidence interval for wins{" "}
          <strong>
            {percent(interval[0])} – {percent(interval[1])}
          </strong>
        </p>
      )}
      <dl className="sim-hull">
        <div>
          <dt>Your average hull left</dt>
          <dd>{percent(stats.avg_hull_remaining)}</dd>
          <div className="hull-track" aria-hidden="true">
            <span style={{ width: percent(stats.avg_hull_remaining) }} />
          </div>
        </div>
        <div>
          <dt>Enemy average hull left</dt>
          <dd>{percent(stats.avg_defender_hull_remaining)}</dd>
          <div className="hull-track" aria-hidden="true">
            <span
              style={{ width: percent(stats.avg_defender_hull_remaining) }}
            />
          </div>
        </div>
      </dl>
      <p>Losses and stalls count as zero for your hull average.</p>
    </div>
  );
}
