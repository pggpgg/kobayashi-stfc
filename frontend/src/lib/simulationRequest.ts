import type { components, SimulateCrew } from "./api/schema";

const DEFENDER_SCENARIO_FIELDS = [
  "defender_ship",
  "defender_ship_tier",
  "defender_ship_level",
  "defender_profile_id",
  "defender_opponent",
  "defender_crew",
  "defender_support_buffs",
  "defender_alliance_debuffs",
  "game_context",
  "attacker_is_defending",
  "attacker_at_station",
] as const;

type DefenderScenarioParams = Pick<
  components["schemas"]["SimulateRequest"],
  (typeof DEFENDER_SCENARIO_FIELDS)[number]
>;

/** Keep the defender side intact on all simulation/optimization request paths. */
export function defenderScenarioFields(
  params: Partial<Record<(typeof DEFENDER_SCENARIO_FIELDS)[number], unknown>>,
): Record<string, unknown> {
  const fields: Record<string, unknown> = {};
  for (const key of DEFENDER_SCENARIO_FIELDS) {
    if (params[key] !== undefined) fields[key] = params[key];
  }
  return fields;
}

export type SimulationParams = DefenderScenarioParams & {
  ship: string;
  hostile: string;
  crew: SimulateCrew;
  num_sims?: number;
  ship_tier?: number | null;
  ship_level?: number | null;
  support_buffs?: string[];
  enemy_type?: string;
  wave_defense?: boolean;
};

export function simulationBody(
  params: SimulationParams,
): components["schemas"]["SimulateRequest"] {
  const body: components["schemas"]["SimulateRequest"] = {
    ...defenderScenarioFields(params),
    ship: params.ship,
    hostile: params.hostile,
    crew: params.crew,
    num_sims: params.num_sims ?? 5000,
  };
  if (params.ship_tier != null && params.ship_tier > 0) {
    body.ship_tier = params.ship_tier;
  }
  if (params.ship_level != null && params.ship_level > 0) {
    body.ship_level = params.ship_level;
  }
  if (params.support_buffs && params.support_buffs.length > 0) {
    body.support_buffs = params.support_buffs;
  }
  if (params.enemy_type) {
    body.enemy_type = params.enemy_type;
  }
  if (params.wave_defense) {
    body.wave_defense = true;
  }
  return body;
}
