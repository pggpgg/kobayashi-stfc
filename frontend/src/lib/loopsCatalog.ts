import type {
  ChainGrindRequestBody,
  HostileListItem,
  OptimizationObjective,
} from "./api";
import { SQUALL_DEFENSES_ID, type SupportBuffId } from "./supportBuffs";

export type LoopGoalId =
  | "one_round"
  | "damage_dealt"
  | "no_hits"
  | "hull_remaining"
  | "kills_per_hull"
  | "loot_per_hull"
  | "farming_loot"
  | "loot_per_kill"
  | "smallest_ship";

/** Minimum lower 95% win-rate bound for both ranking and clearing a cheap hull. */
export const SMALLEST_SHIP_MIN_WIN_CI_LOW = 0.5;

export interface LoopGoal {
  id: LoopGoalId;
  label: string;
  shortLabel: string;
  description: string;
  /** Omitted for chain goals, which have their own simulation and ranking. */
  objective?: OptimizationObjective;
}

export const LOOP_GOALS: readonly LoopGoal[] = [
  {
    id: "one_round",
    objective: "round_one",
    label: "Maximize round-one kills",
    shortLabel: "R1 kill",
    description: "Find the crew most likely to win in the first round.",
  },
  {
    id: "damage_dealt",
    objective: "damage_dealt",
    label: "Maximize damage dealt",
    shortLabel: "Damage",
    description:
      "Maximize the average fraction of enemy hull removed, even when a kill is unlikely.",
  },
  {
    // Preserve existing win-first ladder records under their original storage key.
    id: "no_hits",
    objective: "win_rate",
    label: "Maximize win rate",
    shortLabel: "Win rate",
    description:
      "Maximize the chance of victory. Break ties by average hull remaining.",
  },
  {
    id: "hull_remaining",
    objective: "hull_remaining",
    label: "Maximize hull remaining",
    shortLabel: "Hull",
    description:
      "Maximize average hull remaining across all fights. Losses count as zero.",
  },
  {
    id: "kills_per_hull",
    label: "Optimize for repeat kills (survival)",
    shortLabel: "Grind",
    description:
      "Runs chain-grind simulation for consecutive kills with hull carrying over, maximizing chain completion rate and ending hull remaining.",
  },
  {
    id: "loot_per_hull",
    objective: "loot_per_hull",
    label: "Maximize loot per hull",
    shortLabel: "Loot per hull",
    description:
      "Maximize effective loot per trip (win chance × loot per kill over hull lost, smoothly capped by cargo hold) at single-fight speed. Ladder clearance uses win rate.",
  },
  {
    id: "loot_per_kill",
    objective: "loot_per_kill",
    label: "Max loot per kill",
    shortLabel: "Loot per kill",
    description:
      "Make limited armada tokens count. Rank crews by win chance × loot on a kill, including bonuses and cargo limits. A loss or stall earns zero. Ladder clearance uses win rate.",
  },
  {
    id: "farming_loot",
    label: "Optimize for farming loot",
    shortLabel: "Farming loot",
    description:
      "Rank crews by the chance of completing the chain, then by expected primary resource payout. Estimates include applicable officer, ship and research bonuses and cargo limits.",
  },
  {
    id: "smallest_ship",
    objective: "win_rate",
    label: "Rank by smallest viable ship",
    shortLabel: "Smallest ship",
    description:
      "Prefers the lowest tier, then level, with a 95% win-rate interval starting at 50% or higher. If none qualify, the highest win rate leads. Each run tests only the ship you select.",
  },
] as const;

export type LoopEngagement = "hostile" | "armada" | "solo_armada";
export type LoopShipPolicy = "required" | "recommended" | "open";

interface LoopSystem {
  id: number;
  name: string;
}

/**
 * Optional hostile sub-ladder within a loop (e.g. Hijacked D7 Class pursuit ships
 * vs regular roaming Augment Exile targets). The first entry is the default.
 */
export interface LoopHostileVariant {
  id: string;
  label: string;
  description?: string;
  hostilePatterns: readonly RegExp[];
  excludePatterns?: readonly RegExp[];
  shipClasses?: readonly string[];
  minLevel?: number;
  maxLevel?: number;
}

export type LoopDefinition = {
  id: string;
  /** Optional STFC UI species/faction tag rendered in gray ahead of the loop title. */
  speciesTag?: string;
  name: string;
  summary: string;
  progression: string;
  research?: string;
  engagement: LoopEngagement;
  minOps?: number;
  shipPolicy: LoopShipPolicy;
  specialtyShipIds: readonly string[];
  specialtyShipLabel?: string;
  goals: readonly LoopGoalId[];
  defaultGoalId?: LoopGoalId;
  /**
   * When true (e.g. group armadas evaluated solo for individual damage contribution),
   * climbing continues across contested rungs and rungs do not lock on non-kills.
   */
  climbContinuesOnContested?: boolean;
  sourceUrl?: string;
  /** Require a tagged, spawned target with positive catalog drops in every variant. */
  farmingHostileTag?: string;
  shipClasses?: readonly string[];
  minLevel?: number;
  maxLevel?: number;
  hostileVariants?: readonly LoopHostileVariant[];
} & (
  | {
      hostilePatterns: readonly RegExp[];
      excludePatterns?: readonly RegExp[];
      hostileSystems?: never;
    }
  | {
      hostilePatterns?: never;
      excludePatterns?: never;
      hostileSystems: ReadonlyMap<string, LoopSystem>;
    }
);

export const TRANSOGEN_LOOP_ID = "transogen";
export const EPIC_TRANSOGEN_LOOP_ID = "transogen-epic";

export function isTransogenLoop(id: string) {
  return id === TRANSOGEN_LOOP_ID || id === EPIC_TRANSOGEN_LOOP_ID;
}

export function loopSupportBuffs(
  loopId: string,
  shipId: string,
): SupportBuffId[] {
  return isTransogenLoop(loopId) && shipId === "serene_squall"
    ? [SQUALL_DEFENSES_ID]
    : [];
}

export const XINDI_AQUATIC_LOOP_ID = "xindi-aquatic";
export const XINDI_AQUATIC_ENHANCED_LOOP_ID = "xindi-aquatic-enhanced";
export const XINDI_REPTILIAN_LOOP_ID = "xindi-reptilian";
const XINDI_AQUATIC_ENHANCED_CRUISER = /xindi-aquatic enhanced cruiser/i;

const XINDI_REPTILIAN_WARSHIP_PATTERN = /^xindi-reptilian warship$/i;
const XINDI_REPTILIAN_WANTED_PATTERN = /^wanted xindi-reptilian warship$/i;
const XINDI_REPTILIAN_SCOUT_PATTERN = /^xindi-reptilian scout$/i;
const XINDI_REPTILIAN_PATTERNS: readonly RegExp[] = [
  XINDI_REPTILIAN_WARSHIP_PATTERN,
  XINDI_REPTILIAN_WANTED_PATTERN,
  XINDI_REPTILIAN_SCOUT_PATTERN,
];

const XINDI_REPTILIAN_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Xindi-Reptilians (L34–62)",
    description:
      "Combined ladder across Xindi-Reptilian Warships (L40–62), Wanted Warships (L41, L51, L61), and Scouts (L34–35).",
    hostilePatterns: XINDI_REPTILIAN_PATTERNS,
  },
  {
    id: "warship-battleship",
    label: "Xindi-Reptilian Warship — Battleship (L40–62)",
    hostilePatterns: [XINDI_REPTILIAN_WARSHIP_PATTERN],
    shipClasses: ["battleship"],
  },
  {
    id: "warship-explorer",
    label: "Xindi-Reptilian Warship — Explorer (L40–62)",
    hostilePatterns: [XINDI_REPTILIAN_WARSHIP_PATTERN],
    shipClasses: ["explorer"],
  },
  {
    id: "warship-interceptor",
    label: "Xindi-Reptilian Warship — Interceptor (L40–62)",
    hostilePatterns: [XINDI_REPTILIAN_WARSHIP_PATTERN],
    shipClasses: ["interceptor"],
  },
  {
    id: "wanted",
    label: "Wanted Xindi-Reptilian Warship — Survey (L41, L51, L61)",
    description:
      "High-payout Wanted Xindi-Reptilian Warships dropping Xindi Scraps.",
    hostilePatterns: [XINDI_REPTILIAN_WANTED_PATTERN],
    shipClasses: ["survey"],
  },
  {
    id: "scout",
    label: "Xindi-Reptilian Scout (L34–35)",
    hostilePatterns: [XINDI_REPTILIAN_SCOUT_PATTERN],
  },
];

