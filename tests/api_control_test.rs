use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use doggy_dns_console::api::state::{ApiState, Probe};
use doggy_dns_console::datasource::fixture::FixtureSource;
use doggy_dns_console::datasource::{FixedClock, InstanceControl, InstanceSource, TelemetrySource};
use doggy_dns_console::domain::{AclChange, AclState, LogLevelChange, LogLevelState};
use doggy_dns_console::error::DataError;
use doggy_dns_console::service::ConsoleService;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const NOW: i64 = 1_761_436_800_000;

struct AlwaysHealthy;

#[async_trait]
impl Probe for AlwaysHealthy {
    async fn probe(&self) -> Result<(), DataError> {
        Ok(())
    }
}

fn fixture() -> Arc<FixtureSource> {
    Arc::new(FixtureSource::new(Arc::new(FixedClock(NOW))))
}

fn router(service: ConsoleService, instances: Arc<dyn InstanceSource>) -> axum::Router {
    doggy_dns_console::api::business_router(ApiState {
        service: Arc::new(service),
        instances,
        openobserve_health: Arc::new(AlwaysHealthy),
        openobserve_mcp_health: None,
        model_configured: true,
        analysis: None,
    })
}

fn app_with_control() -> axum::Router {
    let fixture = fixture();
    let service = ConsoleService::new(
        fixture.clone() as Arc<dyn TelemetrySource>,
        fixture.clone() as Arc<dyn InstanceSource>,
        Arc::new(FixedClock(NOW)),
    )
    .with_control(fixture.clone());
    router(service, fixture as Arc<dyn InstanceSource>)
}

fn app_without_control() -> axum::Router {
    let fixture = fixture();
    let service = ConsoleService::new(
        fixture.clone() as Arc<dyn TelemetrySource>,
        fixture.clone() as Arc<dyn InstanceSource>,
        Arc::new(FixedClock(NOW)),
    );
    router(service, fixture as Arc<dyn InstanceSource>)
}

struct FailingControl;

#[async_trait]
impl InstanceControl for FailingControl {
    async fn set_log_level(
        &self,
        _id: &str,
        _change: LogLevelChange,
    ) -> Result<LogLevelState, DataError> {
        Err(DataError::Control(
            "upstream rejected the change".to_string(),
        ))
    }

    async fn flush_cache(
        &self,
        _id: &str,
        _flush: doggy_dns_console::domain::CacheFlush,
    ) -> Result<doggy_dns_console::domain::CacheFlushResult, DataError> {
        Err(DataError::Control(
            "upstream rejected the flush".to_string(),
        ))
    }

    async fn set_acl(&self, _id: &str, _change: AclChange) -> Result<AclState, DataError> {
        Err(DataError::Control(
            "upstream rejected the policy".to_string(),
        ))
    }

    async fn set_rrl(
        &self,
        _id: &str,
        _change: doggy_dns_console::domain::RrlChange,
    ) -> Result<doggy_dns_console::domain::RrlState, DataError> {
        Err(DataError::Control(
            "upstream rejected the policy".to_string(),
        ))
    }

    async fn reload_config(
        &self,
        _id: &str,
        _request: doggy_dns_console::domain::ReloadRequest,
    ) -> Result<doggy_dns_console::domain::ReloadOutcome, DataError> {
        Err(DataError::Control(
            "upstream rejected the reload".to_string(),
        ))
    }

    async fn explain_query(
        &self,
        _id: &str,
        _query: doggy_dns_console::domain::ExplainQuery,
    ) -> Result<doggy_dns_console::domain::ExplainResult, DataError> {
        Err(DataError::Control(
            "upstream rejected the explanation".to_string(),
        ))
    }
}

fn app_with_failing_control() -> axum::Router {
    let fixture = fixture();
    let service = ConsoleService::new(
        fixture.clone() as Arc<dyn TelemetrySource>,
        fixture.clone() as Arc<dyn InstanceSource>,
        Arc::new(FixedClock(NOW)),
    )
    .with_control(Arc::new(FailingControl));
    router(service, fixture as Arc<dyn InstanceSource>)
}

