//! Exercise the same request validation and result assembly as the HTTP optimizer.
use kobayashi::data::data_registry::DataRegistry;
use kobayashi::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
use kobayashi::server::api::{
    parse_optimize_request_body, run_optimize, validate_request, OptimizePayloadError,
};
use serde_json::{json, Value};

fn run(registry: &DataRegistry, options: Value) -> Value {
    let mut body = json!({
        "ship":"uss_saladin", "ship_tier":9, "ship_level":45,
        "hostile":"1140710508", "max_candidates":32, "sims":64,
        "seed":7, "tiered_top_k":6, "strategy":"portfolio"
    });
    body.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let request = parse_optimize_request_body(&body.to_string()).unwrap();
    validate_request(registry, &request, 64).unwrap();
    // This profile has no folder, so no search saves learned officer scores for the next one.
    let profile = Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
    let response = run_optimize(registry, &request, profile).unwrap();
    assert!(response.recommendations.len() > 1);
    serde_json::to_value(response).unwrap()
}

#[test]
fn omitted_and_explicit_balanced_give_identical_seeded_recommendations() {
    let registry = DataRegistry::load().unwrap();
    let implicit = run(&registry, json!({}));
    let explicit = run(&registry, json!({"objective":"balanced"}));
    assert_eq!(implicit["scenario"]["objective"], "balanced");
    assert_eq!(implicit["recommendations"], explicit["recommendations"]);
}

#[test]
fn result_limit_preserves_search_and_full_ranking_annotations() {
    let registry = DataRegistry::load().unwrap();
    // Keep the same crews, budget and novelty ordering in both searches.
    let mut options = json!({
        "strategy":"exhaustive", "novelty_lambda":0.5, "novelty_diverse_top":5, "novelty_pool":12
    });
    let full = run(&registry, options.clone());
    assert!(full.get("total_recommendations").is_none());
    let rows = full["recommendations"].as_array().unwrap();
    assert!(rows.len() > 5);
    for limit in [3usize, 1000] {
        options["result_limit"] = json!(limit);
        let limited = run(&registry, options.clone());
        assert_eq!(limited["total_recommendations"], rows.len());
        assert_eq!(
            limited["recommendations"].as_array().unwrap(),
            &rows[..limit.min(rows.len())]
        );
        assert_eq!(
            limited["scenario"]["optimizer_funnel"]["final_result_count"],
            full["scenario"]["optimizer_funnel"]["final_result_count"]
        );
    }
    let body = json!({"ship":"uss_saladin","hostile":"1140710508","result_limit":0});
    let request = parse_optimize_request_body(&body.to_string()).unwrap();
    assert!(matches!(validate_request(&registry, &request, 64),
        Err(OptimizePayloadError::Validation(e)) if e.errors.iter().any(|i|i.field=="result_limit")));
}

#[test]
fn optimizer_uses_the_same_objective_for_search_and_response_assembly() {
    let registry = DataRegistry::load().unwrap();
    for (objective, field, strategy) in [
        ("round_one", "r1_kill_rate", "tiered"),
        ("hull_remaining", "avg_hull_remaining", "portfolio"),
        ("damage_dealt", "avg_defender_hull_remaining", "exhaustive"),
        ("win_rate", "win_rate", "random_stratified"),
    ] {
        let body = run(
            &registry,
            json!({"objective":objective,"strategy":strategy}),
        );
        assert_eq!(body["scenario"]["objective"], objective);
        let metric = |r: &Value| {
            let v = r[field].as_f64().unwrap();
            if objective == "damage_dealt" {
                1.0 - v
            } else {
                v
            }
        };
        let rows = body["recommendations"].as_array().unwrap();
        assert!(
            rows.windows(2).all(|w| metric(&w[0]) >= metric(&w[1])),
            "{objective}"
        );
    }
}

