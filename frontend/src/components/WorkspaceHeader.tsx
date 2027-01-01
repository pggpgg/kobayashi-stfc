import {
  ArrowDownCircle,
  Bookmark,
  Crosshair,
  LockKeyhole,
  Play,
  Rocket,
  ScanSearch,
  Waves,
} from "lucide-react";
import { formatRunTime } from "../lib/runTime";
import HullDiagram from "./HullDiagram";
import "./WorkspaceHeader.css";
import {
  type CSSProperties,
  memo,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useProfile } from "../contexts/ProfileContext";
import { useWorkspaceMode } from "../contexts/WorkspaceModeContext";
import type {
  HostileListItem,
  OptimizeEstimate,
  ShipListItem,
} from "../lib/api";
import {
  type ComponentOverrideDeltas,
  type ComponentOverrides,
  fetchHostiles,
  fetchShips,
  formatApiError,
  formatOptimizePhaseLabel,
  getShipComponentOverrides,
  getShipTiersLevels,
  hostileSortLabel,
} from "../lib/api";
import {
  enemyTypeLabel,
  factionTagLabel,
  hostileTagLabel,
  isArmadaEnemyType,
  resolveEffectiveScenarioTags,
  shipClassLabel,
} from "../lib/enemyTypes";
import type { SupportBuffId } from "../lib/supportBuffs";
import type { CrewState } from "../lib/types";
import { DEFAULT_BELOW_DECK_UNLOCK_LEVELS } from "../lib/types";
import HostilePicker from "./HostilePicker";
import { ScenarioSelect } from "./ScenarioSelect";
import SupportBuffSelect from "./SupportBuffSelect";

const SIMS_PRESETS = [1000, 5000, 10000, 50000] as const;

const COMPONENT_DELTA_FIELDS: {
  key: keyof ComponentOverrideDeltas;
  short: string;
  long: string;
  fmt: "int" | "pct" | "mult";
}[] = [
  { key: "attack", short: "atk", long: "Attack", fmt: "int" },
  { key: "hull_health", short: "hull", long: "Hull health", fmt: "int" },
  { key: "shield_health", short: "shield", long: "Shield health", fmt: "int" },
  { key: "armor", short: "armor", long: "Armor", fmt: "int" },
  {
    key: "shield_deflection",
    short: "deflect",
    long: "Shield deflection",
    fmt: "int",
  },
  { key: "dodge", short: "dodge", long: "Dodge", fmt: "int" },
  {
    key: "armor_piercing",
    short: "a.pierce",
    long: "Armor piercing",
    fmt: "int",
  },
  {
    key: "shield_piercing",
    short: "s.pierce",
    long: "Shield piercing",
    fmt: "int",
  },
  { key: "accuracy", short: "acc", long: "Accuracy", fmt: "int" },
  { key: "crit_chance", short: "crit", long: "Crit chance", fmt: "pct" },
  { key: "crit_damage", short: "critdmg", long: "Crit damage", fmt: "mult" },
];

function formatDeltaValue(value: number, fmt: "int" | "pct" | "mult"): string {
  const sign = value > 0 ? "+" : "";
  if (fmt === "pct") return `${sign}${(value * 100).toFixed(1)}%`;
  if (fmt === "mult") return `${sign}${value.toFixed(2)}`;
  return `${sign}${Math.round(value)}`;
}

/**
 * Parenthetical after the time estimate, e.g. ` (1,240 crews, ×3 chain)`.
 *
 * Each qualifier stands alone: a chain multiplier explains the *time*, so it has to show even when
 * the candidate count is unavailable (0), and an empty list renders nothing rather than `()`.
 */
function formatEstimateQualifiers(estimate: OptimizeEstimate): string {
  const parts: string[] = [];
  if (estimate.estimated_candidates > 0) {
    parts.push(`${estimate.estimated_candidates.toLocaleString()} crews`);
  }
  if (estimate.chain_kills_target != null) {
    parts.push(`×${estimate.chain_kills_target} chain`);
  }
  return parts.length > 0 ? ` (${parts.join(", ")})` : "";
}

