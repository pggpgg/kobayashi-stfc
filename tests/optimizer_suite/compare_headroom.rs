//! `POST /api/compare/headroom`: one crew set evaluated against several ladder rungs.
//!
//! Payload-level tests call `compare_headroom_payload` directly. Every one passes
//! `NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS`, the synthetic "no imported roster" profile, so seat
//! legality uses the full canonical catalog and nothing here reads or writes a real player profile.

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Method, Request};
use kobayashi::data::data_registry::DataRegistry;
use kobayashi::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
use kobayashi::server::api::{
    compare_headroom_payload, simulate_payload, HeadroomError, MAX_HEADROOM_CREWS,
    MAX_HEADROOM_RUNGS,
};
use kobayashi::server::routes::build_router;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

/// SURGEWALKER DEVOURER at levels 78, 80 and 81 (ascending), from `data/hostiles/index.json`.
const RUNG_L78: &str = "2069020039";
const RUNG_L80: &str = "2832534255";
const RUNG_L81: &str = "2918121098";

fn registry() -> &'static Arc<DataRegistry> {
    static REGISTRY: OnceLock<Arc<DataRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| DataRegistry::load().expect("data registry required for tests"))
}

fn crew_a() -> Value {
    json!({
        "captain": "718-0-2509d7",
        "bridge": ["kirk-1323b6", "spock-c04738"],
        "below_deck": ["scotty-a83cb5", "uhura-ea117c", "kira-nerys-a5253a"]
    })
}

/// Same captain and bridge, a different below-decks seat, so the two crews genuinely differ.
fn crew_b() -> Value {
    json!({
        "captain": "718-0-2509d7",
        "bridge": ["kirk-1323b6", "spock-c04738"],
        "below_deck": ["scotty-a83cb5", "uhura-ea117c", null]
    })
}

fn request(crews: &[Value], hostiles: &[&str], sims: u32) -> Value {
    json!({
        "ship": "uss_saladin",
        "ship_level": 25,
        "hostiles": hostiles,
        "crews": crews,
        "num_sims": sims,
        "seed": 7,
        "below_decks_slots": 3
    })
}

fn run(body: &Value) -> Result<Value, HeadroomError> {
    compare_headroom_payload(
        registry(),
        &body.to_string(),
        Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
    )
    .map(|payload| serde_json::from_str(&payload).expect("headroom json"))
}