export const BORG_SOLO_ARMADAS_LOOP_ID = "borg-solo-armadas";
export const SS_REVENANT_Q_CONTINUUM_LOOP_ID =
  "ss-revenant-q-continuum-solo-armadas";
export const QC_CONTINUUM_GROUP_ARMADAS_LOOP_ID = "qc-continuum-group-armadas";
export const QC_CONTINUUM_CHAOS_MODULE_LOOP_ID = "qc-continuum-chaos-module";
export const MU_OMEGA_TRELLIUM_LOOP_ID = "mu-omega-trellium";
const BORG_TYPE_03_0_PATTERN = /^borg type 03\.0$/i;
const BORG_TYPE_03_1_PATTERN = /^borg type 03\.1$/i;
const BORG_TYPE_03_2_PATTERN = /^borg type 03\.2$/i;
const BORG_TYPE_03_PATTERN = /^borg type 03\.[012]$/i;
const SS_REVENANT_BORG_TYPE_03_PATTERNS: readonly RegExp[] = [
  BORG_TYPE_03_0_PATTERN,
  BORG_TYPE_03_1_PATTERN,
  BORG_TYPE_03_2_PATTERN,
];

const ASSIMILATED_CORYN_PATTERN = /^assimilated coryn-class$/i;
const ASSIMILATED_PROHIBITOR_PATTERN = /^assimilated prohibitor-class$/i;
const ASSIMILATED_FROHMUN_PATTERN = /^assimilated frohmun-class$/i;
const QC_CHAOS_MODULE_PATTERNS: readonly RegExp[] = [
  ASSIMILATED_CORYN_PATTERN,
  ASSIMILATED_PROHIBITOR_PATTERN,
  ASSIMILATED_FROHMUN_PATTERN,
];

const QC_CHAOS_MODULE_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Q-Continuum Hostiles (L38–70)",
    description:
      "Combined ladder across Assimilated Coryn-class (Explorer), Prohibitor-class (Interceptor), and Frohmun-class (Battleship) dropping Chaos Modules across levels 38–70.",
    hostilePatterns: QC_CHAOS_MODULE_PATTERNS,
  },
  {
    id: "assimilated-coryn",
    label: "Assimilated Coryn-class — Explorer (L38–70)",
    description:
      "Explorer (Hostile Morale & Isolytic Damage). Drops Chaos Modules across levels 38–70.",
    hostilePatterns: [ASSIMILATED_CORYN_PATTERN],
    shipClasses: ["explorer"],
  },
  {
    id: "assimilated-prohibitor",
    label: "Assimilated Prohibitor-class — Interceptor (L38–70)",
    description:
      "Interceptor (Hull Breach & Crit Chance stacking). Drops Chaos Modules across levels 38–70.",
    hostilePatterns: [ASSIMILATED_PROHIBITOR_PATTERN],
    shipClasses: ["interceptor"],
  },
  {
    id: "assimilated-frohmun",
    label: "Assimilated Frohmun-class — Battleship (L38–70)",
    description:
      "Battleship (Burning & Weapon Damage stacking). Drops Chaos Modules across levels 38–70.",
    hostilePatterns: [ASSIMILATED_FROHMUN_PATTERN],
    shipClasses: ["battleship"],
  },
];

const MU_OMEGA_IMPERIAL_CRUISER_PATTERN =
  /^imperial starfleet capital cruiser$/i;
const MU_OMEGA_IMPERIAL_ANNIHILATOR_PATTERN =
  /^imperial starfleet Ω-annihilator$/i;
const MU_OMEGA_IMPERIAL_WARSHIP_PATTERN = /^imperial starfleet Ω-warship$/i;
const MU_OMEGA_ROMULAN_PATTERN =
  /^romulan republic Ω-(cruiser|devastator|sentry)$/i;
const MU_OMEGA_ALLIANCE_PATTERN = /^alliance Ω-(bird-of-prey|recon|warbird)$/i;
const MU_OMEGA_VETERAN_GALOR_PATTERN = /^alliance veteran Ω-galor-class$/i;
const MU_OMEGA_TRELLIUM_PATTERNS: readonly RegExp[] = [
  MU_OMEGA_IMPERIAL_CRUISER_PATTERN,
  MU_OMEGA_IMPERIAL_ANNIHILATOR_PATTERN,
  MU_OMEGA_IMPERIAL_WARSHIP_PATTERN,
  MU_OMEGA_ROMULAN_PATTERN,
  MU_OMEGA_ALLIANCE_PATTERN,
  MU_OMEGA_VETERAN_GALOR_PATTERN,
];

const MU_OMEGA_TRELLIUM_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All MU Omega-Trellium Hostiles (L40–70)",
    description:
      "Combined ladder across Imperial Starfleet, Romulan Republic, and Alliance Ω hostiles dropping Raw Omega-Trellium across levels 40–70.",
    hostilePatterns: MU_OMEGA_TRELLIUM_PATTERNS,
  },
  {
    id: "battleship",
    label: "Battleships (L40–70)",
    description:
      "Omega-Trellium Battleships (combat-triangle advantage for the Explorer-class NSEA Protector).",
    hostilePatterns: MU_OMEGA_TRELLIUM_PATTERNS,
    shipClasses: ["battleship"],
  },
  {
    id: "explorer",
    label: "Explorers (L40–70)",
    description:
      "Omega-Trellium Explorers (Capital Cruiser, Ω-Cruiser, Ω-Recon, and Veteran Ω-Galor-class).",
    hostilePatterns: MU_OMEGA_TRELLIUM_PATTERNS,
    shipClasses: ["explorer"],
  },
  {
    id: "interceptor",
    label: "Interceptors (L40–70)",
    description:
      "Omega-Trellium Interceptors (Ω-Annihilator, Ω-Sentry, Ω-Bird-of-Prey, and Veteran Ω-Galor-class).",
    hostilePatterns: MU_OMEGA_TRELLIUM_PATTERNS,
    shipClasses: ["interceptor"],
  },
  {
    id: "imperial",
    label: "Imperial Starfleet Ω (L40, 45, 51, 55, 65)",
    hostilePatterns: [
      MU_OMEGA_IMPERIAL_CRUISER_PATTERN,
      MU_OMEGA_IMPERIAL_ANNIHILATOR_PATTERN,
      MU_OMEGA_IMPERIAL_WARSHIP_PATTERN,
    ],
  },
  {
    id: "romulan",
    label: "Romulan Republic Ω (L48)",
    hostilePatterns: [MU_OMEGA_ROMULAN_PATTERN],
  },
  {
    id: "alliance",
    label: "Alliance Ω — Recon / Bird-of-Prey / Warbird (L48–70)",
    hostilePatterns: [MU_OMEGA_ALLIANCE_PATTERN],
  },
  {
    id: "alliance-veteran",
    label: "Alliance Veteran Ω-Galor-class (L48–70)",
    hostilePatterns: [MU_OMEGA_VETERAN_GALOR_PATTERN],
  },
];

const BORG_POLYGON_1_0_PATTERN = /^borg polygon 1\.0$/i;
const BORG_POLYGON_1_1_PATTERN = /^borg polygon 1\.1$/i;
const BORG_POLYGON_1_2_PATTERN = /^borg polygon 1\.2$/i;
const BORG_POLYGON_PATTERN = /^borg polygon 1\.[012]$/i;
const QC_BORG_POLYGON_PATTERNS: readonly RegExp[] = [
  BORG_POLYGON_1_0_PATTERN,
  BORG_POLYGON_1_1_PATTERN,
  BORG_POLYGON_1_2_PATTERN,
];

