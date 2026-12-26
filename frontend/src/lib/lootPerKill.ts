import type { CrewRecommendation } from "./api";

type Payout = NonNullable<CrewRecommendation["loot_per_kill"]>;

const amount = new Intl.NumberFormat(undefined, {
  notation: "compact",
  maximumFractionDigits: 2,
});

export function payoutAmount(loot: Payout, value: number) {
  return loot.resource_name ? amount.format(value) : `${value.toFixed(2)}×`;
}

export function payoutDetails(loot: Payout) {
  const fmt = (n: number) =>
    n.toLocaleString(undefined, { maximumFractionDigits: 2 });
  return [
    loot.resource_name ??
      "No catalog drop available. Values are multiples of one base drop.",
    `${fmt(loot.loot_per_kill)} on a win · ${fmt(loot.expected_loot_per_attempt)} per attempt`,
    `95% interval from win chance · ${fmt(loot.expected_loot_per_attempt_ci_low)}–${fmt(loot.expected_loot_per_attempt_ci_high)}`,
    `Base drop ${fmt(loot.base_drop_per_kill)} · ${loot.loot_multiplier.toFixed(2)}× loot`,
    ...(loot.cargo_capacity != null
      ? [
          `Cargo capacity ${fmt(loot.cargo_capacity)}${loot.cargo_capped ? " (full)" : ""}`,
        ]
      : []),
    ...(loot.loot_sources ?? []),
  ].join("\n");
}
