//! Vindicator Taunt: the `vindicator_taunt` support toggle gates the Taunt native research rows.

use std::fs;
use std::path::PathBuf;

use kobayashi::data::data_registry::DataRegistry;
use kobayashi::server::api::simulate_payload;

/// Level 50 Klingon Colonel (upstream ship type 1, group armada target, Klingon hull faction).
const ARMADA: &str = "687959826";

struct SyntheticProfile {
    root: PathBuf,
    path: PathBuf,
}

impl Drop for SyntheticProfile {
    fn drop(&mut self) {
        if let (Ok(root), Ok(path)) = (self.root.canonicalize(), self.path.canonicalize()) {
            if path.parent() == Some(root.as_path())
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("vindicator-taunt-"))
            {
                fs::remove_dir_all(path).expect("remove synthetic test profile");
            }
        }
    }
}

/// Profile with the given `profile.json` bonuses and native research buff `(bid, level)` pairs.
fn profile_with_bonuses_and_buffs(
    bonuses: serde_json::Value,
    buffs: &[(i64, u32)],
) -> (SyntheticProfile, String) {
    fs::create_dir_all("profiles").unwrap();
    let root = fs::canonicalize("profiles").unwrap();
    let id = format!("vindicator-taunt-{}", uuid::Uuid::new_v4().simple());
    let path = root.join(&id);
    fs::create_dir(&path).unwrap();
    let dir = SyntheticProfile { root, path };
    fs::write(
        dir.path.join("profile.json"),
        serde_json::json!({"bonuses": bonuses}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.path.join("research.imported.json"),
        serde_json::json!({"research":[]}).to_string(),
    )
    .unwrap();
    let buff_entries: Vec<serde_json::Value> = buffs
        .iter()
        .map(|&(bid, level)| serde_json::json!({"bid": bid, "level": level}))
        .collect();
    fs::write(
        dir.path.join("buffs.imported.json"),
        serde_json::json!({"buffs": buff_entries}).to_string(),
    )
    .unwrap();
    (dir, id)
}

/// Profile with Taunt Damage (3978421159) and Taunt vs Klingon Armadas (1233558635) at rank 1.
fn profile() -> (SyntheticProfile, String) {
    profile_with_bonuses_and_buffs(
        serde_json::json!({}),
        &[(3_978_421_159, 1), (1_233_558_635, 1)],
    )
}

fn simulate_at_tier(
    registry: &DataRegistry,
    profile_id: &str,
    ship: &str,
    ship_tier: u32,
    hostile: &str,
    taunt: bool,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "ship": ship,
        "hostile": hostile,
        "crew": {"captain":"Spock","bridge":["Kirk","Phlox"]},
        "num_sims": 200,
        "seed": 7,
        "below_decks_slots": 0,
        "ship_tier": ship_tier,
        "ship_level": 90,
    });
    if taunt {
        body["support_buffs"] = serde_json::json!(["vindicator_taunt"]);
    }
    let response = simulate_payload(registry, &body.to_string(), Some(profile_id)).unwrap();
    serde_json::from_str(&response).unwrap()
}

fn simulate(
    registry: &DataRegistry,
    profile_id: &str,
    ship: &str,
    hostile: &str,
    taunt: bool,
) -> serde_json::Value {
    simulate_at_tier(registry, profile_id, ship, 6, hostile, taunt)
}

/// Mean fraction of the attacker's hull remaining.
fn attacker_hull_remaining(response: &serde_json::Value) -> f64 {
    response["stats"]["avg_hull_remaining"]
        .as_f64()
        .unwrap_or_else(|| panic!("no stats.avg_hull_remaining in {response}"))
}

/// Mean fraction of the hostile's hull removed (1 - average remaining hull fraction).
fn damage(response: &serde_json::Value) -> f64 {
    1.0 - response["stats"]["avg_defender_hull_remaining"]
        .as_f64()
        .unwrap_or_else(|| panic!("no stats.avg_defender_hull_remaining in {response}"))
}

fn without_warnings(mut response: serde_json::Value) -> serde_json::Value {
    response.as_object_mut().unwrap().remove("warnings");
    response
}

fn has_ignored_warning(response: &serde_json::Value) -> bool {
    response["warnings"].as_array().is_some_and(|warnings| {
        warnings.iter().any(|w| {
            w.as_str()
                .is_some_and(|w| w.contains("vindicator_taunt applies only to the_vindicator"))
        })
    })
}

#[test]
fn taunt_boosts_the_vindicator_vs_armada_only() {
    let (_dir, id) = profile();
    let registry = DataRegistry::load().expect("registry");

    let off = simulate(&registry, &id, "the_vindicator", ARMADA, false);
    let on = simulate(&registry, &id, "the_vindicator", ARMADA, true);
    assert!(
        damage(&on) > damage(&off) * 1.5,
        "Taunt should clearly raise damage vs an armada: off={} on={}",
        damage(&off),
        damage(&on)
    );
    assert!(!has_ignored_warning(&on));

    // Non-armada hostile: every Taunt row requires an Armada opponent.
    let off = simulate(&registry, &id, "the_vindicator", "1127817100", false);
    let on = simulate(&registry, &id, "the_vindicator", "1127817100", true);
    assert_eq!(without_warnings(off), without_warnings(on));
}