const QC_BORG_POLYGON_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Borg Polygon (1.0, 1.1 & 1.2)",
    description:
      "Combined ladder across Borg Polygon 1.0 (L42–50), Borg Polygon 1.1 (L44–60), and Borg Polygon 1.2 (L54–70).",
    hostilePatterns: QC_BORG_POLYGON_PATTERNS,
  },
  {
    id: "borg-polygon-1-0",
    label: "Borg Polygon 1.0 (L42–50)",
    description:
      "Defense Protocol α (Cutting Beam) & 20-round limit. Group armada dropping Borg Polygon Group Armada Credits across levels 42–50.",
    hostilePatterns: [BORG_POLYGON_1_0_PATTERN],
  },
  {
    id: "borg-polygon-1-1",
    label: "Borg Polygon 1.1 (L44–60)",
    description:
      "Defense Protocol α & β (+30,000 Apex Barrier) & 20-round limit. Group armada dropping Borg Polygon Group Armada Credits across levels 44–60.",
    hostilePatterns: [BORG_POLYGON_1_1_PATTERN],
  },
  {
    id: "borg-polygon-1-2",
    label: "Borg Polygon 1.2 (L54–70)",
    description:
      "Defense Protocol α, β & γ (+30,000 Apex Barrier, +400% Weapon Shots) & 20-round limit. Group armada dropping Borg Polygon Group Armada Credits across levels 54–70.",
    hostilePatterns: [BORG_POLYGON_1_2_PATTERN],
  },
];

const SS_REVENANT_BORG_TYPE_03_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Borg Type 03 (03.0, 03.1 & 03.2)",
    description:
      "Combined ladder across Borg Type 03.0 (L42–50), Borg Type 03.1 (L44–60), and Borg Type 03.2 (L54–70).",
    hostilePatterns: SS_REVENANT_BORG_TYPE_03_PATTERNS,
  },
  {
    id: "borg-type-03-0",
    label: "Borg Type 03.0 (L42–50)",
    description:
      "Defense Protocol α (Cutting Beam). 1v1 solo armada dropping Borg Type 03 Solo Armada Credits across levels 42–50.",
    hostilePatterns: [BORG_TYPE_03_0_PATTERN],
  },
  {
    id: "borg-type-03-1",
    label: "Borg Type 03.1 (L44–60)",
    description:
      "Defense Protocol α & β (+30,000 Apex Barrier). 1v1 solo armada dropping Borg Type 03 Solo Armada Credits across levels 44–60.",
    hostilePatterns: [BORG_TYPE_03_1_PATTERN],
  },
  {
    id: "borg-type-03-2",
    label: "Borg Type 03.2 (L54–70)",
    description:
      "Defense Protocol α, β & γ (+30,000 Apex Barrier, +400% Weapon Shots). 1v1 solo armada dropping Borg Type 03 Solo Armada Credits across levels 54–70.",
    hostilePatterns: [BORG_TYPE_03_2_PATTERN],
  },
];

const GORN_HUNTER_VARIANTS: LoopHostileVariant[] = [
  {
    id: "acrocanth",
    label: "Acrocanth (Battleship)",
    hostilePatterns: [/^acrocanth$/i],
  },
  {
    id: "macronyx",
    label: "Macronyx (Interceptor)",
    hostilePatterns: [/^macronyx$/i],
  },
  { id: "pteran", label: "Pteran (Explorer)", hostilePatterns: [/^pteran$/i] },
];
const GORN_HUNTER_PATTERNS = GORN_HUNTER_VARIANTS.flatMap(
  (variant) => variant.hostilePatterns,
);

const POLARON_PROTOTYPE_PATTERNS: readonly RegExp[] = [
  /^(federation|klingon|romulan) polaron prototype/i,
];

const POLARON_PROTOTYPE_FACTIONS = [
  { id: "fed", label: "Federation", pattern: /^federation polaron prototype/i },
  { id: "klingon", label: "Klingon", pattern: /^klingon polaron prototype/i },
  { id: "romulan", label: "Romulan", pattern: /^romulan polaron prototype/i },
] as const;

const COMBAT_TRIANGLE_CLASSES = [
  { id: "battleship", label: "Battleship" },
  { id: "explorer", label: "Explorer" },
  { id: "interceptor", label: "Interceptor" },
] as const;

const POLARON_PROTOTYPE_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Polaron Prototypes",
    description:
      "Combined ladder across Federation, Klingon, and Romulan Polaron Prototypes (levels 51–80).",
    hostilePatterns: POLARON_PROTOTYPE_PATTERNS,
  },
  ...POLARON_PROTOTYPE_FACTIONS.flatMap((faction) =>
    COMBAT_TRIANGLE_CLASSES.map((shipClass) => ({
      id: `${faction.id}-${shipClass.id}`,
      label: `${faction.label} ${shipClass.label} (Polaron Prototype)`,
      hostilePatterns: [faction.pattern],
      shipClasses: [shipClass.id],
    })),
  ),
];

const POLARON_SOLO_PATTERNS = [
  /^(federation|klingon|romulan) polaron solo squadron\b/i,
];

const POLARON_ARMADA_PATTERNS: readonly RegExp[] = [
  /^(federation|klingon|romulan) polaron war (open )?stronghold/i,
];

const POLARON_ARMADA_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Polaron War Strongholds",
    description:
      "Combined ladder across Federation, Klingon, and Romulan Polaron War Strongholds and Open Strongholds.",
    hostilePatterns: POLARON_ARMADA_PATTERNS,
  },
  {
    id: "stronghold",
    label: "Polaron War Strongholds",
    description:
      "Alliance Polaron War Strongholds (Federation, Klingon, and Romulan).",
    hostilePatterns: [/^(federation|klingon|romulan) polaron war stronghold/i],
  },
  {
    id: "open-stronghold",
    label: "Polaron War Open Strongholds",
    description:
      "Open Polaron War Strongholds (Federation, Klingon, and Romulan).",
    hostilePatterns: [
      /^(federation|klingon|romulan) polaron war open stronghold/i,
    ],
  },
  {
    id: "fed",
    label: "Federation Polaron War Strongholds",
    hostilePatterns: [/^federation polaron war (open )?stronghold/i],
  },
  {
    id: "klingon",
    label: "Klingon Polaron War Strongholds",
    hostilePatterns: [/^klingon polaron war (open )?stronghold/i],
  },
  {
    id: "romulan",
    label: "Romulan Polaron War Strongholds",
    hostilePatterns: [/^romulan polaron war (open )?stronghold/i],
  },
];

const ACTIAN_CHRYSALIS_PATTERN = /^actian chrysalis\b/i;
const ACTIAN_APEX_PATTERN = /^actian apex\b/i;
const ACTIAN_INSTIGATOR_PATTERN = /^actian instigator\b/i;
const ACTIAN_PATTERNS: readonly RegExp[] = [
  ACTIAN_CHRYSALIS_PATTERN,
  ACTIAN_APEX_PATTERN,
  ACTIAN_INSTIGATOR_PATTERN,
];

const ACTIAN_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Actian Hostiles (L28–52)",
    description:
      "Combined ladder across Actian Chrysalis (L33–49), Actian Apex (L33–49), and Actian Instigator (L28–52).",
    hostilePatterns: ACTIAN_PATTERNS,
  },
  {
    id: "chrysalis",
    label: "Actian Chrysalis — Explorer (L33–49)",
    description:
      "Actian Chrysalis Explorers across levels 33–49; standard roaming Actian Venom targets.",
    hostilePatterns: [ACTIAN_CHRYSALIS_PATTERN],
    shipClasses: ["explorer"],
  },
  {
    id: "apex",
    label: "Actian Apex — Interceptor (L33–49)",
    description:
      "Actian Apex Interceptors across levels 33–49; higher Actian Venom payout.",
    hostilePatterns: [ACTIAN_APEX_PATTERN],
    shipClasses: ["interceptor"],
  },
  {
    id: "instigator",
    label: "Actian Instigator — Explorer (L28–52)",
    description: "Actian Instigator Explorers across levels 28–52.",
    hostilePatterns: [ACTIAN_INSTIGATOR_PATTERN],
    shipClasses: ["explorer"],
  },
];

const AGGREGATION_PATTERNS: readonly RegExp[] = [/^aggregation\b/i];

