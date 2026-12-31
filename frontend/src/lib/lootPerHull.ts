import type { LootPerHullSummary } from "./api";

export function formatCompactLoot(value: number): string {
  if (!Number.isFinite(value)) return "—";
  if (value >= 1_000_000_000) return `${(value / 1_000_000_000).toFixed(2)}B`;
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(2)}M`;
  if (value >= 10_000) return `${(value / 1_000).toFixed(1)}k`;
  return Math.round(value).toLocaleString();
}

export function formatLootPerHullValue(loot: LootPerHullSummary): string {
  if (!Number.isFinite(loot.expected_loot_per_hull)) return "—";
  if (loot.resource_name) {
    return formatCompactLoot(loot.expected_loot_per_hull);
  }
  return loot.expected_loot_per_hull.toFixed(2);
}

/**
 * Estimate how many hostile kills are required to accumulate the claimed
 * `expected_loot_per_hull` payout at `base_drop_per_kill × loot_multiplier`
 * per kill. When cargo capacity caps the trip before hull runs out, this
 * reflects kills to reach the claimed (cargo-capped) loot rather than the
 * raw hull-survival kill ceiling (`expected_kills_per_hull`).
 */
export function estimateKillsForClaimedLoot(
  loot: LootPerHullSummary,
): number | null {
  if (
    !Number.isFinite(loot.expected_loot_per_hull) ||
    loot.expected_loot_per_hull < 0
  ) {
    return null;
  }
  if (loot.expected_loot_per_hull === 0) return 0;
  const perKill = loot.base_drop_per_kill * loot.loot_multiplier;
  if (Number.isFinite(perKill) && perKill > 0) {
    return loot.expected_loot_per_hull / perKill;
  }
  if (
    Number.isFinite(loot.expected_kills_per_hull) &&
    loot.expected_kills_per_hull >= 0
  ) {
    return loot.expected_kills_per_hull;
  }
  return null;
}

function formatKillsNumber(kills: number): string {
  if (kills >= 9.95) {
    return Math.round(kills).toLocaleString();
  }
  const rounded = kills.toFixed(1);
  return rounded.endsWith(".0") ? rounded.slice(0, -2) : rounded;
}

/** Short label for the estimated hostile kills required to hit the claimed loot. */
export function formatKillsForClaimedLoot(kills: number): string {
  if (!Number.isFinite(kills) || kills < 0) return "—";
  if (kills === 0) return "0 kills";
  if (kills < 0.05) return "<0.1 kills";
  const text = formatKillsNumber(kills);
  return `~${text} ${text === "1" ? "kill" : "kills"}`;
}

export function formatKillsForClaimedLootTooltip(
  loot: LootPerHullSummary,
  kills: number,
): string {
  const claimed = `${formatLootPerHullValue(loot)} ${loot.resource_name ?? "base loot"}`;
  const perKill = loot.base_drop_per_kill * loot.loot_multiplier;
  const perKillText =
    Number.isFinite(perKill) && perKill > 0
      ? loot.resource_name
        ? `${formatCompactLoot(perKill)} / kill`
        : `${perKill.toFixed(2)} / kill`
      : null;
  let summary = `Estimated hostile kills required to reach ${claimed}`;
  if (perKillText) {
    summary += ` (${perKillText})`;
  }
  if (
    Number.isFinite(loot.expected_kills_per_hull) &&
    loot.expected_kills_per_hull > 0 &&
    Math.abs(loot.expected_kills_per_hull - kills) >= 0.5
  ) {
    summary += ` · Hull survives ${formatKillsForClaimedLoot(loot.expected_kills_per_hull)}`;
  }
  return summary;
}

export function formatLootPerHullTooltip(loot: LootPerHullSummary): string {
  const label = loot.resource_name ?? "Effective loot";
  const fmt = (n: number) =>
    loot.resource_name ? Math.round(n).toLocaleString() : n.toFixed(2);
  const killsForLoot = estimateKillsForClaimedLoot(loot);
  const lines = [
    `${label} / hull: ${fmt(loot.expected_loot_per_hull)} (95% CI: ${fmt(loot.expected_loot_per_hull_ci_low)}–${fmt(loot.expected_loot_per_hull_ci_high)})`,
    `Est. kills / hull: ${loot.expected_kills_per_hull.toFixed(2)} · Multiplier: ${loot.loot_multiplier.toFixed(2)}×`,
  ];
  if (killsForLoot != null) {
    lines.push(
      `Est. kills for claimed loot: ${formatKillsForClaimedLoot(killsForLoot)}`,
    );
  }
  if (loot.resource_name) {
    lines.push(
      `Base drop/kill: ${Math.round(loot.base_drop_per_kill).toLocaleString()}`,
    );
  }
  if (loot.cargo_capacity != null) {
    lines.push(
      `Cargo capacity: ${Math.round(loot.cargo_capacity).toLocaleString()}${loot.cargo_capped ? " (cargo-capped)" : ""}`,
    );
  }
  if (loot.loot_sources && loot.loot_sources.length > 0) {
    lines.push(...loot.loot_sources);
  }
  return lines.join("\n");
}
