import {
  ability,
  blueprints_required,
} from "../../../data/upstream/data-stfc-space/ships/697653604.json";
import type { ShipListItem } from "./api";
import type { LoopBestRecord } from "./loopsWorkspaceStorage";
import { SQUALL_DEFENSES_ID } from "./supportBuffs";

// The ship curves are level-indexed fractions of base. The refinery reward
// gates are tier-indexed (Scopely Update 81). See docs/TRANSOGEN.md.
export function squallProgress(tier: number, level: number) {
  function bonus(id: number) {
    const row = ability.find((a) => a.id === id);
    const rank = row?.values[level - 1];
    return row?.value_is_percentage && rank?.chance === 1 ? rank.value : null;
  }
  return {
    mining: bonus(2686586954),
    manipulators: bonus(2520552521),
    rareOffer: tier >= 5,
    chapel: tier >= 10,
  };
}

export const SQUALL_BLUEPRINTS = blueprints_required;

// Published 5 Aug 2025. Index by Squall tier, separately from ship level.
// The two Epic conversions and the Strongbox are three different offers.
export const REFINERY_SOURCE =
  "https://startrekfleetcommand.com/news/serene-squall-buffs-research-refinery/";
const payouts = {
  raw: [
    8, 12, 16, 21, 25, 30, 35, 40, 45, 51, 57, 63, 70, 77, 85, 94, 103, 113,
  ],
  loot: [6, 9, 12, 15, 19, 22, 26, 30, 34, 38, 42, 47, 53, 58, 64, 70, 77, 85],
  uncommon: [
    60, 78, 96, 114, 132, 156, 180, 210, 240, 270, 312, 360, 414, 480, 558, 648,
    762, 900,
  ],
  rare: [
    0, 0, 0, 0, 90, 102, 114, 129, 144, 162, 180, 201, 225, 252, 282, 315, 354,
    396,
  ],
  squallDust: [
    90, 117, 144, 171, 198, 234, 261, 297, 333, 369, 405, 450, 495, 549, 603,
    666, 729, 801,
  ],
  forgeDust: [
    16, 40, 64, 88, 112, 136, 160, 184, 208, 240, 264, 296, 328, 360, 392, 432,
    472, 512,
  ],
};
// The Strongbox grade is the offer's grade. Do not use the hull grade.
const partsByGrade = {
  3: [1200, 1400, 1600, 1800],
  4: [1500, 1600, 1700, 1800, 2000, 2100, 2300, 2400, 3000],
  5: [
    2000, 2200, 2300, 2500, 2700, 2900, 3100, 3400, 3700, 4100, 4500, 4900,
    5500, 6100,
  ],
  6: [
    2500, 2700, 2900, 3100, 3300, 3500, 3800, 4100, 4400, 4800, 5200, 5600,
    6100, 6700, 7300, 8000, 8900, 9800,
  ],
};

export function refineryAtTier(tier: number) {
  const i = tier - 1;
  if (!Number.isInteger(i) || i < 0 || i >= payouts.raw.length) return null;
  return {
    raw: payouts.raw[i],
    loot: payouts.loot[i],
    strongbox: {
      uncommon: payouts.uncommon[i],
      rare: payouts.rare[i],
      squallDust: payouts.squallDust[i],
      forgeDust: payouts.forgeDust[i],
      parts: Object.entries(partsByGrade).flatMap(([grade, values]) =>
        i < values.length ? [{ grade, count: values[i] }] : [],
      ),
    },
  };
}

// The in-game hourly rate already includes Haul, crew, research and node effects.
export function miningMinutes(remaining: number, hourly: number) {
  const minutes = Math.ceil((remaining * 60) / hourly);
  return Number.isSafeInteger(remaining) &&
    remaining >= 0 &&
    Number.isFinite(hourly) &&
    hourly > 0 &&
    Number.isSafeInteger(minutes)
    ? minutes
    : null;
}

export function blueprintClaimDays(owned: number) {
  return Number.isSafeInteger(owned) && owned >= 0
    ? Math.ceil(Math.max(0, SQUALL_BLUEPRINTS - owned) / 2)
    : null;
}

export function exchangeBalance(stock: number, cost: number) {
  if (
    !Number.isSafeInteger(stock) ||
    stock < 0 ||
    !Number.isSafeInteger(cost) ||
    cost <= 0
  )
    return null;
  return {
    shortfall: Math.max(0, cost - stock),
    exchanges: Math.floor(stock / cost),
    remainder: stock % cost,
  };
}

// Use only verified, comparable sortie means. A different grade drops a
// different currency, and raw mining yield cannot be inferred from kills.
export function bestTransogenSortie(
  records: readonly LoopBestRecord[],
  visible: ReadonlySet<string>,
  fingerprint: string | null,
  ship: ShipListItem | undefined,
  resource: string,
) {
  if (!fingerprint || !ship) return null;
  let best: { level: number; mean: number; kills: number } | null = null;
  for (const r of records) {
    const mean = r.chainExpectedLoot;
    if (
      r.inputFingerprint !== fingerprint ||
      !visible.has(r.targetId) ||
      r.shipId !== ship.id ||
      r.shipTier !== (ship.tier ?? 1) ||
      r.shipLevel !== (ship.level ?? 1) ||
      r.goalId !== "farming_loot" ||
      r.scenario?.waveDefense ||
      (r.scenario?.enemyType && r.scenario.enemyType !== "red_moving_space") ||
      r.chainLootResourceName !== resource ||
      !r.chainKillsTarget ||
      !Number.isSafeInteger(r.chainKillsTarget) ||
      r.chainKillsTarget < 1 ||
      (ship.id === "serene_squall" &&
        !r.scenario?.supportBuffs?.includes(SQUALL_DEFENSES_ID)) ||
      mean == null ||
      !Number.isFinite(mean) ||
      mean <= 0
    )
      continue;
    if (!best || mean > best.mean) {
      best = { level: r.targetLevel, mean, kills: r.chainKillsTarget };
    }
  }
  return best;
}
