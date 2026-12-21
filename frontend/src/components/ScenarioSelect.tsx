import {
  ENEMY_TYPE_OPTIONS,
  ENEMY_TYPE_OVERRIDE_OPTIONS,
  enemyTypeLabel,
} from "../lib/enemyTypes";

interface ScenarioSelectProps {
  /** Selected enemy_type override id, or "" for Auto (server infers from the target). */
  value: string;
  onChange: (id: string) => void;
  /** Auto-inferred base enemy_type for the currently selected hostile (e.g. "solo_armadas"). */
  inferredEnemyType?: string | null;
}

/**
 * Combat-scenario override picker. Drives officer eligibility filtering and combat mode override.
 * "Auto" leaves the scenario unset so the server infers it from the target (PvP / solo armada /
 * group armada / outpost / outpost retaliator / Q's Trial / mission boss / generic hostile).
 */
export function ScenarioSelect({
  value,
  onChange,
  inferredEnemyType = null,
}: ScenarioSelectProps) {
  const autoLabel = inferredEnemyType
    ? `Auto (${enemyTypeLabel(inferredEnemyType)})`
    : "Auto (from target)";
  // Keep `"waves"` selectable if a caller/state already holds it, otherwise prefer the dedicated toggle.
  const options =
    value === "waves" ? ENEMY_TYPE_OPTIONS : ENEMY_TYPE_OVERRIDE_OPTIONS;
  return (
    <label className="combat-mode">
      <span>Combat mode</span>
      <select
        aria-label="Combat mode override"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        title="Combat engagement mode — Auto infers from the selected target; override only when needed"
      >
        <option value="">{autoLabel}</option>
        {options.map((o) => (
          <option key={o.id} value={o.id}>
            {o.label}
          </option>
        ))}
      </select>
    </label>
  );
}
