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

/// Profile with Taunt Damage (3978421159) and Taunt vs Klingon Armadas (1233558635) at rank 1.
fn profile() -> (SyntheticProfile, String) {
    fs::create_dir_all("profiles").unwrap();
    let root = fs::canonicalize("profiles").unwrap();
    let id = format!("vindicator-taunt-{}", uuid::Uuid::new_v4().simple());
    let path = root.join(&id);
    fs::create_dir(&path).unwrap();
    let dir = SyntheticProfile { root, path };
    fs::write(
        dir.path.join("research.imported.json"),
        serde_json::json!({"research":[]}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.path.join("buffs.imported.json"),
        serde_json::json!({"buffs":[
            {"bid":3978421159_i64,"level":1},
            {"bid":1233558635_i64,"level":1}
        ]})
        .to_string(),
    )
    .unwrap();
    (dir, id)
}

fn simulate(
    registry: &DataRegistry,
    profile_id: &str,
    ship: &str,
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
        "ship_tier": 6,
        "ship_level": 90,
    });
    if taunt {
        body["support_buffs"] = serde_json::json!(["vindicator_taunt"]);
    }
    let response = simulate_payload(registry, &body.to_string(), Some(profile_id)).unwrap();
    serde_json::from_str(&response).unwrap()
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