const AGGREGATION_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Aggregation Hostiles (L45–70)",
    description:
      "Combined ladder across all Aggregation hostiles (Pawns, Capos, Exploiters, Underbosses, and Extractors ★ across levels 45–70).",
    hostilePatterns: AGGREGATION_PATTERNS,
  },
  {
    id: "g4",
    label: "All G4 Hostiles (L45–49)",
    description:
      "G4 Aggregation hostiles across levels 45–49 (Aggregation Pawns and Extractors ★).",
    hostilePatterns: AGGREGATION_PATTERNS,
    minLevel: 45,
    maxLevel: 49,
  },
  {
    id: "g5",
    label: "All G5 Hostiles (L51–59)",
    description:
      "G5 Aggregation hostiles across levels 51–59 (Aggregation Capos and Extractors ★).",
    hostilePatterns: AGGREGATION_PATTERNS,
    minLevel: 51,
    maxLevel: 59,
  },
  {
    id: "g6",
    label: "All G6 Hostiles (L61–70)",
    description:
      "G6 Aggregation hostiles across levels 61–70 (Aggregation Exploiters, Underbosses, and Extractors ★).",
    hostilePatterns: AGGREGATION_PATTERNS,
    minLevel: 61,
    maxLevel: 70,
  },
  {
    id: "battleship",
    label: "Battleships (L45–70)",
    description:
      "Aggregation Battleships across levels 45–70 (Pawns, Capos, Exploiters, and Underbosses).",
    hostilePatterns: AGGREGATION_PATTERNS,
    shipClasses: ["battleship"],
  },
  {
    id: "interceptor",
    label: "Interceptors (L45–70)",
    description:
      "Aggregation Interceptors across levels 45–70 (Pawns, Capos, Exploiters, and Underbosses).",
    hostilePatterns: AGGREGATION_PATTERNS,
    shipClasses: ["interceptor"],
  },
  {
    id: "explorer",
    label: "Explorers (L45–70)",
    description:
      "Aggregation Explorers across levels 45–70 (Pawns, Capos, Exploiters, and Underbosses).",
    hostilePatterns: AGGREGATION_PATTERNS,
    shipClasses: ["explorer"],
  },
  {
    id: "extractor-survey",
    label: "Aggregation Extractor ★ — Survey (L47–70)",
    description: "Aggregation Extractor ★ Surveys across levels 47–70.",
    hostilePatterns: [/^aggregation extractor\b/i],
    shipClasses: ["survey"],
  },
];

const ACADEMY_SPACE_PATTERNS: readonly RegExp[] = [
  /^academy training drone(\s*⇔)?$/i,
];

const ACADEMY_DRONE_VARIANTS: LoopHostileVariant[] = [
  {
    id: "all",
    label: "All Academy Training Drones (L61–80)",
    description:
      "Spawned Academy Space targets across all 20 systems (Itraneia L61 to Yirohef L80) dropping 6★ and 7★ Training Merits.",
    hostilePatterns: ACADEMY_SPACE_PATTERNS,
  },
  {
    id: "battleship",
    label: "Battleship — Apex Defense (+10k/20k Barrier)",
    description:
      "Academy Training Drone (Battleship): Critical Training (+5,000% Crit Damage/Floor), +1,000% Isolytic Defense, and +10,000 (L61–70) / +20,000 (L71–80) Apex Barrier.",
    hostilePatterns: [/^academy training drone$/i],
    shipClasses: ["battleship"],
  },
  {
    id: "explorer",
    label: "Explorer — Isolytic Simulator (Isolytic only)",
    description:
      "Academy Training Drone (Explorer): Critical Training (+5,000% Crit Damage/Floor), +1,000% Isolytic Defense, and takes only Isolytic Damage.",
    hostilePatterns: [/^academy training drone$/i],
    shipClasses: ["explorer"],
  },
  {
    id: "interceptor",
    label: "Interceptor — Apex Offense (+50%/+100% Shred)",
    description:
      "Academy Training Drone (Interceptor): Critical Training (+5,000% Crit Damage/Floor), +1,000% Isolytic Defense, and +50% (L61–70) / +100% (L71–80) Apex Shred.",
    hostilePatterns: [/^academy training drone$/i],
    shipClasses: ["interceptor"],
  },
  {
    id: "survey",
    label: "Survey ⇔ — Critical Defense (50k Crit Mit, 2× Merits)",
    description:
      "Academy Training Drone ⇔ (Survey): Critical Training (+5,000% Crit Damage/Floor), +1,000% Isolytic Defense, 50,000 Critical Mitigation against player crits, and 2× Training Merits.",
    hostilePatterns: [/^academy training drone\s*⇔$/i],
    shipClasses: ["survey"],
  },
];

export function loopIdForSavedTarget(
  loopId: string,
  targetName: string,
): string {
  if (
    loopId === XINDI_AQUATIC_LOOP_ID &&
    XINDI_AQUATIC_ENHANCED_CRUISER.test(targetName)
  ) {
    return XINDI_AQUATIC_ENHANCED_LOOP_ID;
  }
  if (loopId === BORG_SOLO_ARMADAS_LOOP_ID) {
    if (BORG_TYPE_03_PATTERN.test(targetName)) {
      return SS_REVENANT_Q_CONTINUUM_LOOP_ID;
    }
    if (BORG_POLYGON_PATTERN.test(targetName)) {
      return QC_CONTINUUM_GROUP_ARMADAS_LOOP_ID;
    }
  }
  return loopId;
}

/** Split a loop display name into its optional gray STFC species tag and remainder. */
export function splitLoopName(
  loop: Pick<LoopDefinition, "name" | "speciesTag">,
): {
  speciesTag: string | null;
  remainder: string;
} {
  if (!loop.speciesTag) {
    return { speciesTag: null, remainder: loop.name };
  }
  const prefix = `${loop.speciesTag} `;
  return {
    speciesTag: loop.speciesTag,
    remainder: loop.name.startsWith(prefix)
      ? loop.name.slice(loop.speciesTag.length)
      : ` ${loop.name}`,
  };
}

export function movedLoopNameForSavedTarget(
  loopId: string,
  targetName: string,
): string | null {
  const destinationId = loopIdForSavedTarget(loopId, targetName);
  if (destinationId === loopId) return null;
  return (
    LOOP_CATALOG.find((loop) => loop.id === destinationId)?.name ??
    destinationId
  );
}

const ALL_GOALS: readonly LoopGoalId[] = [
  "one_round",
  "damage_dealt",
  "no_hits",
  "hull_remaining",
  "kills_per_hull",
  "loot_per_hull",
  "farming_loot",
  "loot_per_kill",
  "smallest_ship",
];

/**
 * Default chain-grind API parameters for chain-backed loop goals.
 * - `kills_per_hull`: repeat-kill survival (`min_hull_damage` — real ending hull %).
 * - `farming_loot`: expected resource payout (`max_expected_loot` — drops, bonuses & cargo).
 */
export function chainGrindForLoopGoal(
  goalId: LoopGoalId,
  killsTarget = 5,
): ChainGrindRequestBody | undefined {
  if (goalId === "kills_per_hull") {
    return {
      enabled: true,
      kills_target: killsTarget,
      secondary: "min_hull_damage",
    };
  }
  if (goalId === "farming_loot") {
    return {
      enabled: true,
      kills_target: killsTarget,
      secondary: "max_expected_loot",
    };
  }
  return undefined;
}

/**
 * Patterns that are allowed to match zero hostiles in the installed catalog,
 * because the content is not published upstream yet — keyed by loop id, holding
 * indices into that loop's `hostilePatterns`.
 *
 * Everything *not* listed here must match at least one hostile or
 * `loopsCatalog.test.ts` fails. That distinction matters: a pattern matching
 * nothing is normally a typo (see `apex-raiders`, which shipped as "Apex Raider"
 * and silently rendered an empty ladder), but Klingon and Romulan War Armadas
 * genuinely do not exist in the community catalog — only six armada families do.
 * Without this split the liveness test would have to choose between failing on
 * legitimate future-proofing and missing real typos.
 */
export const FUTURE_PATTERN_EXEMPTIONS: Record<string, readonly number[]> = {
  // 1 = /klingon war armada/i, 2 = /romulan war armada/i
  "faction-armadas": [1, 2],
};

/**
 * Ladders resolve against the installed hostile catalog. Name patterns include
 * new levels added to a family on refresh. Farming ladders can also require
 * spawn and loot metadata. Hand-picked system ladders use exact hostile IDs.
 */