/** Non-zero component deltas as "label value" strings (short or long labels). */
function componentDeltaEntries(
  deltas: ComponentOverrideDeltas,
  useLong: boolean,
): string[] {
  return COMPONENT_DELTA_FIELDS.flatMap((f) => {
    const value = deltas[f.key];
    if (!value) return [];
    return [`${useLong ? f.long : f.short} ${formatDeltaValue(value, f.fmt)}`];
  });
}

const overrideChipBase: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  gap: 4,
  padding: "0.25rem 0.5rem",
  fontSize: "0.72rem",
  borderRadius: 999,
  cursor: "help",
  whiteSpace: "nowrap",
};

/** Shows whether the active profile's synced components add stats over the ship's base hull tier. */
function ComponentOverridesChip({
  overrides,
}: {
  overrides: ComponentOverrides;
}) {
  if (!overrides.applied || !overrides.deltas) {
    return (
      <span
        title="Your synced components match this hull tier — no stat bonus is applied."
        style={{
          ...overrideChipBase,
          border: "1px solid var(--border)",
          color: "var(--text-muted)",
        }}
      >
        Components match tier
      </span>
    );
  }
  const shortEntries = componentDeltaEntries(overrides.deltas, false);
  const longList = componentDeltaEntries(overrides.deltas, true).join(", ");
  const face = shortEntries.slice(0, 3).join(" · ");
  const more = shortEntries.length - 3;
  return (
    <span
      title={`Synced component upgrades above hull tier are applied to sim/optimize: ${longList}`}
      style={{
        ...overrideChipBase,
        border: "1px solid var(--accent-dim)",
        background: "rgba(232, 149, 46, 0.15)",
        color: "var(--text)",
      }}
    >
      ⬆ {face}
      {more > 0 ? ` · +${more} more` : ""}
    </span>
  );
}

interface WorkspaceHeaderProps {
  /** Loops can explicitly hand off a specialty hull absent from the roster. */
  loopShipId?: string;
  review?: boolean;
  onViewResults?: () => void;
  shipId: string;
  scenarioId: string;
  onShipIdChange: (id: string) => void;
  onScenarioIdChange: (id: string) => void;
  enemyType: string;
  onEnemyTypeChange: (id: string) => void;
  /** Additive Wave Defense toggle (`waves` combined with base target mode/faction/class). */
  waveDefense?: boolean;
  onWaveDefenseChange?: (enabled: boolean) => void;
  /** Reports the auto-inferred base enemy_type for the selected hostile (for CrewBuilder badges). */
  onInferredEnemyTypeChange?: (inferred: string | null) => void;
  shipTier: number;
  onShipTierChange: (tier: number) => void;
  shipLevel: number;
  onShipLevelChange: (level: number) => void;
  /** Called when tiers-levels fetch returns per-ship below-decks unlock schedule (`crew_slots`). */
  onBelowDeckUnlockLevelsChange: (unlockLevels: number[]) => void;
  crew: CrewState;
  simsPerCrew: number;
  onSimsPerCrewChange: (n: number) => void;
  estimate: OptimizeEstimate | null;
  lastOptimizeDurationMs: number | null;
  onRunSim: () => void;
  onRunOptimize: () => void;
  onCancelOptimize: () => void;
  onSavePreset: () => void;
  loadingSim: boolean;
  loadingOptimize: boolean;
  optimizeProgress: number | null;
  optimizeCrewsDone: number | null;
  optimizeTotalCrews: number | null;
  optimizePhase?: string | null;
  optimizeEtaSeconds?: number | null;
  /** Live stream vs polling while optimizing. */
  optimizeStreamMode?: "sse" | "reconnecting" | "polling" | null;
  selectedSupportBuffs: SupportBuffId[];
  onSelectedSupportBuffsChange: (ids: SupportBuffId[]) => void;
}