#[test]
fn incompatible_objectives_are_rejected_instead_of_silently_changing_the_goal() {
    let registry = DataRegistry::load().unwrap();
    let mut body = json!({"ship":"uss_saladin","hostile":"1140710508","objective":"unknown"});
    assert!(parse_optimize_request_body(&body.to_string()).is_err());
    body["objective"] = json!("win_rate");
    for (key, value) in [
        ("strategy", json!("linear_eval")),
        ("chain", json!({"enabled":true,"kills_target":3})),
    ] {
        let mut request = body.clone();
        request[key] = value;
        let parsed = parse_optimize_request_body(&request.to_string()).unwrap();
        assert!(matches!(validate_request(&registry,&parsed,64),
            Err(OptimizePayloadError::Validation(e)) if e.errors.iter().any(|i|i.field=="objective")));
    }
}

#[test]
fn loot_per_hull_objective_populates_summary_and_ranks_descending() {
    let registry = DataRegistry::load().unwrap();
    let body = run(
        &registry,
        json!({"objective": "loot_per_hull", "strategy": "portfolio"}),
    );
    assert_eq!(body["scenario"]["objective"], "loot_per_hull");
    let rows = body["recommendations"].as_array().unwrap();
    assert!(rows.len() > 1);
    for row in rows {
        let lph = row
            .get("loot_per_hull")
            .expect("loot_per_hull summary present on every recommendation");
        let score = lph["normalized_score"].as_f64().unwrap();
        let expected = lph["expected_loot_per_hull"].as_f64().unwrap();
        assert!(score.is_finite() && score >= 0.0);
        assert!(expected.is_finite() && expected >= 0.0);
    }
    assert!(rows.windows(2).all(|w| {
        w[0]["loot_per_hull"]["normalized_score"].as_f64().unwrap()
            >= w[1]["loot_per_hull"]["normalized_score"].as_f64().unwrap()
    }));

    // Rejected when combined with chain mode or linear_eval.
    for (key, value) in [
        ("strategy", json!("linear_eval")),
        ("chain", json!({"enabled": true, "kills_target": 3})),
    ] {
        let mut bad = json!({
            "ship": "uss_saladin",
            "hostile": "1140710508",
            "objective": "loot_per_hull"
        });
        bad[key] = value;
        let parsed = parse_optimize_request_body(&bad.to_string()).unwrap();
        assert!(matches!(
            validate_request(&registry, &parsed, 64),
            Err(OptimizePayloadError::Validation(e)) if e.errors.iter().any(|i| i.field == "objective")
        ));
    }
}

#[test]
fn loot_per_kill_reports_the_win_weighted_payout_in_search_order() {
    let registry = DataRegistry::load().unwrap();
    for strategy in [
        "portfolio",
        "tiered",
        "exhaustive",
        "random_stratified",
        "genetic",
    ] {
        let body = run(
            &registry,
            json!({
                "objective":"loot_per_kill","strategy":strategy,
                "max_candidates":128,"below_decks_slots":0,
                "ship":"enterprise_nx_01","ship_tier":12,"ship_level":60,"hostile":"1284290168"
            }),
        );
        assert_eq!(body["scenario"]["objective"], "loot_per_kill");
        let mut last = f64::INFINITY;
        for row in body["recommendations"].as_array().unwrap() {
            assert!(row.get("chain").is_none() && row.get("loot_per_hull").is_none());
            let loot = &row["loot_per_kill"];
            assert_eq!(loot["resource_name"], "Tech Module");
            let value = loot["expected_loot_per_attempt"].as_f64().unwrap();
            assert!(value <= last, "{strategy}");
            last = value;
            assert_eq!(
                value,
                row["win_rate"].as_f64().unwrap() * loot["loot_per_kill"].as_f64().unwrap()
            );
            assert!(loot["expected_loot_per_attempt_ci_low"].as_f64().unwrap() <= value);
            assert!(loot["expected_loot_per_attempt_ci_high"].as_f64().unwrap() >= value);
        }
    }
}
