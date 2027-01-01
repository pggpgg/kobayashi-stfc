//! Per-crew combat preparation for fixed and adaptive Monte Carlo samples.
use crate::combat::engine::{simulate_combat_from_setup_with_damage, CombatTrialScratch};
use crate::combat::{
    build_combat_setup_with_officer_stat, PreCombatSetup, SimulationConfig, SimulationResult,
    TraceMode,
};

use super::scenario::{CombatSimulationInput, SharedScenarioData};

impl CombatSimulationInput {
    pub(super) fn combat_config(
        &self,
        shared: &SharedScenarioData,
        trace_mode: TraceMode,
    ) -> SimulationConfig {
        SimulationConfig {
            rounds: self.rounds,
            seed: 0,
            trace_mode,
            initial_attacker_hull_damage: 0.0,
            weapon_damage_profile_additive_pool: self.weapon_damage_profile_additive_pool,
            profile_weapon_damage_fraction: self.profile_weapon_damage_fraction,
            defender_profile_weapon_damage_fraction: self.defender_profile_weapon_damage_fraction,
            defender_hull_faction_id: shared
                .hostile_rec
                .as_ref()
                .and_then(|h| h.faction.as_ref().map(|f| f.id))
                .unwrap_or(0),
            defender_hull_grade: shared
                .hostile_rec
                .as_ref()
                .and_then(|h| h.hull_grade)
                .unwrap_or(0),
            defender_hostile_tag_mask: shared.defender_hostile_tag_mask_for_combat(),
            attacker_owner_faction: self.attacker_owner_faction,
            engagement_enemy_types: self.engagement_enemy_types.clone(),
            defender_level: self.defender_level,
            attacker_roster_officer_ids: self.attacker_roster_officer_ids.clone(),
            incoming_shield_mitigation_bonus: self.incoming_shield_mitigation_bonus,
            incoming_shield_mitigation_bonus_rounds: self.incoming_shield_mitigation_bonus_rounds,
            attacker_hyperthermic_decay_fraction: 0.0,
            emit_state_snapshots: false,
            combat_battle_type_id: self.combat_battle_type_id,
            combat_game_context: self.combat_game_context,
            attacker_is_defending: self.attacker_is_defending,
            attacker_at_station: self.attacker_at_station,
        }
    }
}

/// A setup and its own scratch space. Keep these local to one candidate and trace mode.
/// Each fight starts fresh. Only a chain link can supply damage from an earlier fight.
pub(crate) struct PreparedTrials {
    setup: PreCombatSetup,
    scratch: CombatTrialScratch,
}

impl PreparedTrials {
    pub(crate) fn new(
        shared: &SharedScenarioData,
        input: &CombatSimulationInput,
        trace_mode: TraceMode,
    ) -> Self {
        let setup = build_combat_setup_with_officer_stat(
            &input.attacker,
            &input.defender,
            &input.combat_config(shared, trace_mode),
            &input.crew,
            shared.defender_faction_for_combat(),
            shared.defender_ship_type_for_combat(),
            shared.attacker_ship_type_for_combat(),
            shared.defender_opponent.defender_is_npc_hostile(),
            shared.defender_opponent.defender_is_player_ship(),
            &input.defender_crew,
            input.officer_stat_round.clone(),
        );
        let scratch = CombatTrialScratch::for_setup(&setup);
        Self { setup, scratch }
    }

    pub(crate) fn fight(&mut self, seed: u64, carried_hull_damage: f64) -> (SimulationResult, f64) {
        let result = simulate_combat_from_setup_with_damage(
            &self.setup,
            seed,
            carried_hull_damage,
            &mut self.scratch,
        );
        (result, self.scratch.attacker_hull_health(&self.setup))
    }

