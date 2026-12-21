import { ChevronRight, Route } from "lucide-react";
import { useEffect, useRef } from "react";
import "./GuidedModePanel.css";

const STEPS = ["Scenario", "Crew", "Run", "Results"] as const;
export type GuidedStep = 0 | 1 | 2 | 3;

interface GuidedModePanelProps {
  step: GuidedStep;
  onStepChange: (step: GuidedStep) => void;
  shipSelected: boolean;
  targetSelected: boolean;
  crewReady: boolean;
  running: boolean;
  optimizing?: boolean;
  hasResults: boolean;
  onRunSim: () => void;
  onRunOptimize: () => void;
  onCancelOptimize?: () => void;
  onRestart?: () => void;
  onExit: () => void;
}

export default function GuidedModePanel({
  step,
  onStepChange,
  shipSelected,
  targetSelected,
  crewReady,
  running,
  optimizing = false,
  hasResults,
  onRunSim,
  onRunOptimize,
  onCancelOptimize,
  onRestart,
  onExit,
}: GuidedModePanelProps) {
  const scenarioReady = shipSelected && targetSelected;

  const panel = useRef<HTMLElement>(null);
  useEffect(() => {
    // Keep the step and its actions visible when the previous page was long.
    panel.current?.scrollIntoView?.({ block: "nearest" });
  }, [step]);

  const go = (next: GuidedStep) => {
    if (next === 0 && step !== 0) onRestart?.();
    onStepChange(next);
  };
  const stepDisabled = (index: GuidedStep) => {
    if (running && index !== 3) return true;
    if (index === 0) return false;
    if (index === 1 || index === 2) return !scenarioReady;
    return index !== step && !running && !hasResults;
  };

  return (
    <section aria-label="Guided mode" ref={panel} className="guided-mission">
      <div className="guided-steps">
        <strong>
          <Route size={18} />
          Guided mission
        </strong>
        {STEPS.map((label, index) => {
          const guidedIndex = index as GuidedStep;
          const disabled = stepDisabled(guidedIndex);
          return (
            <button
              key={label}
              type="button"
              onClick={() => go(guidedIndex)}
              disabled={disabled}
              aria-current={step === index ? "step" : undefined}
            >
              {index + 1}. {label}
            </button>
          );
        })}
        <button type="button" onClick={onExit} className="guided-exit">
          Exit guided mode
        </button>
      </div>

      <div
        className="guided-current"
        id={step === 2 ? "guided-run" : undefined}
      >
        {step === 0 && (
          <>
            <div>
              <strong>Choose the fight</strong>
              <div className="guided-description">
                Select your ship and the hostile you want to face below.
              </div>
            </div>
            <div className="guided-actions">
              {!scenarioReady && <small>Select both fields to continue.</small>}
              <button
                type="button"
                disabled={!scenarioReady}
                onClick={() => go(1)}
              >
                Continue to crew <ChevronRight size={16} />
              </button>
            </div>
          </>
        )}

        {step === 1 && (
          <>
            <div>
              <strong>Choose how to crew the ship</strong>
              <div className="guided-description">
                Build a bridge crew below, or skip crew selection and let
                Kobayashi search your roster.
              </div>
            </div>
            <div className="guided-actions">
              <button type="button" onClick={() => go(0)}>
                Back
              </button>
              <button type="button" onClick={() => go(2)}>
                Find a crew for me
              </button>
              <button type="button" disabled={!crewReady} onClick={() => go(2)}>
                Test this crew
              </button>
            </div>
          </>
        )}

        {step === 2 && (
          <>
            <div>
              <strong>{crewReady ? "Ready to run" : "Ready to search"}</strong>
              <div className="guided-description">
                {crewReady
                  ? "Test your selected crew, or search your roster for stronger options."
                  : "Kobayashi will search your roster and rank crews for this target."}
              </div>
            </div>
            <div className="guided-actions">
              <button type="button" onClick={() => go(1)} disabled={running}>
                Back
              </button>
              {crewReady && (
                <button
                  type="button"
                  disabled={running || !scenarioReady}
                  onClick={() => {
                    onRunSim();
                    go(3);
                  }}
                >
                  Run simulation
                </button>
              )}
              <button
                type="button"
                disabled={running || !scenarioReady}
                onClick={() => {
                  onRunOptimize();
                  go(3);
                }}
              >
                Find best crew
              </button>
            </div>
          </>
        )}

        {step === 3 && (
          <>
            <div>
              <strong>{running ? "Mission running" : "Mission results"}</strong>
              <div className="guided-description">
                {running
                  ? "Kobayashi is evaluating the fight. Progress appears below."
                  : hasResults
                    ? "Review the result below, then start another mission or revisit an earlier step."
                    : "The run did not produce a result. Return to Run and try again."}
              </div>
            </div>
            <div className="guided-actions">
              {optimizing && onCancelOptimize && (
                <button type="button" onClick={onCancelOptimize}>
                  Cancel run
                </button>
              )}
              {!running && !hasResults && (
                <button type="button" onClick={() => go(2)}>
                  Back to run
                </button>
              )}
              <button type="button" onClick={() => go(0)} disabled={running}>
                Start another mission
              </button>
            </div>
          </>
        )}
      </div>
    </section>
  );
}