fn validation_message(body: &Value) -> String {
    match run(body) {
        Err(HeadroomError::Validation(message)) => message,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

#[test]
fn headroom_returns_a_crew_by_rung_matrix() {
    let hostiles = [RUNG_L78, RUNG_L80, RUNG_L81];
    let response = run(&request(&[crew_a(), crew_b()], &hostiles, 200)).expect("headroom ok");

    assert_eq!(response["status"], "ok");
    assert_eq!(response["seed"], 7);
    assert_eq!(response["num_sims"], 200);
    assert!(response.get("chain_kills_target").is_none());

    let rungs = response["rungs"].as_array().expect("rungs");
    let ids: Vec<&str> = rungs
        .iter()
        .map(|r| r["hostile"].as_str().expect("hostile id"))
        .collect();
    assert_eq!(ids, hostiles, "rungs keep the request order");
    for rung in rungs {
        assert!(rung["resolved_context"]["primary_enemy_type"].is_string());
    }

    let crews = response["crews"].as_array().expect("crews");
    assert_eq!(crews.len(), 2);
    for (position, crew) in crews.iter().enumerate() {
        assert_eq!(crew["input_index"], position);
        assert_eq!(crew["captain"].as_str().map(str::is_empty), Some(false));
        let cells = crew["cells"].as_array().expect("cells");
        assert_eq!(cells.len(), hostiles.len(), "one cell per rung");
        for cell in cells {
            assert_eq!(cell["trials"], 200);
            let win = cell["win_rate"].as_f64().expect("win_rate");
            let low = cell["win_rate_ci_low"].as_f64().expect("ci low");
            let high = cell["win_rate_ci_high"].as_f64().expect("ci high");
            assert!((0.0..=1.0).contains(&win));
            assert!(
                low <= win + 1e-9 && win <= high + 1e-9,
                "{low} {win} {high}"
            );
            let outcomes = win
                + cell["stall_rate"].as_f64().expect("stall_rate")
                + cell["loss_rate"].as_f64().expect("loss_rate");
            assert!((outcomes - 1.0).abs() < 1e-6, "win+stall+loss = {outcomes}");
        }
    }
}

#[test]
fn headroom_is_deterministic_for_the_same_inputs_and_seed() {
    let body = request(&[crew_a(), crew_b()], &[RUNG_L78, RUNG_L81], 200);
    let first = run(&body).expect("first");
    let second = run(&body).expect("second");
    assert_eq!(first, second);

    let mut reseeded = body.clone();
    reseeded["seed"] = json!(8);
    let other = run(&reseeded).expect("reseeded");
    assert_eq!(other["seed"], 8);
}

/// A cell is the optimizer's own Monte Carlo, not a second implementation: it must equal what
/// `/api/simulate` reports for the same crew, rung and seed.
#[test]
fn headroom_cell_equals_simulate_for_the_same_crew_rung_and_seed() {
    let headroom =
        run(&request(&[crew_a(), crew_b()], &[RUNG_L78, RUNG_L81], 300)).expect("headroom ok");
    let simulate = |hostile: &str| -> Value {
        let body = json!({
            "ship": "uss_saladin", "ship_level": 25, "hostile": hostile,
            "crew": crew_a(), "num_sims": 300, "seed": 7, "below_decks_slots": 3
        });
        let payload = simulate_payload(
            registry(),
            &body.to_string(),
            Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
        )
        .expect("simulate ok");
        serde_json::from_str(&payload).expect("simulate json")
    };
    for (rung_index, hostile) in [RUNG_L78, RUNG_L81].into_iter().enumerate() {
        let sim = simulate(hostile);
        let cell = &headroom["crews"][0]["cells"][rung_index];
        for (cell_key, stats_key) in [
            ("win_rate", "win_rate"),
            ("stall_rate", "stall_rate"),
            ("loss_rate", "loss_rate"),
            ("avg_hull_remaining", "avg_hull_remaining"),
            ("avg_defender_hull_remaining", "avg_defender_hull_remaining"),
        ] {
            assert_eq!(
                cell[cell_key].as_f64(),
                sim["stats"][stats_key].as_f64(),
                "{cell_key} at {hostile}"
            );
        }
    }
}

#[test]
fn chain_grind_reports_the_chain_success_rate() {
    let mut body = request(&[crew_a()], &[RUNG_L78], 300);
    let single = run(&body).expect("single-fight headroom");
    body["chain"] = json!({"enabled": true, "kills_target": 3});
    let chain = run(&body).expect("chain headroom");

    assert_eq!(chain["chain_kills_target"], 3);
    let single_win = single["crews"][0]["cells"][0]["win_rate"].as_f64().unwrap();
    let chain_win = chain["crews"][0]["cells"][0]["win_rate"].as_f64().unwrap();
    assert!(
        chain_win <= single_win + 1e-9,
        "completing 3 kills in a row ({chain_win}) cannot beat winning one fight ({single_win})"
    );
}

#[test]
fn an_illegal_crew_is_skipped_with_a_warning() {
    let illegal =
        json!({"captain": "no-such-officer-id", "bridge": [null, null], "below_deck": []});
    let response = run(&request(&[illegal, crew_a()], &[RUNG_L78, RUNG_L80], 200))
        .expect("the legal crew still runs");
    let crews = response["crews"].as_array().expect("crews");
    assert_eq!(crews.len(), 1);
    assert_eq!(
        crews[0]["input_index"], 1,
        "points back at the request position"
    );
    assert!(response["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .any(|w| w
            .as_str()
            .is_some_and(|s| s.contains("crews[0] was skipped"))));
}

#[test]
fn request_limits_are_enforced_before_any_simulation() {
    let hostiles = [RUNG_L78, RUNG_L80];

    let no_crews = validation_message(&request(&[], &hostiles, 200));
    assert!(no_crews.contains("crews"), "{no_crews}");

    let many_crews = vec![crew_a(); MAX_HEADROOM_CREWS + 1];
    let too_many_crews = validation_message(&request(&many_crews, &hostiles, 200));
    assert!(too_many_crews.contains("crews"), "{too_many_crews}");

    let no_rungs = validation_message(&request(&[crew_a()], &[], 200));
    assert!(no_rungs.contains("hostiles"), "{no_rungs}");

    let many_rungs = vec![RUNG_L80; MAX_HEADROOM_RUNGS + 1];
    let too_many_rungs = validation_message(&request(&[crew_a()], &many_rungs, 200));
    assert!(too_many_rungs.contains("hostiles"), "{too_many_rungs}");

    for sims in [99, 20_001] {
        let message = validation_message(&request(&[crew_a()], &hostiles, sims));
        assert!(message.contains("num_sims"), "{sims}: {message}");
    }

    // 10 crews x 8 rungs x 20,000 sims x a 5-kill chain is 8M fights: over the total budget even
    // though every individual dimension is within range.
    let mut over_budget = request(
        &vec![crew_a(); MAX_HEADROOM_CREWS],
        &[
            "2069020039",
            "2832534255",
            "2918121098",
            "3928421881",
            "555737898",
            "3990502696",
            "3437840807",
            "868546750",
        ],
        20_000,
    );
    over_budget["chain"] = json!({"enabled": true, "kills_target": 5});
    let message = validation_message(&over_budget);
    assert!(message.contains("simulated fights"), "{message}");
}

#[test]
fn bad_scenarios_are_rejected_rather_than_simulated_as_placeholders() {
    let duplicate = validation_message(&request(&[crew_a()], &[RUNG_L80, RUNG_L80], 200));
    assert!(duplicate.contains("distinct"), "{duplicate}");

    let unknown = validation_message(&request(
        &[crew_a()],
        &[RUNG_L80, "0000-not-a-hostile"],
        200,
    ));
    assert!(unknown.contains("unknown hostile"), "{unknown}");

    let mut bad_ship = request(&[crew_a()], &[RUNG_L80], 200);
    bad_ship["ship"] = json!("not_a_real_ship");
    assert!(validation_message(&bad_ship).contains("unknown ship"));

    let mut bad_chain = request(&[crew_a()], &[RUNG_L80], 200);
    bad_chain["chain"] = json!({"enabled": true});
    assert!(validation_message(&bad_chain).contains("kills_target"));

    let mut bad_enemy = request(&[crew_a()], &[RUNG_L80], 200);
    bad_enemy["enemy_type"] = json!("not_an_enemy_type");
    assert!(validation_message(&bad_enemy).contains("unknown enemy_type"));

    let illegal =
        json!({"captain": "no-such-officer-id", "bridge": [null, null], "below_deck": []});
    let none_legal = validation_message(&request(&[illegal], &[RUNG_L80], 200));
    assert!(none_legal.contains("none of the crews"), "{none_legal}");
}

#[test]
fn malformed_json_is_a_parse_error() {
    let result = compare_headroom_payload(registry(), r#"{"ship": 3}"#, None);
    assert!(matches!(result, Err(HeadroomError::Parse(_))));
}

async fn post(path: &str, body: &Value) -> (u16, Value) {
    let app = build_router(registry().clone());
    let addr: SocketAddr = "127.0.0.1:12345".parse().expect("loopback");
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .header("x-profile-id", NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS)
        .body(Body::from(body.to_string()))
        .expect("request");
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.oneshot(req).await.expect("response");
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[serial_test::serial]
#[tokio::test]
async fn route_serves_the_matrix_and_maps_validation_to_400() {
    let ok = request(&[crew_a(), crew_b()], &[RUNG_L78, RUNG_L80], 200);
    let (status, body) = post("/api/compare/headroom", &ok).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["crews"].as_array().map(Vec::len), Some(2));
    assert_eq!(body["rungs"].as_array().map(Vec::len), Some(2));

    let too_many_sims = request(&[crew_a()], &[RUNG_L78], 20_001);
    let (status, body) = post("/api/compare/headroom", &too_many_sims).await;
    assert_eq!(status, 400, "{body}");
    assert!(body["message"]
        .as_str()
        .is_some_and(|m| m.contains("num_sims")));

    let (status, _) = post("/api/compare/headroom", &json!({"ship": "uss_saladin"})).await;
    assert_eq!(
        status, 400,
        "a body missing required fields is a client error"
    );
}
