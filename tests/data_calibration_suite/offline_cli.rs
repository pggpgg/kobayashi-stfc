//! Exercise the shipped binary, including the stdout contract consumed by agents.
use std::io::Write;
use std::process::{Command, Output, Stdio};

use kobayashi::data::data_registry::DataRegistry;
use kobayashi::server::api::{optimize_payload, simulate_payload};
use serde_json::Value;

const EXAMPLE: &str = include_str!("../../docs/examples/crew.json");
const SEARCH: &str = include_str!("../../docs/examples/search.json");

fn run(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kobayashi"))
        .args(args)
        .env("RUST_LOG", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// The example search for the win rate objective. With the default objective, a search saves learned
/// officer scores in the profile, and the next one gives other crews.
fn repeatable_search() -> Value {
    let mut request: Value = serde_json::from_str(SEARCH).unwrap();
    request["objective"] = "win_rate".into();
    request
}

fn json(args: &[&str]) -> Value {
    json_from(args, "")
}

fn json_from(args: &[&str], input: &str) -> Value {
    let result = run(args, input);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn catalog_matches_names_ids_and_duplicate_levels_with_stable_pagination() {
    let ships = json(&["catalog", "ships", "uss_enterprise_d", "--limit", "1"]);
    assert_eq!(ships["items"][0]["id"], "uss_enterprise_d");
    let officers = json(&["catalog", "officers", "ENT-E PICARD"]);
    assert_eq!(officers["items"][0]["id"], "ent-e-picard-556227");
    let lookup = ["catalog", "hostiles", "Takret Militia", "--level", "10"];
    let page = json(&lookup);
    assert!(page["total"].as_u64().unwrap() >= 2);
    let next = json(&[&lookup[..], &["--limit", "1", "--offset", "1"]].concat());
    assert_eq!(next["total"], page["total"]);
    assert_eq!(next["items"][0], page["items"][1]);
    assert_eq!(next["items"][0]["level"], 10);
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    assert_eq!(json(&["catalog", "officers", "__missing__"])["total"], 0);
    for args in [
        ["catalog", "ships", "--level", "4"],
        ["catalog", "officers", "--limit", "0"],
        ["catalog", "officers", "--limit", "101"],
    ] {
        assert!(!run(&args, "").status.success());
    }
}

#[test]
fn hostile_spawn_and_loot_filters_preserve_the_selected_id() {
    let page = json(&[
        "catalog",
        "hostiles",
        "Battleship",
        "--level",
        "55",
        "--system",
        "hAd'MET",
        "--resource",
        "ANTIMATTER",
    ]);
    let found = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "267224388")
        .expect("demo target in Had'met");
    assert_eq!(found["warp"], 80);
    assert_eq!(found["primary_resource_name"], "Antimatter Units");
    assert_eq!(found["has_loot"], true);
    assert!(found["system_names"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "Had'met"));
    let unknown = json(&[
        "catalog",
        "hostiles",
        "267224388",
        "--system",
        "missing-system",
    ]);
    assert_eq!(unknown["total"], 0);
    assert!(!run(&["catalog", "ships", "--resource", "ore"], "")
        .status
        .success());
}

#[test]
fn example_matches_the_server_including_warnings_context_and_seed() {
    let registry = DataRegistry::load().unwrap();
    let expected = simulate_payload(&registry, EXAMPLE, Some("demo")).unwrap();
    let result = json(&["evaluate", "--input", "docs/examples/crew.json"]);
    assert_eq!(result, serde_json::from_str::<Value>(&expected).unwrap());
    assert_eq!(result["stats"]["n"], 100);
    assert_eq!(result["seed"], 42);
    assert_eq!(result["resolved_context"]["opponent_kind"], "npc_hostile");
}

#[test]
fn search_matches_the_optimizer_with_the_requested_limit_and_profile() {
    let registry = DataRegistry::load().unwrap();
    let request = repeatable_search().to_string();
    let mut expected: Value =
        serde_json::from_str(&optimize_payload(&registry, &request, Some("demo")).unwrap())
            .unwrap();
    let mut result = json_from(&["search"], &request);
    // The two processes load separate registries. Even the reuse fingerprint
    // must match. Only wall-clock measurements can differ.
    for response in [&mut expected, &mut result] {
        response.as_object_mut().unwrap().remove("duration_ms");
        response["scenario"]["optimizer_funnel"]
            .as_object_mut()
            .unwrap()
            .remove("phase_durations_ms");
    }
    assert!(result["scenario"]["optimize_reuse_fingerprint"].is_string());
    assert_eq!(result, expected);
    assert_eq!(result["recommendations"].as_array().unwrap().len(), 3);
    assert!(result["total_recommendations"].as_u64().unwrap() > 3);
}

#[test]
fn search_returns_field_errors_and_continues_the_batch() {
    let mut req = repeatable_search();
    let valid = req.to_string();
    req["result_limit"] = 0.into();
    let input = format!("not-json\n{req}\r\n\n{valid}");
    let result = run(&["search", "--jsonl", "--profile", "demo"], &input);
    assert_eq!(result.status.code(), Some(2));
    let rows: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["status"], "error");
    assert_eq!(rows[1]["status"], "error");
    assert_eq!(rows[1]["errors"][0]["field"], "result_limit");
    assert_eq!(rows[2]["recommendations"].as_array().unwrap().len(), 3);
    let missing = run(&["search", "--profile", "../demo"], &valid);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
}

#[test]
fn a_single_draw_cannot_establish_a_certain_win_rate() {
    let mut req: Value = serde_json::from_str(EXAMPLE).unwrap();
    req["num_sims"] = 1.into();
    let result = run(&["evaluate"], &req.to_string());
    assert!(result.status.success());
    let response: Value = serde_json::from_slice(&result.stdout).unwrap();
    let stats = &response["stats"];
    assert_eq!(stats["n"], 1);
    let low = stats["win_rate_95_ci"][0].as_f64().unwrap();
    let high = stats["win_rate_95_ci"][1].as_f64().unwrap();
    // At either extreme the Wilson width for one trial is z² / (1 + z²).
    let z2 = 1.96 * 1.96;
    assert!((high - low - z2 / (1.0 + z2)).abs() < 1e-12);
}

#[test]
fn stream_keeps_order_and_reports_invalid_requests_without_stopping() {
    let mut req: Value = serde_json::from_str(EXAMPLE).unwrap();
    let first = req.to_string();
    req["seed"] = 43.into();
    let input = format!("{first}\r\n\nnot-json\n{{}}\n{req}");
    let result = run(&["evaluate", "--jsonl", "--profile", "demo"], &input);
    assert_eq!(result.status.code(), Some(2));
    let responses: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(responses.len(), 4);
    assert_eq!(responses[0]["seed"], 42);
    assert_eq!(responses[1]["status"], "error");
    assert!(responses[2]["message"].as_str().unwrap().contains("ship"));
    assert_eq!(responses[3]["seed"], 43);
}

#[test]
fn invalid_target_is_an_error_and_missing_profile_never_falls_back() {
    let invalid = run(
        &["evaluate"],
        &EXAMPLE.replace("uss_enterprise_d", "unknown-ship-xyz"),
    );
    assert_eq!(invalid.status.code(), Some(2));
    let response: Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(response["status"], "error");
    assert!(response["message"].as_str().unwrap().contains("ship"));
    let missing = run(&["evaluate", "--profile", "../demo"], "");
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
}

#[test]
fn help_and_version_exit_successfully() {
    for args in [
        &["--help"][..],
        &["--version"],
        &["evaluate", "--help"],
        &["search", "--help"],
        &["catalog", "--help"],
    ] {
        let output = run(args, "");
        assert!(output.status.success());
        assert!(!output.stdout.is_empty());
    }
}