#[test]
fn taunt_is_ignored_on_other_ships() {
    let (_dir, id) = profile();
    let registry = DataRegistry::load().expect("registry");

    let off = simulate(&registry, &id, "uss_saladin", ARMADA, false);
    let on = simulate(&registry, &id, "uss_saladin", ARMADA, true);
    assert!(has_ignored_warning(&on), "missing ignored-for-ship warning");
    assert_eq!(without_warnings(off), without_warnings(on));
}

#[test]
fn taunt_shield_mitigation_and_armada_repair_raise_vindicator_survival_vs_armada_only() {
    let registry = DataRegistry::load().expect("registry");

    // Verify each survival seat individually (in a regime where that mechanic is active)
    // as well as combined. `avg_hull_remaining` is 0 unless the attacker wins, so keep
    // `weapon_damage` high enough to defeat the armada within the round limit.
    for (bonuses, buffs) in [
        // Mitigation alone only reduces bleedthrough while the shield stays intact.
        (
            serde_json::json!({"weapon_damage": 120.0, "hull_hp": 2.0, "shield_hp": 15.0}),
            vec![(4_181_985_846_i64, 10_u32)],
        ),
        // Shield repair helps when the un-repaired shield breaks mid-fight.
        (
            serde_json::json!({"weapon_damage": 180.0, "hull_hp": 12.0, "shield_hp": 0.5}),
            vec![(2_320_550_224_i64, 10_u32)],
        ),
        (
            serde_json::json!({"weapon_damage": 180.0, "hull_hp": 12.0, "shield_hp": 0.5}),
            vec![(4_181_985_846_i64, 10_u32), (2_320_550_224_i64, 10_u32)],
        ),
    ] {
        let (_dir, id) = profile_with_bonuses_and_buffs(bonuses, &buffs);
        let off = simulate_at_tier(&registry, &id, "the_vindicator", 15, ARMADA, false);
        let on = simulate_at_tier(&registry, &id, "the_vindicator", 15, ARMADA, true);
        let off_hull = attacker_hull_remaining(&off);
        let on_hull = attacker_hull_remaining(&on);
        assert!(
            0.0 < off_hull && off_hull < on_hull,
            "Taunt shield buffs {buffs:?} should improve survival vs armada: off={off_hull} on={on_hull}"
        );
        assert!(!has_ignored_warning(&on));
    }

    let (_dir, id) = profile_with_bonuses_and_buffs(
        serde_json::json!({"hull_hp": 400.0, "shield_hp": 50.0}),
        &[(4_181_985_846, 10), (2_320_550_224, 10)],
    );

    // Non-armada hostile: both rows require an Armada opponent.
    let off = simulate_at_tier(&registry, &id, "the_vindicator", 15, "1127817100", false);
    let on = simulate_at_tier(&registry, &id, "the_vindicator", 15, "1127817100", true);
    assert_eq!(without_warnings(off), without_warnings(on));

    // Other ships ignore the Vindicator Taunt toggle.
    let off = simulate(&registry, &id, "uss_saladin", ARMADA, false);
    let on = simulate(&registry, &id, "uss_saladin", ARMADA, true);
    assert!(has_ignored_warning(&on), "missing ignored-for-ship warning");
    assert_eq!(without_warnings(off), without_warnings(on));
}

#[test]
fn ultimate_plating_raises_vindicator_survival_vs_grade_6_solo_armada_only() {
    let (_dir, id) = profile_with_bonuses_and_buffs(
        serde_json::json!({
            "weapon_damage": 5_000_000.0,
            "hull_hp": 5.0,
            "shield_hp": 100.0,
            "apex_barrier": 5_000_000.0
        }),
        &[(3_556_967_991, 10)],
    );
    let registry = DataRegistry::load().expect("registry");

    // Grade 6 Conqueror Borg Solo Armada (level 62, id 3944011091, native HullSpec grade 6).
    let g6_solo = "3944011091";
    let off = simulate_at_tier(&registry, &id, "the_vindicator", 18, g6_solo, false);
    let on = simulate_at_tier(&registry, &id, "the_vindicator", 18, g6_solo, true);
    let off_hull = attacker_hull_remaining(&off);
    let on_hull = attacker_hull_remaining(&on);
    assert!(
        0.0 < off_hull && off_hull < on_hull,
        "Ultimate Plating should improve survival vs a Grade 6 solo armada: off={off_hull} on={on_hull}"
    );
    assert!(!has_ignored_warning(&on));

    // Non-Grade-6 solo armadas: Grade 5 (2556529950) and Grade 7 (3562654117) must be unchanged.
    for other_grade in ["2556529950", "3562654117"] {
        let off = simulate_at_tier(&registry, &id, "the_vindicator", 18, other_grade, false);
        let on = simulate_at_tier(&registry, &id, "the_vindicator", 18, other_grade, true);
        assert_eq!(
            without_warnings(off),
            without_warnings(on),
            "Ultimate Plating must not apply to non-Grade-6 solo armada {other_grade}"
        );
    }

    // Other ships ignore the Vindicator Taunt toggle.
    let off = simulate(&registry, &id, "uss_saladin", g6_solo, false);
    let on = simulate(&registry, &id, "uss_saladin", g6_solo, true);
    assert!(has_ignored_warning(&on), "missing ignored-for-ship warning");
    assert_eq!(without_warnings(off), without_warnings(on));
}