/// Models the instance rejecting the policy it was sent (a bad CIDR or enum
/// value is `invalid_params` upstream), which the console deliberately does not
/// validate itself.
struct RejectingControl;

#[async_trait]
impl InstanceControl for RejectingControl {
    async fn set_log_level(
        &self,
        _id: &str,
        _change: LogLevelChange,
    ) -> Result<LogLevelState, DataError> {
        Err(DataError::Control("unused".to_string()))
    }

    async fn flush_cache(
        &self,
        _id: &str,
        _flush: doggy_dns_console::domain::CacheFlush,
    ) -> Result<doggy_dns_console::domain::CacheFlushResult, DataError> {
        Err(DataError::Control("unused".to_string()))
    }

    async fn set_acl(&self, _id: &str, _change: AclChange) -> Result<AclState, DataError> {
        Err(DataError::Invalid("invalid CIDR: bad-cidr".to_string()))
    }

    async fn set_rrl(
        &self,
        _id: &str,
        _change: doggy_dns_console::domain::RrlChange,
    ) -> Result<doggy_dns_console::domain::RrlState, DataError> {
        Err(DataError::Invalid(
            "rrl.ipv4_prefix_len must be at most 32, got 33".to_string(),
        ))
    }

    async fn reload_config(
        &self,
        _id: &str,
        _request: doggy_dns_console::domain::ReloadRequest,
    ) -> Result<doggy_dns_console::domain::ReloadOutcome, DataError> {
        Err(DataError::Invalid(
            "generation changed: expected 1, current 2".to_string(),
        ))
    }

    async fn explain_query(
        &self,
        _id: &str,
        _query: doggy_dns_console::domain::ExplainQuery,
    ) -> Result<doggy_dns_console::domain::ExplainResult, DataError> {
        Err(DataError::Invalid("invalid client_ip".to_string()))
    }
}

fn app_with_rejecting_control() -> axum::Router {
    let fixture = fixture();
    let service = ConsoleService::new(
        fixture.clone() as Arc<dyn TelemetrySource>,
        fixture.clone() as Arc<dyn InstanceSource>,
        Arc::new(FixedClock(NOW)),
    )
    .with_control(Arc::new(RejectingControl));
    router(service, fixture as Arc<dyn InstanceSource>)
}

