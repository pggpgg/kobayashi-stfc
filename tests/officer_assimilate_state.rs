use kobayashi::combat::{
    simulate_combat_with_defender_faction_and_defender_crew, Ability, AbilityClass, AbilityEffect,
    CombatEvent, Combatant, CrewConfiguration, CrewSeat, CrewSeatContext, OpponentFactionTag,
    ShipType, SimulationConfig, SimulationResult, TimingWindow, TraceMode, WeaponStats,
    NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use kobayashi::lcars::{
    build_officer_model_file_default, index_lcars_officers_by_id, resolve_crew_to_buff_set,
    ResolveOptions,
};
use serde_json::Value;

fn resolve(bridge: &[&str], below: &[&str]) -> CrewConfiguration {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let bridge: Vec<String> = bridge.iter().map(|s| s.to_string()).collect();
    let below: Vec<String> = below.iter().map(|s| s.to_string()).collect();
    resolve_crew_to_buff_set(
        "",
        &bridge,
        &below,
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew
}

/// Synthetic damage seat that makes self-scaling by Assimilate observable.
fn with_probe_seat(mut crew: CrewConfiguration) -> CrewConfiguration {
    crew.seats.push(CrewSeatContext {
        seat: CrewSeat::Bridge,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "assimilate_probe".to_string(),
            class: AbilityClass::BridgeAbility,
            timing: TimingWindow::AttackPhase,
            boostable: true,
            effect: AbilityEffect::AttackMultiplier(1.0),
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
    crew
}

fn fight(crew: &CrewConfiguration, defender_is_player_ship: bool, seed: u64) -> SimulationResult {
    let attacker = Combatant {
        id: "player".into(),
        hull_health: 1_000_000.0,
        crit_multiplier: 1.0,
        proc_multiplier: 1.0,
        weapons: vec![WeaponStats {
            attack: 100.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let defender = Combatant {
        id: "target".into(),
        // Small enough that Dezoc's "hull below 95%" gate opens after round 1.
        hull_health: 1_000.0,
        crit_multiplier: 1.0,
        proc_multiplier: 1.0,
        ..Default::default()
    };
    simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 8,
            seed,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        !defender_is_player_ship,
        defender_is_player_ship,
        &CrewConfiguration::default(),
    )
}

fn triggers(result: &SimulationResult) -> Vec<&CombatEvent> {
    result
        .events
        .iter()
        .filter(|e| e.event_type == "assimilated_trigger")
        .collect()
}

fn attacker_activations_assimilated(result: &SimulationResult) -> Vec<bool> {
    result
        .events
        .iter()
        .filter(|e| e.event_type == "ability_activation" && e.phase == "attack")
        .map(|e| e.values["assimilated"] == Value::Bool(true))
        .collect()
}

#[test]
fn dezoc_and_mirror_data_assimilate_does_not_debuff_attacker_vs_npc() {
    for (label, crew) in [
        ("dezoc", resolve(&[], &["dezoc-381416"])),
        ("mirror-data", resolve(&["mirror-data-e13d66"], &[])),
    ] {
        let crew = with_probe_seat(crew);
        for seed in 1..=5 {
            let result = fight(&crew, false, seed);
            assert!(result.total_damage > 0.0, "{label}: no damage dealt");
            let acts = attacker_activations_assimilated(&result);
            assert!(!acts.is_empty(), "{label}: expected attack activations");
            assert!(
                acts.iter().all(|a| !a),
                "{label} seed {seed}: attacker was self-assimilated vs NPC"
            );
            assert!(!triggers(&result).is_empty(), "{label}: no trigger traced");
            for t in triggers(&result) {
                assert_eq!(t.values["triggered"], Value::Bool(false), "{label}");
                assert_eq!(t.values["target_is_player_ship"], Value::Bool(false));
            }
        }
    }
}

#[test]
fn mirror_data_assimilate_lands_on_player_defender_not_on_attacker() {
    let crew = with_probe_seat(resolve(&["mirror-data-e13d66"], &[]));
    let mut landed = false;
    for seed in 1..=20 {
        let result = fight(&crew, true, seed);
        let ts = triggers(&result);
        assert!(!ts.is_empty(), "Mirror Data should roll against a player");
        for t in &ts {
            assert_eq!(t.values["target_is_player_ship"], Value::Bool(true));
            landed |= t.values["triggered"] == Value::Bool(true);
        }
        assert!(
            attacker_activations_assimilated(&result)
                .iter()
                .all(|assimilated| !assimilated),
            "seed {seed}: Assimilate must not debuff its own caster"
        );
    }
    assert!(
        landed,
        "Assimilate should land on a player defender for some seed"
    );
}
