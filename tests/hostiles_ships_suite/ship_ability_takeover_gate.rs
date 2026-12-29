//! Sarcophagus *Close-Quarters Combat* (`593579233`, loca 79): "When attacking or defending on a
//! capture or mining node in an active Takeover, the Sarcophagus' Weapon Damage is increased by
//! {0:#,##0.#%}". The bonus must apply only in a Takeover fight (`condition_game_context:
//! "takeover"`), never in open space, station, PvE or plain node fights.
//!
//! Values: upstream `values[]` run 8.6 (L1) .. 25.0 (L60) under the `{0:#.#%}` x100 convention, so
//! the attack multiplier is `1 + value` (x9.6 at L1, x26 at L60). The unit is not changed here.

use kobayashi::combat::{
    simulate_combat_with_defender_faction_and_defender_crew, CombatGameContext, Combatant,
    CrewConfiguration, OpponentFactionTag, ShipType, SimulationConfig, TraceMode,
};
use kobayashi::data::loader::resolve_ship_with_tier_level;
use kobayashi::data::ship_ability_resolve::ship_abilities_to_crew_seat_contexts;

const ABILITY_ID: &str = "593579233";

fn sarcophagus(level: u32) -> (CrewConfiguration, f64) {
    let r = resolve_ship_with_tier_level("sarcophagus", Some(12), Some(level))
        .expect("sarcophagus should resolve");
    let abilities = r.abilities.as_deref().expect("sarcophagus abilities");
    let ability = abilities
        .iter()
        .find(|a| a.id == ABILITY_ID)
        .expect("Close-Quarters Combat ability");
    let crew = CrewConfiguration {
        seats: ship_abilities_to_crew_seat_contexts(abilities),
    };
    (crew, ability.value)
}

fn damage(crew: &CrewConfiguration, ctx: CombatGameContext, npc_defender: bool) -> f64 {
    let attacker = Combatant {
        id: "a".into(),
        attack: 1000.0,
        hull_health: 1e12,
        ..Default::default()
    };
    let defender = Combatant {
        id: "d".into(),
        hull_health: 1e15,
        ..Default::default()
    };
    let config = SimulationConfig {
        rounds: 1,
        seed: 17,
        trace_mode: TraceMode::Off,
        combat_game_context: ctx,
        ..Default::default()
    };
    simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &config,
        crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Explorer,
        npc_defender,
        !npc_defender,
        &CrewConfiguration::default(),
    )
    .total_damage
}

#[test]
fn close_quarters_combat_applies_only_in_takeover() {
    let plain = CrewConfiguration::default();
    for level in [1u32, 60] {
        let (crew, value) = sarcophagus(level);
        for npc in [true, false] {
            let base = damage(&plain, CombatGameContext::OpenSpace, npc);
            assert!(base > 0.0);
            for ctx in [
                CombatGameContext::OpenSpace,
                CombatGameContext::Station,
                CombatGameContext::CaptureNode,
                CombatGameContext::MiningNode,
            ] {
                let d = damage(&crew, ctx, npc);
                assert!(
                    (d / base - 1.0).abs() < 1e-9,
                    "L{level} ctx={ctx:?} npc={npc}: bonus must be inert, ratio {}",
                    d / base
                );
            }
            let ratio = damage(&crew, CombatGameContext::Takeover, npc) / base;
            assert!(
                (ratio - (1.0 + value)).abs() < 1e-6,
                "L{level} npc={npc}: Takeover ratio {ratio} != {}",
                1.0 + value
            );
        }
    }
    assert!((sarcophagus(1).1 - 8.6).abs() < 1e-9);
    assert!((sarcophagus(60).1 - 25.0).abs() < 1e-9);
}

#[test]
fn close_quarters_combat_data_carries_takeover_gate() {
    let r = resolve_ship_with_tier_level("sarcophagus", Some(12), Some(1)).unwrap();
    let ability = r
        .abilities
        .as_deref()
        .unwrap()
        .iter()
        .find(|a| a.id == ABILITY_ID)
        .unwrap();
    assert_eq!(ability.condition_game_context.as_deref(), Some("takeover"));
}