export default memo(function WorkspaceHeader({
  review = false,
  onViewResults,
  shipId,
  loopShipId,
  scenarioId,
  onShipIdChange,
  onScenarioIdChange,
  enemyType,
  onEnemyTypeChange,
  waveDefense = false,
  onWaveDefenseChange,
  onInferredEnemyTypeChange,
  shipTier,
  onShipTierChange,
  shipLevel,
  onShipLevelChange,
  onBelowDeckUnlockLevelsChange,
  simsPerCrew,
  onSimsPerCrewChange,
  estimate,
  lastOptimizeDurationMs,
  onRunSim,
  onRunOptimize,
  onCancelOptimize,
  onSavePreset,
  loadingSim,
  loadingOptimize,
  optimizeProgress,
  optimizeCrewsDone,
  optimizeTotalCrews,
  optimizePhase = null,
  optimizeEtaSeconds = null,
  optimizeStreamMode = null,
  selectedSupportBuffs,
  onSelectedSupportBuffsChange,
}: WorkspaceHeaderProps) {
  const { activeProfileId } = useProfile();
  const { mode, ownedOnly } = useWorkspaceMode();
  const guided = mode === "guided";
  const [ships, setShips] = useState<ShipListItem[]>([]);
  const [shipsLoadState, setShipsLoadState] = useState<
    "idle" | "loading" | "done" | "error"
  >("idle");
  const [shipAttempt, setShipAttempt] = useState(0);
  const [shipsError, setShipsError] = useState<string | null>(null);
  const [fightDraft, setFightDraft] = useState<string | null>(null);
  const [hostilesAttempt, setHostilesAttempt] = useState(0);
  const [hostilesError, setHostilesError] = useState<string | null>(null);
  const [hostiles, setHostiles] = useState<HostileListItem[]>([]);
  const [tiers, setTiers] = useState<number[]>([1]);
  const [levels, setLevels] = useState<number[]>([1, 10, 20, 30, 40, 50, 60]);
  const [componentOverrides, setComponentOverrides] =
    useState<ComponentOverrides | null>(null);
  // Async catalog loads must see a preset/loop selection made after their
  // request started; otherwise their initial empty-prop closure picks row zero.
  const latestShipId = useRef(shipId);
  const latestScenarioId = useRef(scenarioId);
  const latestShipTier = useRef(shipTier);
  const latestShipLevel = useRef(shipLevel);
  latestShipId.current = shipId;
  latestScenarioId.current = scenarioId;
  latestShipTier.current = shipTier;
  latestShipLevel.current = shipLevel;
  const selectedRosterShip = useMemo(
    () => ships.find((s) => s.id === shipId),
    [ships, shipId],
  );
  const selectedHostile = useMemo(
    () => hostiles.find((h) => h.id === scenarioId) ?? null,
    [hostiles, scenarioId],
  );
  const inferredEnemyType = selectedHostile?.inferred_enemy_type ?? null;
  useEffect(() => {
    onInferredEnemyTypeChange?.(inferredEnemyType);
  }, [inferredEnemyType, onInferredEnemyTypeChange]);

  const effectiveTags = useMemo(
    () =>
      resolveEffectiveScenarioTags(inferredEnemyType, enemyType, waveDefense),
    [inferredEnemyType, enemyType, waveDefense],
  );
  const effectiveBaseMode = effectiveTags[0] ?? "red_moving_space";
  const effectiveWaveActive = effectiveTags.includes("waves");
  const effectiveHullClass = selectedHostile
    ? isArmadaEnemyType(effectiveBaseMode)
      ? "Armada"
      : shipClassLabel(selectedHostile.ship_class)
    : null;
  const effectiveFactionLabel = factionTagLabel(selectedHostile?.faction_tag);
  const hostileTraitLabels = useMemo(
    () => (selectedHostile?.hostile_tags ?? []).map(hostileTagLabel),
    [selectedHostile],
  );
  const rosterLocksShipProgress =
    ownedOnly &&
    selectedRosterShip != null &&
    selectedRosterShip.tier != null &&
    selectedRosterShip.level != null;

  useEffect(() => {
    let c = false;
    setShipsLoadState("loading");
    setShipsError(null);
    fetchShips(ownedOnly, activeProfileId)
      .then(async (owned) => {
        if (
          c ||
          !ownedOnly ||
          !loopShipId ||
          owned.some((ship) => ship.id === loopShipId)
        ) {
          return owned;
        }
        const catalog = await fetchShips(false, activeProfileId);
        const extra = catalog.find((ship) => ship.id === loopShipId);
        if (!extra)
          throw new Error(
            "The selected loop ship is missing from the catalog.",
          );
        return [
          ...owned,
          {
            ...extra,
            tier: undefined,
            level: undefined,
            ship_name: `${extra.ship_name} (catalog)`,
          },
        ];
      })
      .then((list) => {
        if (!c) {
          setShips(list);
          setShipsLoadState("done");
          if (!list.some((ship) => ship.id === latestShipId.current)) {
            const first = list[0];
            onShipIdChange(first?.id ?? "");
            if (first) {
              if (ownedOnly && first.tier != null && first.level != null) {
                onShipTierChange(first.tier);
                onShipLevelChange(first.level);
              }
            }
          }
        }
      })
      .catch((err) => {
        if (!c) {
          setShipsError(formatApiError(err));
          setShipsLoadState("error");
        }
      });
    return () => {
      c = true;
    };
  }, [ownedOnly, activeProfileId, shipAttempt, loopShipId]);

  // Roster mode: once the owned ship list is loaded, align tier/level with the API row for the
  // current selection (fixes stale localStorage and ensures re-fetch after profile change).
  useEffect(() => {
    if (!ownedOnly || shipsLoadState !== "done" || !shipId) return;
    const ship = ships.find((s) => s.id === shipId);
    if (ship?.tier != null && ship?.level != null) {
      onShipTierChange(ship.tier);
      onShipLevelChange(ship.level);
    }
  }, [
    ownedOnly,
    shipsLoadState,
    shipId,
    ships,
    onShipTierChange,
    onShipLevelChange,
  ]);

  // When ship changes: in roster mode pre-fill tier/level from roster
  const handleShipChange = (id: string) => {
    onShipIdChange(id);
    const ship = ships.find((s) => s.id === id);
    if (ownedOnly && ship && ship.tier != null && ship.level != null) {
      onShipTierChange(ship.tier);
      onShipLevelChange(ship.level);
    }
  };

  useEffect(() => {
    if (!shipId) {
      setTiers([1]);
      setLevels([1, 10, 20, 30, 40, 50, 60]);
      onBelowDeckUnlockLevelsChange([...DEFAULT_BELOW_DECK_UNLOCK_LEVELS]);
      return;
    }
    let c = false;
    getShipTiersLevels(shipId)
      .then((data) => {
        if (!c) {
          const t = data.tiers?.length ? data.tiers : [1];
          const l = data.levels?.length
            ? data.levels
            : [1, 10, 20, 30, 40, 50, 60];
          setTiers(t);
          setLevels(l);
          if (!t.includes(latestShipTier.current)) {
            onShipTierChange(t[0] ?? 1);
          }
          if (!l.includes(latestShipLevel.current)) {
            onShipLevelChange(l[0] ?? 1);
          }
          const rows = data.crew_slots as
            | { unlock_level: number }[]
            | undefined;
          if (rows?.length) {
            const unlockLevels = rows
              .map((r) => r.unlock_level)
              .filter((n) => Number.isFinite(n))
              .sort((a, b) => a - b);
            onBelowDeckUnlockLevelsChange(unlockLevels);
          } else {
            onBelowDeckUnlockLevelsChange([
              ...DEFAULT_BELOW_DECK_UNLOCK_LEVELS,
            ]);
          }
        }
      })
      .catch(() => {
        if (!c) {
          setTiers([1]);
          setLevels([1, 10, 20, 30, 40, 50, 60]);
          onBelowDeckUnlockLevelsChange([...DEFAULT_BELOW_DECK_UNLOCK_LEVELS]);
        }
      });
    return () => {
      c = true;
    };
  }, [
    shipId,
    onBelowDeckUnlockLevelsChange,
    onShipLevelChange,
    onShipTierChange,
  ]);

  useEffect(() => {
    let c = false;
    setHostilesError(null);
    fetchHostiles()
      .then((list) => {
        if (c) return;
        setHostiles(list);
        if (!list.length) setHostilesError("No targets available.");
        if (list.length && !latestScenarioId.current) {
          onScenarioIdChange(list[0]?.id ?? "");
        }
      })
      .catch((error) => {
        if (!c) setHostilesError(formatApiError(error));
      });
    return () => {
      c = true;
    };
  }, [hostilesAttempt]);

  // Component-upgrade deltas for the chip — only meaningful with an owned roster (roster/guided).
  useEffect(() => {
    if (!ownedOnly || !shipId) {
      setComponentOverrides(null);
      return;
    }
    let c = false;
    getShipComponentOverrides(shipId, shipTier, shipLevel, activeProfileId)
      .then((r) => {
        if (!c) setComponentOverrides(r);
      })
      .catch(() => {
        if (!c) setComponentOverrides(null);
      });
    return () => {
      c = true;
    };
  }, [ownedOnly, shipId, shipTier, shipLevel, activeProfileId]);

  if (review) {
    return (
      <section className="workspace-controls" aria-label="Selected matchup">
        <div className="matchup">
          <div className="match-side match-friendly">
            <HullDiagram hull={selectedRosterShip?.ship_class} />
            <div className="match-fields">
              <div className="match-label">
                <Rocket size={15} />
                Your ship
              </div>
              <strong>{selectedRosterShip?.ship_name ?? shipId}</strong>
              <div className="match-meta">
                Tier {shipTier} · Level {shipLevel}
              </div>
            </div>
          </div>
          <div className="match-side match-target">
            <HullDiagram hull={effectiveHullClass ?? undefined} />
            <div className="match-fields">
              <div className="match-label">
                <Crosshair size={15} />
                Target
              </div>
              <strong>
                {selectedHostile
                  ? `Lvl ${selectedHostile.level} · ${hostileSortLabel(selectedHostile)}`
                  : scenarioId}
              </strong>
              <div className="match-meta">
                {enemyTypeLabel(effectiveBaseMode)}
                {effectiveWaveActive ? " + Waves" : ""}
              </div>
            </div>
          </div>
        </div>
      </section>
    );
  }

  return (
    <header tabIndex={-1} id="guided-scenario" className="workspace-controls">
      <div className="matchup">
        <div className="match-side match-friendly">
          <HullDiagram hull={selectedRosterShip?.ship_class} />
          <div className="match-fields">
            <div className="match-label">
              <Rocket size={15} />
              Your ship
              {rosterLocksShipProgress && (
                <span title="Tier and level come from the active roster">
                  <LockKeyhole size={12} /> From roster
                </span>
              )}
            </div>
            {shipsLoadState === "error" ? (
              <div className="catalog-error" role="alert">
                <span>{shipsError}</span>
                <button
                  type="button"
                  onClick={() => setShipAttempt((n) => n + 1)}
                >
                  Retry
                </button>
              </div>
            ) : (
              <div className="workspace-ship">
                <select
                  aria-label="Ship"
                  title={selectedRosterShip?.ship_name}
                  value={ships.length > 0 ? shipId : ""}
                  onChange={(e) => handleShipChange(e.target.value)}
                  disabled={shipsLoadState === "loading"}
                >
                  {shipsLoadState === "loading" && <option>Loading…</option>}
                  {shipsLoadState === "done" && ships.length === 0 && (
                    <option value="">
                      {ownedOnly ? "No ships in roster" : "No ships available"}
                    </option>
                  )}

                  {ships.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.ship_name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label="Ship tier"
                  title={
                    rosterLocksShipProgress
                      ? "Ship tier from your roster"
                      : "Ship tier"
                  }
                  value={shipTier}
                  onChange={(e) => onShipTierChange(Number(e.target.value))}
                  disabled={rosterLocksShipProgress}
                >
                  {tiers.map((t) => (
                    <option key={t} value={t}>
                      T{t}
                    </option>
                  ))}
                </select>
                <select
                  aria-label="Ship level"
                  title={
                    rosterLocksShipProgress
                      ? "Ship level from your roster"
                      : "Ship level"
                  }
                  value={shipLevel}
                  onChange={(e) => onShipLevelChange(Number(e.target.value))}
                  disabled={rosterLocksShipProgress}
                >
                  {levels.map((l) => (
                    <option key={l} value={l}>
                      Lvl {l}
                    </option>
                  ))}
                </select>
              </div>
            )}

            <div className="match-meta">
              {selectedRosterShip && (
                <span>{shipClassLabel(selectedRosterShip.ship_class)}</span>
              )}
              {componentOverrides && (
                <ComponentOverridesChip overrides={componentOverrides} />
              )}
            </div>
          </div>
        </div>
        <div className="match-side match-target">
          <HullDiagram hull={effectiveHullClass ?? undefined} />
          <div className="match-fields">
            <div className="match-label">
              <Crosshair size={15} />
              Target
            </div>
            {hostilesError ? (
              <div className="catalog-error" role="alert">
                <span>{hostilesError}</span>
                <button
                  type="button"
                  onClick={() => setHostilesAttempt((n) => n + 1)}
                >
                  Retry
                </button>
              </div>
            ) : (
              <HostilePicker
                hostiles={hostiles}
                value={scenarioId}
                onChange={onScenarioIdChange}
              />
            )}
            {selectedHostile && (
              <div
                className="match-meta"
                data-testid="target-context-badges"
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  flexWrap: "wrap",
                }}
              >
                <span
                  title={
                    enemyType
                      ? `Manual mode override: ${enemyTypeLabel(effectiveBaseMode)}`
                      : `Auto-inferred from selected hostile: ${enemyTypeLabel(effectiveBaseMode)}`
                  }
                  style={{
                    ...overrideChipBase,
                    border: `1px solid ${enemyType ? "var(--accent-dim)" : "var(--border)"}`,
                    background: enemyType
                      ? "rgba(232, 149, 46, 0.14)"
                      : "rgba(138, 166, 179, 0.1)",
                    color: "var(--text)",
                  }}
                >
                  {enemyTypeLabel(effectiveBaseMode)}
                  {effectiveWaveActive ? " + Waves" : ""}
                  {enemyType && enemyType !== "waves" ? " (override)" : ""}
                </span>
                {effectiveHullClass && (
                  <span
                    title="Effective combat defender hull class (used for mitigation and class-gated abilities)"
                    style={{
                      ...overrideChipBase,
                      border: "1px solid var(--border)",
                      color: "var(--text-muted)",
                    }}
                  >
                    {effectiveHullClass}
                  </span>
                )}
                {effectiveFactionLabel && (
                  <span
                    title={`Auto-inferred faction/species: ${effectiveFactionLabel}`}
                    style={{
                      ...overrideChipBase,
                      border: "1px solid var(--border)",
                      background: "rgba(99, 179, 237, 0.12)",
                      color: "var(--text)",
                    }}
                  >
                    {effectiveFactionLabel}
                  </span>
                )}
                {hostileTraitLabels.map((trait) => (
                  <span
                    key={trait}
                    title={`Curated hostile sub-family tag: ${trait}`}
                    style={{
                      ...overrideChipBase,
                      border: "1px solid var(--border)",
                      background: "rgba(67, 181, 129, 0.12)",
                      color: "var(--text)",
                    }}
                  >
                    {trait}
                  </span>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>
      <div className="engagement-options">
        <SupportBuffSelect
          selected={selectedSupportBuffs}
          shipId={shipId}
          onChange={onSelectedSupportBuffsChange}
        />
        <ScenarioSelect
          value={enemyType}
          onChange={onEnemyTypeChange}
          inferredEnemyType={inferredEnemyType}
        />
        {onWaveDefenseChange && (
          <button
            type="button"
            className="wave-switch"
            aria-pressed={effectiveWaveActive}
            aria-label="Wave Defense mode"
            // Waves can come from the target or the override; the switch cannot turn those off.
            disabled={effectiveWaveActive && !waveDefense}
            onClick={() => onWaveDefenseChange(!waveDefense)}
            title="Use Wave Defense abilities together with the target’s combat type, faction and hull."
          >
            <Waves size={17} /> Wave Defense <span aria-hidden="true" />
          </button>
        )}
      </div>
      {!guided && (
        <div className="run-row">
          <div className="fight-count">
            <label>
              Fights per crew
              <input
                type="number"
                min={1}
                max={100000}
                value={fightDraft ?? simsPerCrew}
                onChange={(e) => {
                  const raw = e.currentTarget.value;
                  setFightDraft(raw);
                  if (raw)
                    onSimsPerCrewChange(
                      Math.min(100000, Math.max(1, Math.round(Number(raw)))),
                    );
                }}
                onBlur={() => setFightDraft(null)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") e.currentTarget.blur();
                }}
              />
            </label>
            <fieldset aria-label="Fight count shortcuts">
              {SIMS_PRESETS.map((n) => (
                <button
                  key={n}
                  type="button"
                  aria-pressed={simsPerCrew === n}
                  aria-label={`${n / 1000}k · Set fight iterations to ${n.toLocaleString()}`}
                  onClick={() => onSimsPerCrewChange(n)}
                >
                  {n / 1000}k
                </button>
              ))}
            </fieldset>
          </div>
          <div className="run-time">
            {estimate != null && (
              <span
                style={{ fontSize: "0.8rem", color: "var(--text-muted)" }}
                title={
                  estimate.chain_kills_target != null
                    ? `Worst case: charges every trial for the full ${estimate.chain_kills_target}-kill chain. Chains that fail early cost less.`
                    : undefined
                }
              >
                Est. ~
                {estimate.estimated_seconds >= 60
                  ? formatRunTime(estimate.estimated_seconds)
                  : `${estimate.estimated_seconds < 1 ? "<1" : estimate.estimated_seconds.toFixed(1)} s`}
                {formatEstimateQualifiers(estimate)}
              </span>
            )}
            {lastOptimizeDurationMs != null &&
              !loadingOptimize &&
              !loadingSim && (
                <span
                  style={{ fontSize: "0.8rem", color: "var(--text-muted)" }}
                >
                  Completed in{" "}
                  {lastOptimizeDurationMs >= 60_000
                    ? formatRunTime(lastOptimizeDurationMs / 1000)
                    : `${(lastOptimizeDurationMs / 1000).toFixed(1)} s`}
                </span>
              )}
            {onViewResults && !loadingSim && !loadingOptimize && (
              <button
                type="button"
                className="view-results"
                onClick={onViewResults}
              >
                <ArrowDownCircle size={15} /> View results
              </button>
            )}
          </div>
          <div className="workspace-actions">
            <button
              type="button"
              className="save-preset"
              onClick={onSavePreset}
              aria-label="Save as Preset"
              title="Save as Preset"
            >
              <Bookmark size={17} />
              <span>Save as Preset</span>
            </button>
            <button
              type="button"
              className="run-sim"
              onClick={onRunSim}
              disabled={loadingSim || loadingOptimize}
              aria-busy={loadingSim}
            >
              <Play size={16} />
              {loadingSim ? "Running simulation…" : "Run simulation"}
            </button>
            <button
              type="button"
              className="run-optimize"
              onClick={onRunOptimize}
              disabled={loadingSim || loadingOptimize}
              aria-busy={loadingOptimize}
            >
              <ScanSearch size={18} />
              {loadingOptimize
                ? optimizeProgress != null
                  ? `Optimizing… ${Math.round(optimizeProgress)}%`
                  : "Optimizing…"
                : "Run optimization"}
            </button>
          </div>
        </div>
      )}
      {loadingOptimize && !guided && (
        <div className="optimize-live" role="status">
          <progress
            max={100}
            value={optimizeProgress ?? undefined}
            aria-label="Optimization progress"
          />
          <span>
            {formatOptimizePhaseLabel(optimizePhase) ||
              (optimizeProgress == null
                ? "Waiting for progress"
                : "Optimizing")}
            {optimizeTotalCrews != null &&
              optimizeTotalCrews > 0 &&
              optimizeCrewsDone != null &&
              ` · ${optimizePhase === "genetic" ? "gen " : ""}${optimizeCrewsDone.toLocaleString()} / ${optimizeTotalCrews.toLocaleString()}`}
            {optimizeEtaSeconds != null && (
              <span className="optimize-live-eta">
                {" · ~"}
                {formatRunTime(optimizeEtaSeconds)} left
                {optimizePhase?.startsWith("portfolio_race_") &&
                  " in this round"}
              </span>
            )}
          </span>
          {optimizeStreamMode === "reconnecting" && (
            <span className="stream-retry">Reconnecting to live progress…</span>
          )}
          {optimizeStreamMode === "polling" && (
            <span>Polling for progress</span>
          )}
          {onViewResults && (
            <button type="button" onClick={onViewResults}>
              View progress
            </button>
          )}
          <button type="button" onClick={onCancelOptimize}>
            Cancel optimization
          </button>
        </div>
      )}
    </header>
  );
});
