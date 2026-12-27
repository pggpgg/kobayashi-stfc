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

export function formatLootPerHullTooltip(loot: LootPerHullSummary): string {
  const label = loot.resource_name ?? "Effective loot";
  const fmt = (n: number) =>
    loot.resource_name ? Math.round(n).toLocaleString() : n.toFixed(2);
  const lines = [
    `${label} / hull: ${fmt(loot.expected_loot_per_hull)} (95% CI: ${fmt(loot.expected_loot_per_hull_ci_low)}–${fmt(loot.expected_loot_per_hull_ci_high)})`,
    `Est. kills / hull: ${loot.expected_kills_per_hull.toFixed(2)} · Multiplier: ${loot.loot_multiplier.toFixed(2)}×`,
  ];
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
