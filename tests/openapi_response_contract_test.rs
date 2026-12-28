//! Validate live JSON responses from the Axum router against bundled OpenAPI 3.1 component schemas.

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::profile_index::DEMO_PROFILE_ID;
use kobayashi::server::openapi::OPENAPI_YAML;
use kobayashi::server::routes::build_router;
use serde_json::Value;
use std::net::SocketAddr;
use tower::ServiceExt;

fn openapi_spec_json() -> Value {
    let yaml: serde_yaml::Value =
        serde_yaml::from_str(OPENAPI_YAML).expect("OpenAPI YAML must parse");
    serde_json::to_value(yaml).expect("OpenAPI YAML → JSON")
}

fn rewrite_component_refs(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get_mut("$ref") {
                if let Some(rest) = s.strip_prefix("#/components/schemas/") {
                    *s = format!("#/$defs/{rest}");
                }
            }
            for v in map.values_mut() {
                rewrite_component_refs(v);
            }
        }
        Value::Array(items) => {
            for v in items.iter_mut() {
                rewrite_component_refs(v);
            }
        }
        _ => {}
    }
}

fn validator_for_schema(spec: &Value, schema_name: &str) -> jsonschema::Validator {
    let mut defs = spec
        .pointer("/components/schemas")
        .unwrap_or_else(|| panic!("OpenAPI missing components.schemas"))
        .clone();
    rewrite_component_refs(&mut defs);
    let bundle = serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$defs": defs,
        "$ref": format!("#/$defs/{schema_name}")
    });
    jsonschema::validator_for(&bundle).unwrap_or_else(|e| {
        panic!("compile JSON Schema for {schema_name}: {e}");
    })
}

async fn get_json_200(path: &str) -> Value {
    let registry = DataRegistry::load().expect("data registry");
    let app = build_router(registry);
    let addr: SocketAddr = "127.0.0.1:12345".parse().expect("loopback");
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .expect("request");
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.oneshot(req).await.expect("oneshot");
    assert_eq!(resp.status(), StatusCode::OK, "GET {path} expected 200");
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    serde_json::from_slice(&body).unwrap_or_else(|e| {
        panic!(
            "GET {path} invalid JSON: {e}; body={}",
            String::from_utf8_lossy(&body)
        )
    })
}

fn assert_valid(spec: &Value, schema_name: &str, instance: &Value) {
    let validator = validator_for_schema(spec, schema_name);
    if let Err(e) = validator.validate(instance) {
        panic!("{schema_name} validation failed: {e}\ninstance={instance}");
    }
}

#[tokio::test]
async fn catalog_search_is_bounded_and_profile_independent() {
    let spec = openapi_spec_json();
    let app = build_router(DataRegistry::load().unwrap());
    let query = |path: &'static str, expected: StatusCode| {
        let app = app.clone();
        async move {
            let addr: SocketAddr = "127.0.0.1:12345".parse().unwrap();
            let request = Request::get(path)
                .header("x-profile-id", "nonexistent-profile")
                .extension(ConnectInfo(addr))
                .body(Body::empty())
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{path}");
            assert_eq!(response.headers()["content-type"], "application/json");
            let body = axum::body::to_bytes(response.into_body(), 256 * 1024)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    };
    let ships = query(
        "/api/catalog/ships?q=uss_enterprise_d&limit=1",
        StatusCode::OK,
    )
    .await;
    assert_valid(&spec, "CatalogPage", &ships);
    assert_eq!(ships["items"][0]["id"], "uss_enterprise_d");
    let officers = query("/api/catalog/officers?q=ENT-E+Picard", StatusCode::OK).await;
    assert_valid(&spec, "CatalogPage", &officers);
    assert_eq!(officers["items"][0]["id"], "ent-e-picard-556227");
    let page = query(
        "/api/catalog/hostiles?q=Battleship&level=55&system=hAd%27MET&resource=Antimatter",
        StatusCode::OK,
    )
    .await;
    assert_valid(&spec, "CatalogPage", &page);
    let target = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "267224388")
        .unwrap();
    assert_eq!(target["warp"], 80);
    assert_eq!(target["primary_resource_name"], "Antimatter Units");
    let all = query("/api/catalog/hostiles", StatusCode::OK).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 20);
    let next = query("/api/catalog/hostiles?offset=1&limit=1", StatusCode::OK).await;
    assert_eq!(next["total"], all["total"]);
    assert_eq!(next["items"][0], all["items"][1]);
    let empty = query("/api/catalog/hostiles?offset=1000000", StatusCode::OK).await;
    assert_eq!(empty["items"], serde_json::json!([]));
    assert_eq!(empty["total"], all["total"]);

    for path in [
        "/api/catalog/other",
        "/api/catalog/ships?level=10",
        "/api/catalog/officers?system=Sol",
        "/api/catalog/ships?resource=ore",
        "/api/catalog/officers?limit=0",
        "/api/catalog/hostiles?limit=101",
        "/api/catalog/hostiles?level=-1",
        "/api/catalog/ships?offset=invalid",
        "/api/catalog/hostiles?limit=1&limit=2",
        "/api/catalog/ships?typo=1",
    ] {
        let error = query(path, StatusCode::BAD_REQUEST).await;
        assert_valid(&spec, "CatalogError", &error);
    }
    let mut missing = DataRegistry::load().unwrap();
    std::sync::Arc::get_mut(&mut missing).unwrap().ship_index = None;
    let request = Request::get("/api/catalog/ships")
        .extension(ConnectInfo(
            "127.0.0.1:12345".parse::<SocketAddr>().unwrap(),
        ))
        .body(Body::empty())
        .unwrap();
    let response = build_router(missing).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[serial_test::serial]