async fn status_body(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn post_log_level(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/log-level"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

async fn detail(app: axum::Router, id: &str) -> Value {
    let response = app
        .oneshot(
            Request::get(format!("/api/instances/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await.1
}

#[tokio::test]
async fn detail_reports_whether_runtime_control_is_enabled() {
    assert_eq!(
        detail(app_with_control(), "dns-node-1").await["controlEnabled"],
        true
    );
    assert_eq!(
        detail(app_without_control(), "dns-node-1").await["controlEnabled"],
        false
    );
}

#[tokio::test]
async fn log_level_sets_directives_and_the_detail_shows_them() {
    let app = app_with_control();
    let (status, body) = post_log_level(
        app.clone(),
        "dns-node-1",
        json!({ "directives": "doggy_dns_nacos=debug" }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "stdout": "doggy_dns_nacos=debug", "otlp": "doggy_dns_nacos=debug" })
    );
    assert_eq!(
        detail(app, "dns-node-1").await["runtime"]["logs"]["stdout"],
        "doggy_dns_nacos=debug"
    );
}

#[tokio::test]
async fn log_level_resets_to_the_startup_filters() {
    let app = app_with_control();
    let (status, first) = post_log_level(
        app.clone(),
        "dns-node-1",
        json!({ "directives": "doggy_dns_nacos=debug" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let (status, body) = post_log_level(app, "dns-node-1", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "stdout": "info", "otlp": "info" }));
}

#[tokio::test]
async fn log_level_rejects_both_and_neither() {
    for body in [json!({ "directives": "debug", "reset": true }), json!({})] {
        let (status, answer) = post_log_level(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["code"], "invalid_request");
    }
}

#[tokio::test]
async fn log_level_rejects_empty_directives() {
    let (status, answer) = post_log_level(
        app_with_control(),
        "dns-node-1",
        json!({ "directives": "   " }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn log_level_is_not_configured_without_a_control_handle() {
    let (status, body) = post_log_level(
        app_without_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");
}

#[tokio::test]
async fn log_level_returns_not_found_for_an_unknown_instance() {
    let (status, body) =
        post_log_level(app_with_control(), "missing", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn log_level_maps_a_control_failure_to_bad_gateway() {
    let (status, body) = post_log_level(
        app_with_failing_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");
}

async fn post_raw(app: axum::Router, id: &str, body: &str) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/log-level"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn log_level_rejects_a_malformed_body_as_invalid_request() {
    for body in ["{\"directives\": 5}", "{\"reset\": \"yes\"}", "not json"] {
        let (status, answer) = post_raw(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{body}: {answer}"
        );
    }
}

async fn post_flush(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/flush-cache"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

#[tokio::test]
async fn flush_names_returns_the_camel_case_outcome() {
    let (status, body) = post_flush(
        app_with_control(),
        "dns-node-1",
        json!({ "names": ["a.example.com"], "recordTypes": ["A"] }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["strategy"], "clear");
    assert_eq!(body["recordTypes"], json!(["A"]));
    assert!(
        body["xdp"]["entriesRemoved"].as_u64().unwrap_or(0) >= 1,
        "{body}"
    );
    assert_eq!(body["resolvers"], json!(["native"]));
    assert_eq!(body["refreshed"], json!([]));
}

#[tokio::test]
async fn flush_all_drains_the_fixture_cache_once() {
    let app = app_with_control();
    let (status, first) = post_flush(app.clone(), "dns-node-1", json!({ "all": true })).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert!(first["recordTypes"].as_array().unwrap().is_empty());
    assert!(first["xdp"]["entriesRemoved"].as_u64().unwrap() >= 1);

    let (status, second) = post_flush(app, "dns-node-1", json!({ "all": true })).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["xdp"]["entriesRemoved"], 0);
}

#[tokio::test]
async fn flush_rejects_the_unsupported_shapes() {
    for body in [
        json!({ "names": ["a.example.com"], "all": true }),
        json!({}),
        json!({ "all": true, "strategy": "refresh" }),
        json!({ "all": true, "recordTypes": ["A"] }),
        json!({ "names": [] }),
        json!({ "names": ["a.example.com"], "recordTypes": [] }),
        json!({ "names": ["a.example.com"], "view": "internal" }),
        json!({ "names": ["a.example.com"], "strategy": "refresh", "view": "  " }),
        json!({ "all": true, "view": "internal" }),
    ] {
        let (status, answer) = post_flush(app_with_control(), "dns-node-1", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{body}: {answer}"
        );
    }
}

#[tokio::test]
async fn flush_refresh_reports_resolved_answers() {
    let (status, body) = post_flush(
        app_with_control(),
        "dns-node-1",
        json!({ "names": ["a.example.com"], "strategy": "refresh" }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["xdp"].is_null(), "refresh does not delete: {body}");
    assert_eq!(body["refreshed"].as_array().unwrap().len(), 2);
    assert_eq!(body["refreshed"][0]["recordType"], "A");
    assert_eq!(body["refreshed"][0]["status"], "NOERROR");
    assert_eq!(body["refreshed"][0]["records"][0]["data"], "192.0.2.10");
    assert_eq!(body["refreshed"][0]["records"][0]["ttl"], 60);
}

#[tokio::test]
async fn flush_without_a_control_handle_is_not_configured() {
    let (status, body) =
        post_flush(app_without_control(), "dns-node-1", json!({ "all": true })).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");
}

#[tokio::test]
async fn flush_of_a_failing_control_is_bad_gateway() {
    let (status, body) = post_flush(
        app_with_failing_control(),
        "dns-node-1",
        json!({ "all": true }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");
}

#[tokio::test]
async fn flush_of_an_unknown_instance_is_not_found() {
    let (status, body) = post_flush(app_with_control(), "missing", json!({ "all": true })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

async fn post_acl(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/acl"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

async fn post_raw_acl(app: axum::Router, id: &str, body: &str) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/acl"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn acl_set_replaces_the_policy_and_the_detail_shows_it() {
    let app = app_with_control();
    let policy = json!({
        "enabled": true,
        "default": "allow",
        "allow": ["10.0.0.0/8"],
        "deny": ["203.0.113.0/24"],
        "action": "drop"
    });
    let (status, body) = post_acl(app.clone(), "dns-node-1", json!({ "policy": policy })).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"], policy);
    assert_eq!(body["denied"], 12);
    assert_eq!(body["dropped"], 0);

    let detail = detail(app, "dns-node-1").await;
    assert_eq!(detail["runtime"]["acl"]["policy"]["default"], "allow");
    assert_eq!(detail["runtime"]["acl"]["policy"]["action"], "drop");
    assert_eq!(
        detail["runtime"]["acl"]["policy"]["deny"],
        json!(["203.0.113.0/24"])
    );
}

#[tokio::test]
async fn acl_reset_restores_the_startup_policy() {
    let app = app_with_control();
    let (status, _) = post_acl(
        app.clone(),
        "dns-node-1",
        json!({
            "policy": {
                "enabled": false,
                "default": "allow",
                "allow": [],
                "deny": [],
                "action": "drop"
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = post_acl(app, "dns-node-1", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["enabled"], true);
    assert_eq!(body["policy"]["default"], "deny");
    assert_eq!(body["policy"]["action"], "refuse");
    assert_eq!(
        body["policy"]["allow"],
        json!(["10.0.0.0/8", "192.168.0.0/16"])
    );
}

#[tokio::test]
async fn acl_rejects_both_and_neither() {
    for body in [
        json!({ "policy": { "enabled": true }, "reset": true }),
        json!({}),
    ] {
        let (status, answer) = post_acl(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["code"], "invalid_request");
    }
}

#[tokio::test]
async fn acl_rejects_a_misspelled_policy_key() {
    let (status, answer) = post_acl(
        app_with_control(),
        "dns-node-1",
        json!({ "policy": { "alow": ["10.0.0.0/8"] } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn acl_rejects_a_malformed_body_as_invalid_request() {
    for body in ["{\"policy\": 5}", "{\"reset\": \"yes\"}", "not json"] {
        let (status, answer) = post_raw_acl(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{body}: {answer}"
        );
    }
}

#[tokio::test]
async fn acl_without_a_control_handle_is_not_configured() {
    let (status, body) = post_acl(
        app_without_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");
}

#[tokio::test]
async fn acl_of_an_unknown_instance_is_not_found() {
    let (status, body) = post_acl(app_with_control(), "missing", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn acl_of_a_failing_control_is_bad_gateway() {
    let (status, body) = post_acl(
        app_with_failing_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");
}

#[tokio::test]
async fn acl_rejected_by_the_node_is_bad_request() {
    let (status, body) = post_acl(
        app_with_rejecting_control(),
        "dns-node-1",
        json!({ "policy": { "allow": ["bad-cidr"] } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("invalid CIDR: bad-cidr")),
        "the node's rejection must reach the caller: {body}"
    );
}

#[tokio::test]
async fn flush_refresh_carries_the_view_and_reports_it() {
    let (status, body) = post_flush(
        app_with_control(),
        "dns-node-1",
        json!({
            "names": ["a.example.com"],
            "strategy": "refresh",
            "view": "internal"
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["strategy"], "refresh");
    assert_eq!(body["view"], "internal");
    assert!(body["xdp"].is_null());

    let (status, cleared) = post_flush(
        app_with_control(),
        "dns-node-1",
        json!({ "names": ["a.example.com"] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["view"].is_null());
}

async fn post_rrl(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/rrl"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

async fn post_raw_rrl(app: axum::Router, id: &str, body: &str) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/rrl"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

#[tokio::test]
async fn rrl_set_replaces_the_policy_and_the_detail_shows_it() {
    let app = app_with_control();
    let (status, body) = post_rrl(
        app.clone(),
        "dns-node-1",
        json!({
            "policy": {
                "enabled": true,
                "positive_per_second": 9,
                "window_secs": 30,
                "slip": 3,
                "log_only": true,
                "exempt_clients": ["10.0.0.0/8"]
            }
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["enabled"], true);
    assert_eq!(body["policy"]["positive_per_second"], 9);
    assert_eq!(body["policy"]["window_secs"], 30);
    assert_eq!(
        body["policy"]["nodata_per_second"], 5,
        "missing fields fall back to the instance defaults"
    );
    assert_eq!(body["policy"]["exempt_clients"], json!(["10.0.0.0/8"]));
    assert_eq!(body["overLimit"], 5);
    assert_eq!(body["candidates"], 1200);

    let detail = detail(app, "dns-node-1").await;
    assert_eq!(detail["runtime"]["rrl"]["policy"]["positive_per_second"], 9);
    assert_eq!(detail["configOverrides"], json!(["rrl"]));
    assert_eq!(detail["reload"]["overrides"], json!(["rrl"]));
}

#[tokio::test]
async fn rrl_reset_restores_the_startup_policy() {
    let app = app_with_control();
    let (status, _) = post_rrl(
        app.clone(),
        "dns-node-1",
        json!({ "policy": { "enabled": false, "positive_per_second": 99 } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = post_rrl(app.clone(), "dns-node-1", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["enabled"], true);
    assert_eq!(body["policy"]["positive_per_second"], 5);
    assert_eq!(body["policy"]["exempt_clients"], json!(["10.0.0.0/8"]));

    let detail = detail(app, "dns-node-1").await;
    assert_eq!(detail["configOverrides"], json!([]));
}

#[tokio::test]
async fn rrl_rejects_both_and_neither_and_bad_shapes() {
    for body in [
        json!({ "policy": { "enabled": true }, "reset": true }),
        json!({}),
        json!({ "policy": { "positive_per_second": 9, "reset": true } }),
    ] {
        let (status, answer) = post_rrl(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["error"]["code"], "invalid_request");
    }

    let (status, answer) = post_rrl(
        app_with_control(),
        "dns-node-1",
        json!({ "policy": { "positive_per_second": 9, "nxdomian_per_second": 3 } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"]["code"], "invalid_request");

    for body in ["{\"policy\": 5}", "{\"reset\": \"yes\"}", "not json"] {
        let (status, answer) = post_raw_rrl(app_with_control(), "dns-node-1", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{body}: {answer}"
        );
    }
}

#[tokio::test]
async fn rrl_error_mapping_covers_gate_unknown_failure_and_rejection() {
    let (status, body) = post_rrl(
        app_without_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");

    let (status, body) = post_rrl(app_with_control(), "missing", json!({ "reset": true })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = post_rrl(
        app_with_failing_control(),
        "dns-node-1",
        json!({ "reset": true }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");

    let (status, body) = post_rrl(
        app_with_rejecting_control(),
        "dns-node-1",
        json!({ "policy": { "ipv4_prefix_len": 33 } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("ipv4_prefix_len")),
        "{body}"
    );
}

async fn post_reload(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/reload-config"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

#[tokio::test]
async fn reload_config_dry_runs_and_checks_the_expected_generation() {
    let app = app_with_control();
    let (status, body) = post_reload(
        app.clone(),
        "dns-node-1",
        json!({ "dryRun": true, "expectedGeneration": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"], "unchanged");
    assert_eq!(body["dryRun"], true);
    assert_eq!(body["generation"], 1);
    assert_eq!(body["changes"], json!([]));
    assert_eq!(body["restartRequired"], json!([]));
    assert!(body["message"].is_null());

    let (status, body) = post_reload(
        app.clone(),
        "dns-node-1",
        json!({ "dryRun": false, "expectedGeneration": 99 }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");

    let (status, body) = post_reload(app.clone(), "dns-node-1", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["dryRun"], false);
    assert_eq!(body["result"], "unchanged");

    let detail = detail(app, "dns-node-1").await;
    assert_eq!(detail["reload"]["lastResult"], "unchanged");
    assert_eq!(detail["reload"]["generation"], 1);
}

#[tokio::test]
async fn reload_config_rejects_malformed_bodies_and_maps_errors() {
    let response = app_with_control()
        .oneshot(
            Request::post("/api/instances/dns-node-1/reload-config")
                .header("content-type", "application/json")
                .body(Body::from("{\"dryRun\": \"yes\"}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = status_body(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");

    let (status, body) = post_reload(app_without_control(), "dns-node-1", json!({})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");

    let (status, body) = post_reload(app_with_control(), "missing", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) = post_reload(app_with_failing_control(), "dns-node-1", json!({})).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");

    let (status, body) = post_reload(
        app_with_rejecting_control(),
        "dns-node-1",
        json!({ "expectedGeneration": 1 }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
}

async fn post_explain(app: axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post(format!("/api/instances/{id}/explain-query"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    status_body(response).await
}

#[tokio::test]
async fn explain_query_returns_the_nested_camel_case_result() {
    let (status, body) = post_explain(
        app_with_control(),
        "dns-node-1",
        json!({
            "name": "api.example.com.",
            "recordType": "A",
            "clientIp": "10.0.1.20"
        }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["query"]["name"], "api.example.com.");
    assert_eq!(body["query"]["recordType"], "A");
    assert_eq!(body["query"]["clientIp"], "10.0.1.20");
    assert_eq!(body["view"], "default");
    assert_eq!(body["acl"]["decision"], "allow");
    assert!(body["acl"]["action"].is_null());
    assert_eq!(body["xdp"]["enabled"], true);
    assert_eq!(body["route"]["kind"], "native");
    assert_eq!(body["route"]["cacheInspectable"], false);
    assert_eq!(body["route"]["reason"], "plugin_not_inspectable");
    assert!(body["resolution"].is_null());
    assert!(body["reason"].is_null());

    let (status, resolved) = post_explain(
        app_with_control(),
        "dns-node-1",
        json!({
            "name": "api.example.com.",
            "recordType": "a",
            "clientIp": "10.0.1.20",
            "resolve": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resolved}");
    assert_eq!(resolved["query"]["recordType"], "A");
    assert_eq!(resolved["resolution"]["status"], "NOERROR");
    assert_eq!(resolved["resolution"]["answeredBy"], "native[0]");
    assert_eq!(resolved["resolution"]["answers"], 1);

    let (status, denied) = post_explain(
        app_with_control(),
        "dns-node-1",
        json!({
            "name": "api.example.com.",
            "recordType": "A",
            "clientIp": "203.0.113.5"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert_eq!(denied["acl"]["decision"], "deny");
    assert_eq!(denied["acl"]["action"], "refuse");
    assert!(denied["route"].is_null());
    assert!(denied["reason"].is_null());
}

#[tokio::test]
async fn explain_query_rejects_bad_requests_and_maps_errors() {
    for body in [
        json!({ "name": "", "recordType": "A", "clientIp": "10.0.1.20" }),
        json!({ "name": "a.example.", "recordType": "", "clientIp": "10.0.1.20" }),
        json!({ "name": "a.example.", "recordType": "A", "clientIp": "" }),
        json!({ "name": "a.example.", "recordType": "A", "clientIp": "not-an-ip" }),
        json!({ "name": "a.example.", "recordType": "AXFR", "clientIp": "10.0.1.20" }),
        json!({ "name": "a.example.", "recordType": "A" }),
    ] {
        let (status, answer) = post_explain(app_with_control(), "dns-node-1", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(
            answer["error"]["code"], "invalid_request",
            "{body}: {answer}"
        );
    }

    let response = app_with_control()
        .oneshot(
            Request::post("/api/instances/dns-node-1/explain-query")
                .header("content-type", "application/json")
                .body(Body::from("not json"))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = status_body(response).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");

    let valid = json!({ "name": "a.example.", "recordType": "A", "clientIp": "10.0.1.20" });
    let (status, body) = post_explain(app_without_control(), "dns-node-1", valid.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], "not_configured");

    let (status, body) = post_explain(app_with_control(), "missing", valid.clone()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, body) =
        post_explain(app_with_failing_control(), "dns-node-1", valid.clone()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"]["code"], "mcp_control_failed");

    let (status, body) = post_explain(app_with_rejecting_control(), "dns-node-1", valid).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"]["code"], "invalid_request");
}