    pub(crate) fn defender_max_hull(&self) -> f64 {
        self.setup.defender.hull_health.max(1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::engine::simulate_combat_from_setup_with_scratch;
    use crate::data::data_registry::DataRegistry;
    use crate::optimizer::crew_generator::CrewCandidate;
    use crate::optimizer::monte_carlo::scenario::{
        build_shared_scenario_data_from_registry, scenario_to_combat_input_from_shared, CrewInputs,
        DefenderOpponent,
    };

    #[test]
    fn reused_fights_match_fresh_setup_including_events_and_effective_hull() {
        let registry = DataRegistry::load().unwrap();
        for (ship, tier, level, hostile, officers) in [
            (
                "enterprise_nx_01",
                12,
                60,
                "1284290168",
                ["Jonathan Archer", "Spock", "Bones"],
            ),
            (
                "gorn_eviscerator",
                10,
                50,
                "447012258",
                ["SNW Pike", "Navi", "SNW La'an"],
            ),
            (
                "uss_enterprise_d",
                5,
                7,
                "267224388",
                ["Ent-E Picard", "Ent-E Data", "Five of Eleven"],
            ),
        ] {
            let shared = build_shared_scenario_data_from_registry(
                &registry,
                ship,
                hostile,
                Some(tier),
                Some(level),
                Some("demo"),
                Default::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            assert!(!shared.using_placeholder_combatants);
            let candidate = CrewCandidate {
                captain: officers[0].into(),
                bridge: vec![officers[1].into(), officers[2].into()],
                below_decks: vec!["Harry Kim".into()],
            };
            let input = scenario_to_combat_input_from_shared(&shared, &candidate, 41);
            for mode in [TraceMode::Off, TraceMode::Events] {
                let mut trials = PreparedTrials::new(&shared, &input, mode);
                // Follow an early loss with a fresh start, then repeat the first seed.
                for (seed, fraction) in [(42, 0.0), (7, 0.4), (u64::MAX, 2.0), (8, 0.0), (42, 0.0)]
                {
                    let damage = input.attacker.hull_health * fraction;
                    let config = SimulationConfig {
                        seed,
                        initial_attacker_hull_damage: damage,
                        ..input.combat_config(&shared, mode)
                    };
                    let setup = build_combat_setup_with_officer_stat(
                        &input.attacker,
                        &input.defender,
                        &config,
                        &input.crew,
                        shared.defender_faction_for_combat(),
                        shared.defender_ship_type_for_combat(),
                        shared.attacker_ship_type_for_combat(),
                        true,
                        false,
                        &input.defender_crew,
                        input.officer_stat_round.clone(),
                    );
                    let mut scratch = CombatTrialScratch::for_setup(&setup);
                    let fresh = simulate_combat_from_setup_with_scratch(&setup, seed, &mut scratch);
                    let (reused, max_hull) = trials.fight(seed, damage);
                    assert_eq!(fresh, reused, "{ship}, seed {seed}, {mode:?}");
                    assert_eq!(max_hull, scratch.attacker_hull_health(&setup));
                }
            }
        }
    }
    /// A batch prepares every officer once. That must not change any crew, whatever its slots hold.
    #[test]
    fn a_crew_fights_the_same_alone_and_in_a_batch() {
        let registry = DataRegistry::load().unwrap();
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "enterprise_nx_01",
            "1284290168",
            Some(12),
            Some(60),
            Some("demo"),
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let crew = |captain: &str, bridge: [&str; 2], below_decks: &[&str]| CrewCandidate {
            captain: captain.into(),
            bridge: bridge.map(String::from).into(),
            below_decks: below_decks.iter().map(|name| name.to_string()).collect(),
        };
        let batch = CrewInputs::new(&shared, 1000);
        for candidate in [
            // Captain synergy, morale and officer stats that change during the fight.
            crew("Kirk", ["Spock", "Bones"], &["Harry Kim"]),
            // The same officers in other seats.
            crew("Spock", ["Kirk", "Harry Kim"], &["Bones"]),
            crew("Kirk (T2)", ["Spock (T5)", "Bones"], &["Harry Kim"]),
            crew("Kirk", ["Spock", "Kirk"], &["Spock", "Harry Kim"]),
            crew("kirk", ["No Such Officer", "Spock"], &["--", ""]),
            crew("", ["", "Spock"], &[]),
        ] {
            let alone = scenario_to_combat_input_from_shared(&shared, &candidate, 41);
            let batched = batch.combat_input(&candidate, 41);
            assert_eq!(alone.crew, batched.crew, "{candidate:?}");
            assert_eq!(alone.attacker, batched.attacker, "{candidate:?}");
            assert_eq!(alone.defender, batched.defender, "{candidate:?}");
            assert_eq!(
                alone.attacker_roster_officer_ids, batched.attacker_roster_officer_ids,
                "{candidate:?}"
            );
            let fights = |input| {
                let mut trials = PreparedTrials::new(&shared, input, TraceMode::Events);
                [1, 2, 3].map(|seed| trials.fight(input.base_seed + seed, 0.0))
            };
            assert_eq!(fights(&alone), fights(&batched), "{candidate:?}");
        }
    }
}