export const LOOP_CATALOG: readonly LoopDefinition[] = [
  {
    id: "faction-armadas",
    speciesTag: "FED",
    name: "FED War Armadas",
    // Only Federation War Armadas are published upstream today; the Klingon and
    // Romulan patterns below are kept for when they appear but currently resolve
    // nothing, so the summary must not promise them.
    summary: "War armada progression. Federation targets only in current data.",
    progression: "Faction credits, reputation, materials, and ship progression",
    engagement: "armada",
    hostilePatterns: [
      /federation war armada/i,
      /klingon war armada/i,
      /romulan war armada/i,
    ],
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel: "Bring the strongest suitable armada ship",
    goals: ALL_GOALS,
  },
  {
    id: "actian",
    speciesTag: "ACT",
    name: "ACT Venom Mantis",
    summary: "Hunt the Actian Brood and climb from Chrysalis to Apex targets.",
    progression: "Actian Venom, Syndicate XP, and SNW officer sourcing",
    engagement: "hostile",
    minOps: 33,
    hostilePatterns: ACTIAN_PATTERNS,
    hostileVariants: ACTIAN_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["mantis"],
    specialtyShipLabel: "Mantis",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/update-45-patch-notes/",
  },
  {
    id: "jem-hadar",
    speciesTag: "DOM",
    name: "DOM Jem’Hadar USS Defiant",
    summary: "Dominion hostiles and solo-armada progression in Dominion space.",
    progression:
      "Bajoran faction store, favors, Edicts, and Defiant progression",
    engagement: "hostile",
    minOps: 34,
    hostilePatterns: [/jem['’]?hadar/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["uss_defiant"],
    specialtyShipLabel:
      "Defiant for its loop bonuses; strongest ship for hostiles",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/update-47-deep-space-nine-pt-2/",
  },
  {
    id: "swarm",
    speciesTag: "SWM",
    name: "SWM Swarm Franklin / Franklin-A",
    summary: "Daily and weekly Swarm hostile progression.",
    progression: "Frequency modulators and Franklin / Franklin-A upgrades",
    engagement: "hostile",
    minOps: 17,
    hostilePatterns: [/swarm (cluster|aggress?or|horde)/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["uss_franklin", "uss_franklin_a"],
    specialtyShipLabel: "Franklin or Franklin-A",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/patch-29-release-notes/",
  },
  {
    id: "freebooter",
    speciesTag: "EBRG",
    name: "EBRG Freebooters",
    summary: "Ex-Borg space hostiles across the combat triangle.",
    progression: "Ex-Borg reputation, store rewards, and efficiency research",
    engagement: "hostile",
    minOps: 38,
    hostilePatterns: [/freebooter/i],
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel: "Use your strongest appropriate ship",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/update-52-patch-notes/",
  },
  {
    id: "borg-probes",
    speciesTag: "BRG",
    name: "BRG Probes Vi’Dar / Talios",
    summary: "Tactical Probe hunting in Borg systems.",
    progression: "Inert nanoprobes, Borg officers, and Vi’Dar progression",
    engagement: "hostile",
    minOps: 25,
    hostilePatterns: [/borg (drone|assailant|tactical probe)/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["vi_dar", "vi_dar_talios"],
    specialtyShipLabel: "Vi’Dar or Vi’Dar Talios",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/patch-16-release-notes/",
  },
  {
    id: "eclipse",
    speciesTag: "ECP",
    name: "ECP Exchange Convoys Stella",
    // `/eclipse/i` matched nothing in the installed catalog — Eclipse hostiles are
    // not published under that name upstream — so the loop is named for what it
    // actually resolves rather than implying Eclipse targets are listed.
    summary: "Exchange transport, bank, and vault targets in Rogue space.",
    progression: "Eclipse security codes, Rogue research, and Stella particles",
    engagement: "hostile",
    minOps: 27,
    hostilePatterns: [/exchange (transport|bank|vault)/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["stella"],
    specialtyShipLabel: "Stella",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/patch-d20-release-notes/",
  },
  {
    id: "voyager",
    speciesTag: "DQ",
    name: "DQ Hirogen & Species 8472 USS Voyager",
    summary:
      "Hirogen hunting and revealed Species 8472 targets in the Delta Quadrant.",
    progression:
      "Hirogen relics, biotoxins, anomaly samples, and Voyager parts",
    engagement: "hostile",
    minOps: 34,
    hostilePatterns: [/hirogen/i, /species 8472/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["uss_voyager"],
    specialtyShipLabel: "Voyager",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/update-55-voyager-part-2/",
  },
  {
    id: "texas-class",
    speciesTag: "DAL",
    name: "DAL Texas-Class Monaveen",
    summary: "Texas-class hostiles and Automated Shipyard progression.",
    progression: "Queen’s Favors, Monaveen items, and Shipyard directives",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: [/texas-class/i, /automated shipyard/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["monaveen"],
    specialtyShipLabel: "Monaveen",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/update-58-lower-decks-ii-part-1/",
  },
  {
    id: "gorn-hunters",
    speciesTag: "GOR",
    name: "GOR Isomatter Gorn Eviscerator",
    summary:
      "Hunt Acrocanth, Macronyx, and Pteran from Pentasto (40) to Rioha (70). All three take only Isolytic Damage.",
    progression:
      "Refine Volatile Isomatter for officer shards, artifact pieces, and materials. Owning the Eviscerator unlocks Apex Isomatter exchanges for Eviscerator Parts, Apex Recruits, Apex Ship Parts, and Cephalocasque shards.",
    research:
      "Spend Eviscerator Parts on Volatile Augmentation (ship tier) and Volatile Optimization (R&D 46+) to earn more Volatile Isomatter, or on Eviscerator Warp Boost (R&D 40+) to reach farther systems.",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: GORN_HUNTER_PATTERNS,
    farmingHostileTag: "gorn_hunter",
    hostileVariants: [
      {
        id: "all",
        label: "All three Gorn Hunters",
        hostilePatterns: GORN_HUNTER_PATTERNS,
      },
      ...GORN_HUNTER_VARIANTS,
    ],
    shipPolicy: "recommended",
    specialtyShipIds: ["gorn_eviscerator"],
    specialtyShipLabel:
      "The Eviscerator’s Hunt the Hunters adds Isolytic Damage and Rigorous Extraction boosts Apex Isomatter. Another ship with Isolytic Damage can hunt here. Axion Plasma powers the Eviscerator’s Spatial Rip.",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/a-new-threat-in-star-trek-fleet-command-the-gorn-hunter-hostiles/",
  },
  {
    id: XINDI_AQUATIC_LOOP_ID,
    speciesTag: "Xindi-Aquatic",
    name: "Xindi-Aquatic Enterprise NX-01",
    summary: "Regular cruisers and scouts for the NX-01.",
    progression: "NX-01 refinery, ship upgrades, and Ex-Borg extension rewards",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: [/xindi-aquatic/i],
    excludePatterns: [XINDI_AQUATIC_ENHANCED_CRUISER],
    shipPolicy: "required",
    specialtyShipIds: ["enterprise_nx_01"],
    specialtyShipLabel: "Enterprise NX-01",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/enterprise-nx-01/",
  },
  {
    id: XINDI_AQUATIC_ENHANCED_LOOP_ID,
    speciesTag: "Xindi-Aquatic",
    name: "Xindi-Aquatic Enhanced Cruisers Enterprise NX-01",
    summary: "Enhanced battleships for the NX-01.",
    progression: "NX-01 refinery, ship upgrades, and Ex-Borg extension rewards",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: [XINDI_AQUATIC_ENHANCED_CRUISER],
    shipPolicy: "required",
    specialtyShipIds: ["enterprise_nx_01"],
    specialtyShipLabel: "Enterprise NX-01",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/enterprise-nx-01/",
  },
  {
    id: XINDI_REPTILIAN_LOOP_ID,
    speciesTag: "Xindi-Reptilian",
    name: "Xindi-Reptilian Enterprise NX-01",
    summary:
      "Hunt Xindi-Reptilian Warships (L40–62), Wanted Warships (L41, L51, L61), and Scouts (L34–35) across Xindi space for Xindi Scraps.",
    progression:
      "Xindi Scraps for the NX-01 refinery, Enterprise NX-01 upgrades, and Ex-Borg extension rewards",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: XINDI_REPTILIAN_PATTERNS,
    hostileVariants: XINDI_REPTILIAN_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["enterprise_nx_01"],
    specialtyShipLabel:
      "Enterprise NX-01 or your strongest counter-class warship",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/enterprise-nx-01/",
  },
  {
    id: "silent-enemies",
    name: "Silent Enemies",
    summary: "High-critical-damage hostiles in Silent Nebula systems.",
    progression: "Temporal Artifact progression and grade materials",
    engagement: "hostile",
    minOps: 38,
    hostilePatterns: [/silent enemy/i],
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel: "Use your strongest survivable ship",
    goals: ALL_GOALS,
    sourceUrl: "https://startrekfleetcommand.com/news/update-64-patch-notes/",
  },
  {
    id: "formation-armadas",
    name: "Formation Armadas",
    summary: "Formation and Rare Formation Armada targets.",
    progression: "Artifact and alliance armada rewards",
    engagement: "armada",
    hostilePatterns: [/formation armada/i],
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel: "Coordinate the strongest suitable armada ship",
    goals: ALL_GOALS,
  },
  {
    id: BORG_SOLO_ARMADAS_LOOP_ID,
    speciesTag: "BRG",
    name: "BRG Solo Armadas Borg Cube",
    summary:
      "Borg spheres, recon spheres, solo outposts, and Conqueror Borg solo armadas.",
    progression: "Borg Cube and solo-armada progression",
    engagement: "solo_armada",
    hostilePatterns: [
      /borg (sphere|solo outpost|recon sphere)/i,
      /conqueror borg solo armada/i,
    ],
    shipPolicy: "recommended",
    specialtyShipIds: ["borg_cube"],
    specialtyShipLabel: "Borg Cube is encouraged where its loop bonuses apply",
    goals: ALL_GOALS,
  },
  {
    id: QC_CONTINUUM_CHAOS_MODULE_LOOP_ID,
    speciesTag: "QC",
    name: "QC Continuum Chaos Module SS Revenant",
    summary:
      "Hunt Q Continuum Assimilated Coryn-class (Explorer), Prohibitor-class (Interceptor), and Frohmun-class (Battleship) hostiles across levels 38–70 for Chaos Modules.",
    progression:
      "Chaos Modules for the Continuum Refinery, S.S. Revenant upgrades, and Chaos Tech progression",
    engagement: "hostile",
    minOps: 38,
    hostilePatterns: QC_CHAOS_MODULE_PATTERNS,
    hostileVariants: QC_CHAOS_MODULE_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["ss_revenant"],
    specialtyShipLabel:
      "S.S. Revenant (Laid to Rest boosts damage vs Q-Continuum [QC] hostiles; Phantom’s Tithe boosts Chaos Module drops)",
    goals: ALL_GOALS,
    defaultGoalId: "loot_per_hull",
  },
  {
    id: SS_REVENANT_Q_CONTINUUM_LOOP_ID,
    speciesTag: "QC",
    name: "QC Continuum Solo Armadas SS Revenant",
    summary:
      "1v1 Q Continuum Borg Type 03.0, 03.1, and 03.2 solo armadas across levels 42–70 for the S.S. Revenant.",
    progression:
      "Borg Type 03 Solo Armada Credits, Continuum Refinery, and S.S. Revenant progression",
    engagement: "solo_armada",
    minOps: 42,
    hostilePatterns: SS_REVENANT_BORG_TYPE_03_PATTERNS,
    hostileVariants: SS_REVENANT_BORG_TYPE_03_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["ss_revenant"],
    specialtyShipLabel:
      "S.S. Revenant (Collective’s Bane disables the Borg Type 03 Cutting Beam)",
    goals: ALL_GOALS,
    defaultGoalId: "no_hits",
  },
  {
    id: QC_CONTINUUM_GROUP_ARMADAS_LOOP_ID,
    speciesTag: "QC",
    name: "QC Continuum Group Armadas SS Revenant",
    summary:
      "Q Continuum Borg Polygon 1.0, 1.1, and 1.2 group armadas across levels 42–70 (20-round limit). Evaluates one ship solo for damage contribution; climbing continues across contested rungs.",
    progression:
      "Borg Polygon Group Armada Credits, Continuum Refinery, and S.S. Revenant progression",
    engagement: "armada",
    minOps: 42,
    hostilePatterns: QC_BORG_POLYGON_PATTERNS,
    hostileVariants: QC_BORG_POLYGON_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["ss_revenant"],
    specialtyShipLabel:
      "S.S. Revenant (Collective’s Bane disables the Borg Polygon Cutting Beam)",
    goals: ALL_GOALS,
    defaultGoalId: "damage_dealt",
    climbContinuesOnContested: true,
  },
  {
    id: "aggregation",
    speciesTag: "AGG",
    name: "AGG Recon Locus",
    summary: "Hyperthermic Decay hostiles and building-gated progression.",
    progression: "Recon Locus, Aggregation research, and Prototype Tech",
    engagement: "hostile",
    minOps: 45,
    hostilePatterns: AGGREGATION_PATTERNS,
    hostileVariants: AGGREGATION_VARIANTS,
    shipPolicy: "open",
    specialtyShipIds: ["uss_dauntless"],
    specialtyShipLabel: "Recon Locus progression is the key requirement",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/patch-notes-villains-pt-1/",
  },
  {
    id: "apex-raiders",
    speciesTag: "AR",
    name: "AR Frontier Raiders GS-31",
    // Named "Apex Raider" here originally, which matches zero hostiles: upstream
    // calls these "Frontier Raider" / "Frontier Raider HAZ". The loop rendered an
    // empty ladder for every player until this was corrected.
    summary: "Frontier Raider targets built around chain-clearing combat.",
    progression: "GS-31 parts, research, and wave-defense progression",
    engagement: "hostile",
    hostilePatterns: [/frontier raider/i],
    shipPolicy: "recommended",
    specialtyShipIds: ["gs_31"],
    specialtyShipLabel: "GS-31",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/gs-31-ship-parts-refinery-the-best-source-of-ship-parts/",
  },
  {
    id: MU_OMEGA_TRELLIUM_LOOP_ID,
    speciesTag: "MU",
    name: "MU Omega-Trellium NSEA Protector",
    summary:
      "Hunt Mirror Universe Omega-Trellium hostiles (Imperial Starfleet, Romulan Republic, and Alliance Ω ships) across levels 40–70. All apply Deadlock (Hull Breach) and Dismantlement/Photophobia.",
    progression:
      "Raw Omega-Trellium for the NSEA Protector refinery (Liquid Omega-Trellium, Omega Mirror Dust, NSEA Protector upgrades, and Mirror research)",
    research:
      "Ω Protector Mirror Hostile Loot and Common Mirror Hostile Loot boost Raw Trellium drops; Ω NSEA Protector Apex Barrier and Ω Resonance Cannon Batteries boost NSEA Protector combat stats.",
    engagement: "hostile",
    minOps: 40,
    hostilePatterns: MU_OMEGA_TRELLIUM_PATTERNS,
    hostileVariants: MU_OMEGA_TRELLIUM_VARIANTS,
    shipPolicy: "recommended",
    specialtyShipIds: ["nsea_protector"],
    specialtyShipLabel:
      "NSEA Protector (Quantum Flux boosts damage vs Mirror Universe hostiles and provides Magnetic Minefield immunity; other warships can also be tested)",
    goals: ALL_GOALS,
    defaultGoalId: "loot_per_hull",
  },
  {
    id: "mu-rep-grind",
    speciesTag: "MU",
    name: "MU Rep Grind USS Dauntless",
    summary:
      "Hunt Imperial Starfleet Planet Harvesters and Romulan Republic Miners in the Mirror Universe.",
    progression: "Federation, Klingon, and Romulan reputation",
    engagement: "hostile",
    minOps: 45,
    // Hostile-to-system IDs from the STFC.space system summary.
    hostileSystems: new Map([
      ["2016644127", { id: 1578320633, name: "Mirror Tau Ceti" }],
      ["2013385428", { id: 22288656, name: "Mirror Doloran" }],
      ["2864818937", { id: 1301278521, name: "Mirror Dessica" }],
      ["4152973142", { id: 1776591157, name: "Mirror Altanea" }],
      ["607623533", { id: 538197195, name: "Mirror P'Jem [Extract]" }],
      ["3496577958", { id: 1901010066, name: "Mirror Rada Ban" }],
      ["1267206309", { id: 559466032, name: "Mirror Romii [Extract]" }],
      ["2578891593", { id: 853741050, name: "Mirror Cheron" }],
      ["3162073836", { id: 929779479, name: "Mirror Pareleon" }],
      ["1381341814", { id: 2135389091, name: "Mirror Vulcan [Extract]" }],
      ["2376900965", { id: 790704090, name: "Mirror Terix" }],
      ["383046647", { id: 1784890032, name: "Mirror Romulus" }],
    ]),
    shipPolicy: "required",
    specialtyShipIds: ["uss_dauntless"],
    specialtyShipLabel: "USS Dauntless",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/the-u-s-s-dauntless-revolutionizing-the-hostile-hunt/",
  },
  {
    id: "augment-exiles",
    speciesTag: "WOK",
    name: "WOK Exiles U.S.S. Reliant",
    summary:
      "Auto-grind Hijacked D7 Class pursuit ships (or roaming Augment Exile [WOK] targets) in Exile space.",
    progression:
      "Hijacked Splicers, Augment faction store mega claims, Wrath Credits, and U.S.S. Reliant upgrades",
    engagement: "hostile",
    minOps: 26,
    hostilePatterns: [
      /^hijacked (d3 class|d7 class|legionary|u\.s\.s\. mayflower)$/i,
      /^dy-200-class$/i,
    ],
    hostileVariants: [
      {
        id: "hijacked-d7",
        label: "Hijacked D7 Class (auto-grind pursuit)",
        description:
          "Auto-spawning pursuit ships in Augment Exile space (90% Dilithium Destabilization; blocked by U.S.S. Reliant M/ARA Insulation).",
        hostilePatterns: [/^hijacked d7 class$/i],
      },
      {
        id: "hijacked-regular",
        label: "Hijacked D3 / Legionary / Mayflower",
        description:
          "Standard roaming Augment Exile hostiles (Interceptor, Battleship, Explorer).",
        hostilePatterns: [
          /^hijacked (d3 class|legionary|u\.s\.s\. mayflower)$/i,
        ],
      },
      {
        id: "dy-200",
        label: "DY-200-class",
        description:
          "Exile survey targets (30% Dilithium Destabilization; blocked by U.S.S. Reliant).",
        hostilePatterns: [/^dy-200-class$/i],
      },
      {
        id: "all",
        label: "All Augment Exiles",
        description:
          "Combined ladder across all five Augment Exile ship classes.",
        hostilePatterns: [
          /^hijacked (d3 class|d7 class|legionary|u\.s\.s\. mayflower)$/i,
          /^dy-200-class$/i,
        ],
      },
    ],
    shipPolicy: "recommended",
    specialtyShipIds: ["uss_reliant"],
    specialtyShipLabel:
      "U.S.S. Reliant (immune to Hijacked D7 & DY-200 Dilithium Destabilization)",
    goals: ALL_GOALS,
  },
  {
    id: TRANSOGEN_LOOP_ID,
    speciesTag: "SULI",
    name: "SULI Transogen Transports & Runners Serene Squall",
    summary:
      "Defend a mining node against Suliban revenge attacks. Squall climbs assume Automated Defenses is active. Shield repair and Tempest damage are excluded.",
    progression:
      "Exchange graded Canisters and Containment in the Transogen Refinery. Refine mined Common, Uncommon and Rare Transogen separately.",
    research:
      "The Forge improves mining. Squall Barrier and Isolytic Damage research apply against attacking chasers.",
    engagement: "hostile",
    minOps: 30,
    hostilePatterns: [/^suliban transport$/i, /^suliban runner$/i],
    farmingHostileTag: "transogen_chaser",
    shipClasses: ["battleship"],
    hostileVariants: [
      {
        id: "transport",
        label: "Suliban Transport · G3–G6 Canisters",
        hostilePatterns: [/^suliban transport$/i],
      },
      {
        id: "runner",
        label: "Suliban Runner · G4–G6 Containment",
        hostilePatterns: [/^suliban runner$/i],
      },
    ],
    shipPolicy: "recommended",
    specialtyShipIds: ["serene_squall"],
    specialtyShipLabel:
      "Serene Squall for Tempest immunity. Other miners can defend these nodes.",
    goals: ALL_GOALS,
    defaultGoalId: "farming_loot",
    sourceUrl:
      "https://startrekfleetcommand.com/news/commanders-prepare-for-transogen-mining/",
  },
  {
    id: EPIC_TRANSOGEN_LOOP_ID,
    speciesTag: "SULI",
    name: "SULI Epic Transogen Automated Defenses Serene Squall",
    summary:
      "Defend an Epic node against Suliban Stealth Cruisers with Automated Defenses active. Shield repair is excluded. The Squall is immune to the Tempest.",
    progression:
      "Black Flag increases Transogen Manipulators per kill. Transogen Haul speeds up Raw Epic mining. Each has its own refinery exchange.",
    research:
      "Apex Barrier and Isolytic Damage against chasers, plus critical chance while Automated Defenses is active.",
    engagement: "hostile",
    minOps: 30,
    hostilePatterns: [/^suliban stealth cruiser$/i],
    farmingHostileTag: "transogen_chaser",
    shipClasses: ["battleship"],
    shipPolicy: "required",
    specialtyShipIds: ["serene_squall"],
    specialtyShipLabel:
      "Only the Serene Squall can mine Epic Transogen, starting at tier 1.",
    goals: ALL_GOALS,
    defaultGoalId: "farming_loot",
    sourceUrl:
      "https://startrekfleetcommand.com/news/serene-squall-buffs-research-refinery/",
  },
  {
    id: "academy-drones",
    speciesTag: "ACAD",
    name: "ACAD Training Drones",
    summary:
      "Hunt Academy Training Drones across 20 Academy Space systems (Itraneia L61 to Yirohef L80). All drones open with Critical Training (+1,000% Crit Chance, +5,000% Crit Damage & Floor) and +1,000% Isolytic Defense.",
    progression:
      "6★ (L61–70) and 7★ (L71–80) Training Merits for Academy Refinery Engineering, Science, and Command Credits, Remote Campus upgrades, Academy officers, and Officer Laurels.",
    research:
      "Upgrade Starfleet Academy: Remote Campus to stack Academy Critical Mitigation (reduces drone crits past their +5,000% Critical Damage Floor via R / (R + 50,000)). Match the combat triangle and class gimmick: bring Isolytic Damage for Explorers, Apex Shred for Battleships, survivability vs Apex Shred for Interceptors, and high base/isolytic damage for Surveys ⇔ (2× Merits).",
    engagement: "hostile",
    minOps: 61,
    hostilePatterns: ACADEMY_SPACE_PATTERNS,
    hostileVariants: ACADEMY_DRONE_VARIANTS,
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel:
      "Remote Campus Critical Mitigation is the primary gate; match your strongest counter-class warship",
    goals: ALL_GOALS,
    sourceUrl:
      "https://startrekfleetcommand.com/news/starfleet-academy-remote-campus-critical-mitigation/",
  },
  {
    id: "polaron-prototypes",
    speciesTag: "FKR",
    name: "FKR Polaron Prototypes",
    summary:
      "Federation, Klingon, and Romulan Polaron Prototypes across levels 51–80 (Battleship, Explorer, and Interceptor targets).",
    progression:
      "Polaron Prototype drops and Faction Polaron research/refinery progression",
    engagement: "hostile",
    minOps: 51,
    hostilePatterns: POLARON_PROTOTYPE_PATTERNS,
    hostileVariants: POLARON_PROTOTYPE_VARIANTS,
    shipPolicy: "open",
    specialtyShipIds: [],
    goals: ALL_GOALS,
  },
  {
    id: "polaron-solo-squadrons",
    speciesTag: "FKR",
    name: "FKR Polaron Solo Squadrons",
    summary:
      "Compare one ship’s damage against Federation, Klingon, and Romulan Solo Squadrons at levels 51–79. The climb continues even if that ship cannot defeat a Squadron alone.",
    progression: "Uncommon Squadron Credits and Polaron Squadron Command",
    research:
      "Inertial Diverters block standard damage. Build Infusion Capacitors and Polaron Mitigation. Leave Dajash Tolra, Chang, and Toli off the ship to avoid destruction on the first enemy hit.",
    engagement: "solo_armada",
    minOps: 51,
    hostilePatterns: POLARON_SOLO_PATTERNS,
    farmingHostileTag: "polaron_solo_squadron",
    hostileVariants: [
      {
        id: "all",
        label: "All Polaron Solo Squadrons",
        hostilePatterns: POLARON_SOLO_PATTERNS,
      },
      {
        id: "fed",
        label: "Federation",
        hostilePatterns: [/^federation polaron solo squadron\b/i],
      },
      {
        id: "klingon",
        label: "Klingon",
        hostilePatterns: [/^klingon polaron solo squadron\b/i],
      },
      {
        id: "romulan",
        label: "Romulan",
        hostilePatterns: [/^romulan polaron solo squadron\b/i],
      },
    ],
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel:
      "Use a Federation, Klingon, or Romulan ship or the U.S.S. Vengeance for Squadron tech bonuses.",
    goals: ALL_GOALS,
    defaultGoalId: "damage_dealt",
    climbContinuesOnContested: true,
  },
  {
    id: "polaron-armadas",
    speciesTag: "POL",
    name: "POL War Strongholds",
    summary:
      "Federation, Klingon, and Romulan Polaron War Strongholds and Open Strongholds (10-round group armadas). Evaluates your ship solo to optimize individual damage contribution — climbing continues across rungs even when a solo kill is not possible.",
    progression:
      "Server Boss Event milestones, Boss Trophies, Resonance Charges, Planetfall officer shards, and faction credits/reputation",
    research:
      "Stack Vulcan Ka’athyra (up to 12%) and Overheating Beam Amplifiers (4% per distinct hostile level in Ops ± 5 around Haltorol, chu’ logh, and Vor’thak) for Round-1 Hyperthermic Decay.",
    engagement: "armada",
    minOps: 51,
    hostilePatterns: POLARON_ARMADA_PATTERNS,
    hostileVariants: POLARON_ARMADA_VARIANTS,
    shipPolicy: "open",
    specialtyShipIds: [],
    specialtyShipLabel:
      "Bring your highest damage-contribution ship (Burning and Infusion bypass Inertial Diverters & Shield Sweep; no FKR-only restriction)",
    goals: [
      "damage_dealt",
      "loot_per_kill",
      "loot_per_hull",
      "no_hits",
      "hull_remaining",
      "one_round",
      "smallest_ship",
    ],
    defaultGoalId: "damage_dealt",
    climbContinuesOnContested: true,
    sourceUrl:
      "https://startrekfleetcommand.com/news/outbreak-battlelines-polaron-war-strongholds/",
  },
] as const;

export function hostileLabel(hostile: HostileListItem): string {
  return hostile.display_name ?? hostile.hostile_name;
}

/** Upstream uses trailing arrow glyphs for spawn variants of the same target. */
function hostileGroupingLabel(hostile: HostileListItem): string {
  return hostileLabel(hostile)
    .replace(/[\s↿⇁⇀⇂]+$/u, "")
    .trim();
}

export function hostileMatchesLoop(
  hostile: HostileListItem,
  loop: LoopDefinition,
): boolean {
  if (loop.hostileSystems) return loop.hostileSystems.has(hostile.id);
  if (
    loop.farmingHostileTag &&
    !(
      hostile.hostile_tags?.includes(loop.farmingHostileTag) &&
      hostile.system_names?.length &&
      hostile.has_loot
    )
  )
    return false;
  if (
    loop.shipClasses?.length &&
    !loop.shipClasses.includes(hostile.ship_class.toLocaleLowerCase())
  )
    return false;
  if (loop.minLevel != null && hostile.level < loop.minLevel) return false;
  if (loop.maxLevel != null && hostile.level > loop.maxLevel) return false;
  const label = hostileLabel(hostile);
  if (loop.excludePatterns?.some((pattern) => pattern.test(label)))
    return false;
  return loop.hostilePatterns.some((pattern) => pattern.test(label));
}

function compareHostileIdStable(a: string, b: string): number {
  const aNum = /^\d+$/.test(a) ? BigInt(a) : null;
  const bNum = /^\d+$/.test(b) ? BigInt(b) : null;
  if (aNum != null && bNum != null) {
    return aNum < bNum ? -1 : aNum > bNum ? 1 : 0;
  }
  return a.localeCompare(b);
}

/**
 * Order-independent preference among catalog variants sharing `(name, level, ship_class)`:
 * prefer real spawned farming targets (with spawn systems, positive drops, positive warp,
 * and canonical non-arrow names) over no-system/no-loot upstream ghost entries (issue #414).
 * Returns `< 0` when `a` is strictly preferred over `b`.
 */
function compareLoopHostileCandidate(
  a: HostileListItem,
  b: HostileListItem,
): number {
  const aSystems = (a.system_names?.length ?? 0) > 0 ? 1 : 0;
  const bSystems = (b.system_names?.length ?? 0) > 0 ? 1 : 0;
  if (aSystems !== bSystems) return bSystems - aSystems;

  const lootScore = (h: HostileListItem) =>
    h.has_loot === true ? 2 : h.has_loot === false ? 0 : 1;
  const aLoot = lootScore(a);
  const bLoot = lootScore(b);
  if (aLoot !== bLoot) return bLoot - aLoot;

  const aWarp = (a.warp ?? 0) > 0 ? 1 : 0;
  const bWarp = (b.warp ?? 0) > 0 ? 1 : 0;
  if (aWarp !== bWarp) return bWarp - aWarp;

  const aClean = hostileLabel(a) === hostileGroupingLabel(a) ? 1 : 0;
  const bClean = hostileLabel(b) === hostileGroupingLabel(b) ? 1 : 0;
  if (aClean !== bClean) return bClean - aClean;

  return compareHostileIdStable(a.id, b.id);
}

export function resolveLoopHostiles(
  hostiles: readonly HostileListItem[],
  loop: LoopDefinition,
): HostileListItem[] {
  const bestByKey = new Map<string, HostileListItem>();
  for (const hostile of hostiles) {
    if (!hostileMatchesLoop(hostile, loop)) continue;
    const key = loop.hostileSystems
      ? hostile.id
      : `${hostileGroupingLabel(hostile).toLocaleLowerCase()}|${hostile.level}|${hostile.ship_class}`;
    const existing = bestByKey.get(key);
    if (!existing || compareLoopHostileCandidate(hostile, existing) < 0) {
      bestByKey.set(key, hostile);
    }
  }
  return [...bestByKey.values()].sort(
    (a, b) =>
      b.level - a.level ||
      hostileLabel(a).localeCompare(hostileLabel(b), undefined, {
        sensitivity: "base",
      }) ||
      a.ship_class.localeCompare(b.ship_class) ||
      compareHostileIdStable(a.id, b.id),
  );
}

/**
 * Ladder order for *climbing*, lowest level first.
 *
 * [`resolveLoopHostiles`] sorts descending because the ladder is displayed with the
 * hardest target at the top. Progression runs the other way, so the climb runner
 * and frontier logic need the reverse — kept as a separate function rather than
 * changing the display sort.
 */
export function resolveLoopHostilesAscending(
  hostiles: readonly HostileListItem[],
  loop: LoopDefinition,
): HostileListItem[] {
  return resolveLoopHostiles(hostiles, loop).reverse();
}

export function defaultLoopVariantId(loop: LoopDefinition): string | null {
  return loop.hostileVariants?.[0]?.id ?? null;
}

export function resolveLoopVariant(
  loop: LoopDefinition,
  variantId?: string | null,
): LoopHostileVariant | null {
  const variants = loop.hostileVariants;
  if (!variants || variants.length === 0) return null;
  if (variantId) {
    const found = variants.find((variant) => variant.id === variantId);
    if (found) return found;
  }
  return variants[0];
}

function loopWithVariant(
  loop: LoopDefinition,
  variantId?: string | null,
): LoopDefinition {
  const variant = resolveLoopVariant(loop, variantId);
  if (!variant) return loop;
  return {
    ...loop,
    hostileSystems: undefined,
    hostilePatterns: variant.hostilePatterns,
    excludePatterns: variant.excludePatterns,
    shipClasses: variant.shipClasses ?? loop.shipClasses,
    minLevel: variant.minLevel ?? loop.minLevel,
    maxLevel: variant.maxLevel ?? loop.maxLevel,
  } as LoopDefinition;
}

export function resolveLoopHostilesForVariant(
  hostiles: readonly HostileListItem[],
  loop: LoopDefinition,
  variantId?: string | null,
): HostileListItem[] {
  return resolveLoopHostiles(hostiles, loopWithVariant(loop, variantId));
}

export function resolveLoopHostilesAscendingForVariant(
  hostiles: readonly HostileListItem[],
  loop: LoopDefinition,
  variantId?: string | null,
): HostileListItem[] {
  return resolveLoopHostilesForVariant(hostiles, loop, variantId).reverse();
}

export function loopGoal(goalId: LoopGoalId): LoopGoal {
  return LOOP_GOALS.find((goal) => goal.id === goalId) ?? LOOP_GOALS[0];
}