#[tokio::test]
async fn read_only_get_json_matches_openapi_schemas() {
    let spec = openapi_spec_json();

    let health = get_json_200("/api/health").await;
    assert_valid(&spec, "HealthResponse", &health);

    let coverage = get_json_200("/api/mechanics/coverage").await;
    assert_valid(&spec, "MechanicsCoverageResponse", &coverage);

    let data_version = get_json_200("/api/data/version").await;
    assert_valid(&spec, "DataVersionResponse", &data_version);
    assert!(data_version.get("optimize_input_fingerprint").is_none());
    let scoped = get_json_200("/api/data/version?profile=demo").await;
    assert_valid(&spec, "DataVersionResponse", &scoped);
    let fingerprint = kobayashi::data::optimize_fingerprint::compute_reuse_fingerprint(
        &DataRegistry::load().unwrap(),
        Some(DEMO_PROFILE_ID),
        &Default::default(),
    )
    .encode();
    assert_eq!(
        scoped["optimize_input_fingerprint"],
        fingerprint.rsplit_once(':').unwrap().0
    );

    let officers = get_json_200("/api/officers").await;
    assert_valid(&spec, "OfficersListResponse", &officers);

    let ships = get_json_200("/api/ships").await;
    assert_valid(&spec, "ShipsListResponse", &ships);

    let hostiles = get_json_200("/api/hostiles").await;
    assert_valid(&spec, "HostilesListResponse", &hostiles);

    let heuristics = get_json_200("/api/heuristics").await;
    assert_valid(&spec, "HeuristicsListResponse", &heuristics);

    let forbidden = get_json_200("/api/forbidden-tech").await;
    assert_valid(&spec, "ForbiddenTechCatalogResponse", &forbidden);

    let profiles = get_json_200("/api/profiles").await;
    assert_valid(&spec, "ProfilesListResponse", &profiles);

    let tiers = get_json_200("/api/ships/Saladin/tiers-levels").await;
    assert_valid(&spec, "ShipTiersLevelsResponse", &tiers);

    let estimate =
        get_json_200("/api/optimize/estimate?ship=Saladin&hostile=2918121098&sims=100").await;
    assert_valid(&spec, "OptimizeEstimateResponse", &estimate);
}

async fn post_json_200(path: &str, payload: Value) -> Value {
    let registry = DataRegistry::load().expect("data registry");
    let app = build_router(registry);
    let addr: SocketAddr = "127.0.0.1:12345".parse().expect("loopback");
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .header("x-profile-id", DEMO_PROFILE_ID)
        .body(Body::from(payload.to_string()))
        .expect("request");
    req.extensions_mut().insert(ConnectInfo(addr));
    let resp = app.oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    assert_eq!(
        status,
        StatusCode::OK,
        "POST {path} expected 200; body={}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap_or_else(|e| {
        panic!(
            "POST {path} invalid JSON: {e}; body={}",
            String::from_utf8_lossy(&body)
        )
    })
}

#[serial_test::serial]
#[tokio::test]
async fn track_b_post_json_matches_openapi_schemas() {
    let spec = openapi_spec_json();

    let cf = post_json_200(
        "/api/crew/counterfactual",
        serde_json::json!({
            "ship": "uss_saladin",
            "hostile": "1140710508",
            "below_decks_slots": 2,
            "num_sims": 60,
            "seed": 17,
            "unavailable_officers": ["Cadet Uhura"],
            "max_substitutes_per_slot": 2,
            "max_substitute_crews": 3,
            "crew": {
                "captain": "Cadet Uhura",
                "bridge": ["Badgey", "Nesmith"],
                "below_deck": ["Odo", "Harry Kim"]
            }
        }),
    )
    .await;
    assert_valid(&spec, "CrewCounterfactualResponse", &cf);

    let fleet = post_json_200(
        "/api/fleet/allocate",
        serde_json::json!({
            "objective": "min_regret",
            "sims_per_crew": 60,
            "candidates_per_slot": 24,
            "seed": 23,
            "slots": [
                {
                    "label": "Dock 1",
                    "ship": "uss_saladin",
                    "hostile": "1140710508",
                    "below_decks_slots": 2,
                    "priority_weight": 1.0
                },
                {
                    "label": "Dock 2",
                    "ship": "enterprise_nx_01",
                    "hostile": "1120713907",
                    "below_decks_slots": 2,
                    "priority_weight": 1.0
                }
            ]
        }),
    )
    .await;
    assert_valid(&spec, "FleetAllocateResponse", &fleet);
}
