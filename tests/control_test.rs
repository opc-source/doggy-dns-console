use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use doggy_dns_console::datasource::fixture::FixtureSource;
use doggy_dns_console::datasource::instances::MergedInstanceSource;
use doggy_dns_console::datasource::mcp::{InstanceTransport, McpInstanceSource, Probe};
use doggy_dns_console::datasource::{
    Clock, FixedClock, InstanceControl, InstanceSource, TelemetrySource,
};
use doggy_dns_console::domain::{
    AclAction, AclChange, AclDefault, AclPolicy, CacheFlush, ExplainAclAction, ExplainCacheState,
    ExplainDecision, ExplainQuery, FailureDetail, FailureFilter, FailureGroup, FlushStrategy,
    LogLevelChange, LogLevelState, Overview, Range, ReloadRequest, RrlChange, RrlPolicy,
    SeenInstance, Window,
};
use doggy_dns_console::error::DataError;
use doggy_dns_console::service::ConsoleService;
use serde_json::{Value, json};

struct SeenOnly(Vec<SeenInstance>);

#[async_trait]
impl TelemetrySource for SeenOnly {
    async fn overview(&self, _range: Range) -> Result<Overview, DataError> {
        Err(DataError::NotConfigured("unused".into()))
    }
    async fn failures(&self, _filter: FailureFilter) -> Result<Vec<FailureGroup>, DataError> {
        Err(DataError::NotConfigured("unused".into()))
    }
    async fn failure_detail(
        &self,
        _trace_id: &str,
        _filter: FailureFilter,
    ) -> Result<FailureDetail, DataError> {
        Err(DataError::NotConfigured("unused".into()))
    }
    async fn seen_instances(&self, _window: Window) -> Result<Vec<SeenInstance>, DataError> {
        Ok(self.0.clone())
    }
}

#[derive(Default)]
struct ControlTransport {
    calls: Mutex<Vec<(String, String, Value)>>,
}

impl ControlTransport {
    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl InstanceTransport for ControlTransport {
    async fn call(&self, endpoint: &str, tool: &str, args: Value) -> Result<Value, DataError> {
        self.calls
            .lock()
            .unwrap()
            .push((endpoint.to_string(), tool.to_string(), args.clone()));
        match tool {
            "get_status" => Ok(json!({
                "instanceId": "node-a",
                "host": "node-a",
                "version": "0.2.0"
            })),
            "set_log_level" => {
                let filters = args
                    .get("directives")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        args.get("reset")
                            .and_then(Value::as_bool)
                            .filter(|reset| *reset)
                            .map(|_| "info".to_string())
                    })
                    .ok_or_else(|| DataError::Invalid("bad args".to_string()))?;
                Ok(json!({ "stdout": filters, "otlp": filters }))
            }
            "flush_cache" => flush_answer(&args),
            "set_acl" => acl_answer(&args),
            "set_rrl" => rrl_answer(&args),
            "reload_config" => reload_answer(&args),
            "explain_query" => explain_answer(&args),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

/// Answers `flush_cache` the way the control plane does: outcome fields in
/// snake_case, `xdp` only when the clear actually ran the XDP layer.
fn flush_answer(args: &Value) -> Result<Value, DataError> {
    let strategy = args
        .get("strategy")
        .and_then(Value::as_str)
        .unwrap_or("clear");
    if args.get("all").and_then(Value::as_bool) == Some(true) {
        return Ok(json!({
            "strategy": "clear",
            "record_types": [],
            "xdp": {"entries_removed": 7},
            "resolvers": ["native", "forward[8.8.8.8:53]"],
            "refreshed": []
        }));
    }
    let names = args
        .get("names")
        .and_then(Value::as_array)
        .filter(|names| !names.is_empty())
        .ok_or_else(|| DataError::Invalid("pass `names` or `all`".to_string()))?;
    let record_types = args
        .get("record_types")
        .cloned()
        .unwrap_or_else(|| json!(["A", "AAAA"]));
    let refreshed = match strategy {
        "refresh" => Value::Array(vec![json!({
            "name": names[0],
            "record_type": "A",
            "status": "NOERROR",
            "answers": 1,
            "records": [{
                "name": names[0],
                "record_type": "A",
                "ttl": 60,
                "data": "192.0.2.10"
            }]
        })]),
        _ => json!([]),
    };
    let mut answer = json!({
        "strategy": strategy,
        "record_types": record_types,
        "xdp": if strategy == "refresh" { Value::Null } else { json!({"entries_removed": 2}) },
        "resolvers": ["native"],
        "refreshed": refreshed
    });
    if strategy == "refresh" {
        answer["view"] = json!(
            args.get("view")
                .and_then(Value::as_str)
                .unwrap_or("default")
        );
    }
    Ok(answer)
}

/// Answers `set_acl` the way the control plane does: the replacement policy
/// echoed back under `policy`, counters in snake_case.
fn acl_answer(args: &Value) -> Result<Value, DataError> {
    if args.get("reset").and_then(Value::as_bool) == Some(true) {
        return Ok(json!({
            "policy": {
                "enabled": true,
                "default": "deny",
                "allow": ["10.0.0.0/8"],
                "deny": [],
                "action": "refuse"
            },
            "denied": 5,
            "dropped": 1
        }));
    }
    let policy = args
        .get("policy")
        .ok_or_else(|| DataError::Invalid("pass `policy` or `reset`".to_string()))?;
    Ok(json!({ "policy": policy, "denied": 5, "dropped": 1 }))
}

/// Answers `set_rrl` the way the control plane does: the replacement policy
/// echoed back under `policy` with snake_case fields, counters in camelCase.
fn rrl_answer(args: &Value) -> Result<Value, DataError> {
    let policy = if args.get("reset").and_then(Value::as_bool) == Some(true) {
        serde_json::to_value(RrlPolicy::default()).unwrap()
    } else {
        args.get("policy")
            .cloned()
            .filter(|policy| policy.is_object())
            .ok_or_else(|| DataError::Invalid("pass `policy` or `reset`".to_string()))?
    };
    Ok(json!({
        "policy": policy,
        "candidates": 10,
        "exempt": 2,
        "overLimit": 3,
        "dropped": 2,
        "truncated": 1,
        "logged": 0
    }))
}

fn reload_answer(args: &Value) -> Result<Value, DataError> {
    let dry_run = args
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(expected) = args.get("expected_generation").and_then(Value::as_u64)
        && expected != 1
    {
        return Err(DataError::Invalid(format!(
            "generation changed: expected {expected}, current 1"
        )));
    }
    Ok(json!({
        "result": if dry_run { "planned" } else { "applied" },
        "dryRun": dry_run,
        "generation": 1 + u64::from(!dry_run),
        "changes": [{
            "plugin": "fallback",
            "kind": "forward",
            "action": "modify",
            "fields": ["upstream"],
            "cache": "preserved"
        }],
        "restartRequired": [],
        "message": null
    }))
}

fn explain_answer(args: &Value) -> Result<Value, DataError> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| DataError::Invalid("name".to_string()))?;
    let record_type = args
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| DataError::Invalid("type".to_string()))?;
    let client_ip = args
        .get("client_ip")
        .and_then(Value::as_str)
        .ok_or_else(|| DataError::Invalid("client_ip".to_string()))?;
    let resolve = args
        .get("resolve")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(json!({
        "query": { "name": name, "type": record_type, "client_ip": client_ip },
        "view": "internal",
        "acl": { "decision": "allow", "action": null },
        "xdp": { "enabled": true },
        "route": {
            "plugin": "sql[catalog]",
            "kind": "sql",
            "matched_zone": "example.com.",
            "authoritative": true,
            "sql": {
                "mode": "lazy",
                "cache": { "state": "hit", "remaining_ttl_secs": 25 },
                "soa_serial": 2026121801,
                "result": { "status": "NOERROR", "aa": 1, "ra": 0 }
            }
        },
        "resolution": if resolve {
            json!({
                "status": "NOERROR",
                "aa": 1,
                "ra": 0,
                "answered_by": "sql[catalog]",
                "answers": 1
            })
        } else {
            Value::Null
        },
        "reason": null
    }))
}

fn merged_with(
    transport: Arc<dyn InstanceTransport>,
) -> (MergedInstanceSource, Arc<dyn TelemetrySource>) {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport));
    (
        MergedInstanceSource::new(mcp, telemetry.clone(), 19090, Arc::new(FixedClock(now))),
        telemetry,
    )
}

#[tokio::test]
async fn control_targets_the_discovered_endpoint_and_sends_directives() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let state = InstanceControl::set_log_level(
        &merged,
        "node-a",
        LogLevelChange::Set("doggy_dns=debug".to_string()),
    )
    .await
    .unwrap();

    assert_eq!(
        state,
        LogLevelState {
            stdout: Some("doggy_dns=debug".to_string()),
            otlp: Some("doggy_dns=debug".to_string()),
        }
    );
    let calls = transport.calls();
    assert_eq!(calls[0].0, "http://node-a.internal:19999/mcp");
    assert_eq!(calls[0].1, "get_status");
    assert_eq!(calls[1].1, "set_log_level");
    assert_eq!(calls[1].2, json!({ "directives": "doggy_dns=debug" }));
}

#[tokio::test]
async fn control_sends_the_reset_flag() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let state = InstanceControl::set_log_level(&merged, "node-a", LogLevelChange::Reset)
        .await
        .unwrap();

    assert_eq!(state.stdout.as_deref(), Some("info"));
    assert_eq!(transport.calls()[1].2, json!({ "reset": true }));
}

#[tokio::test]
async fn control_without_a_handle_is_not_configured() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock.clone()));
    let service = ConsoleService::new(
        fixture.clone() as Arc<dyn TelemetrySource>,
        fixture as Arc<dyn InstanceSource>,
        clock,
    );

    assert!(!service.control_enabled());
    let error = service
        .set_log_level("dns-node-1", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotConfigured(_)),
        "expected not configured, got {error:?}"
    );
}

#[tokio::test]
async fn fixture_control_is_visible_in_the_detail_and_reset_restores_it() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock.clone()));

    let before = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime");
    assert_eq!(before["logs"]["stdout"], "info");

    InstanceControl::set_log_level(
        &*fixture,
        "dns-node-1",
        LogLevelChange::Set("doggy_dns=debug".to_string()),
    )
    .await
    .unwrap();
    let after = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime");
    assert_eq!(after["logs"]["stdout"], "doggy_dns=debug");
    assert_eq!(after["logs"]["otlp"], "doggy_dns=debug");

    InstanceControl::set_log_level(&*fixture, "dns-node-1", LogLevelChange::Reset)
        .await
        .unwrap();
    let reset = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime");
    assert_eq!(reset["logs"]["stdout"], "info");
}

#[tokio::test]
async fn fixture_control_rejects_an_unknown_instance() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let error = InstanceControl::set_log_level(&fixture, "missing", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

struct EmptyStateTransport;

#[async_trait]
impl InstanceTransport for EmptyStateTransport {
    async fn call(&self, _endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        match tool {
            "get_status" => Ok(json!({ "instanceId": "node-a", "host": "node-a" })),
            "set_log_level" => Ok(json!({})),
            "set_acl" => Ok(json!({})),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

#[tokio::test]
async fn control_rejects_a_body_without_the_state_fields() {
    let (merged, _) = merged_with(Arc::new(EmptyStateTransport));

    let error = InstanceControl::set_log_level(&merged, "node-a", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "an empty state body must not read as two disabled outputs, got {error:?}"
    );
}

struct SiblingTransport {
    calls: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl InstanceTransport for SiblingTransport {
    async fn call(&self, endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        self.calls
            .lock()
            .unwrap()
            .push((endpoint.to_string(), tool.to_string()));
        match tool {
            "get_status" if endpoint.contains("sibling") => Ok(json!({
                "instanceId": "node-a-999",
                "host": "node-a"
            })),
            "get_status" => Ok(json!({
                "instanceId": "node-a-123",
                "host": "node-a"
            })),
            "set_log_level" => Ok(json!({ "stdout": "debug", "otlp": "debug" })),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

#[tokio::test]
async fn control_targets_the_exact_process_and_never_a_host_alias() {
    let transport = Arc::new(SiblingTransport {
        calls: Mutex::new(Vec::new()),
    });
    let source = McpInstanceSource::new(Vec::new(), transport.clone());
    let probes = [
        Probe::new("http://sibling/mcp"),
        Probe::new("http://target/mcp"),
    ];

    let state = source
        .set_log_level_at(
            &probes,
            "node-a-123",
            LogLevelChange::Set("debug".to_string()),
        )
        .await
        .unwrap();
    assert_eq!(state.stdout.as_deref(), Some("debug"));
    let writes: Vec<_> = transport
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, tool)| tool == "set_log_level")
        .cloned()
        .collect();
    assert_eq!(
        writes,
        vec![("http://target/mcp".to_string(), "set_log_level".to_string())],
        "the write must land on the exact process, not a sibling on the same host"
    );

    let error = source
        .set_log_level_at(&probes, "node-a", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Invalid(_)),
        "a host-only id must be an invalid request, got {error:?}"
    );
    assert_eq!(
        transport
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, tool)| tool == "set_log_level")
            .count(),
        1,
        "the host-only request must not issue a write"
    );
}

struct UnreachableTransport;

#[async_trait]
impl InstanceTransport for UnreachableTransport {
    async fn call(&self, _endpoint: &str, _tool: &str, _args: Value) -> Result<Value, DataError> {
        Err(DataError::Upstream("connection refused".to_string()))
    }
}

#[tokio::test]
async fn control_of_a_known_but_unreachable_instance_is_a_control_failure() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(UnreachableTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let error = InstanceControl::set_log_level(&merged, "node-a-123", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "a known instance with a dead control port is a 502, not a 404: {error:?}"
    );
}

#[tokio::test]
async fn fixture_control_is_scoped_to_one_instance() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock));

    InstanceControl::set_log_level(
        &*fixture,
        "dns-node-1",
        LogLevelChange::Set("doggy_dns=debug".to_string()),
    )
    .await
    .unwrap();

    let node1 = fixture.detail("dns-node-1").await.unwrap().runtime.unwrap();
    let node2 = fixture.detail("dns-node-2").await.unwrap().runtime.unwrap();
    assert_eq!(node1["logs"]["stdout"], "doggy_dns=debug");
    assert_eq!(
        node2["logs"]["stdout"], "info",
        "a demo change on one node must not leak to another"
    );
}

struct ProducerTransport;

#[async_trait]
impl InstanceTransport for ProducerTransport {
    async fn call(&self, _endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        match tool {
            "get_status" => Ok(json!({ "instanceId": "node-a-123", "host": "node-a" })),
            "set_log_level" => Ok(json!({ "stdout": "debug", "otlp": "debug" })),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

#[tokio::test]
async fn control_resolves_a_producer_instance_id_through_host_telemetry() {
    // Production telemetry identifies a node by host, while its control plane
    // reports `host-pid`; the write must follow the exact producer id.
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(ProducerTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let state = InstanceControl::set_log_level(
        &merged,
        "node-a-123",
        LogLevelChange::Set("debug".to_string()),
    )
    .await
    .unwrap();
    assert_eq!(state.stdout.as_deref(), Some("debug"));

    let error = InstanceControl::set_log_level(&merged, "node-a", LogLevelChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Invalid(_)),
        "a host alias must be a 400, got {error:?}"
    );
}

#[tokio::test]
async fn flush_names_targets_the_exact_process_and_maps_the_args() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let result = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: Some(vec!["A".to_string()]),
            strategy: FlushStrategy::Refresh,
            view: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(result.strategy, FlushStrategy::Refresh);
    assert_eq!(result.record_types, vec!["A".to_string()]);
    assert_eq!(result.xdp, None);
    assert_eq!(result.resolvers, vec!["native".to_string()]);
    assert_eq!(result.refreshed[0].status, "NOERROR");
    assert_eq!(result.refreshed[0].answers, 1);
    assert_eq!(result.refreshed[0].records[0].data, "192.0.2.10");

    let calls = transport.calls();
    let flush = calls
        .iter()
        .find(|(_, tool, _)| tool == "flush_cache")
        .expect("the flush must reach the mcp tool");
    assert_eq!(flush.0, "http://node-a.internal:19999/mcp");
    assert_eq!(
        flush.2,
        json!({"names": ["a.example.com"], "record_types": ["A"], "strategy": "refresh"})
    );
}

#[tokio::test]
async fn flush_all_sends_only_the_all_flag() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    InstanceControl::flush_cache(&merged, "node-a", CacheFlush::All)
        .await
        .unwrap();

    let flush = transport
        .calls()
        .into_iter()
        .find(|(_, tool, _)| tool == "flush_cache")
        .expect("flush_cache must be called");
    assert_eq!(flush.2, json!({"all": true}));
}

#[tokio::test]
async fn flush_rejects_a_body_without_the_outcome_fields() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    #[derive(Default)]
    struct Malformed;
    #[async_trait]
    impl InstanceTransport for Malformed {
        async fn call(
            &self,
            _endpoint: &str,
            tool: &str,
            _args: Value,
        ) -> Result<Value, DataError> {
            match tool {
                "get_status" => Ok(json!({"instanceId": "node-a", "host": "node-a"})),
                "flush_cache" => Ok(json!({"unexpected": true})),
                other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
            }
        }
    }
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), Arc::new(Malformed)));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let error = InstanceControl::flush_cache(&merged, "node-a", CacheFlush::All)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "a body without the outcome fields must not read as an empty flush, got {error:?}"
    );
}

#[tokio::test]
async fn flush_rejects_a_refreshed_row_missing_the_outcome_fields() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    #[derive(Default)]
    struct PartialRow;
    #[async_trait]
    impl InstanceTransport for PartialRow {
        async fn call(
            &self,
            _endpoint: &str,
            tool: &str,
            _args: Value,
        ) -> Result<Value, DataError> {
            match tool {
                "get_status" => Ok(json!({"instanceId": "node-a", "host": "node-a"})),
                "flush_cache" => Ok(json!({
                    "strategy": "refresh",
                    "record_types": ["A"],
                    "xdp": null,
                    "resolvers": ["native"],
                    "refreshed": [{"name": "a.example.com", "record_type": "A"}]
                })),
                other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
            }
        }
    }
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), Arc::new(PartialRow)));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let error = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Refresh,
            view: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "a row without status/answers/records is not the current contract, got {error:?}"
    );
}

#[tokio::test]
async fn fixture_flush_clear_removes_seeded_entries_once() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let one = InstanceControl::flush_cache(
        &fixture,
        "dns-node-1",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: Some(vec!["A".to_string()]),
            strategy: FlushStrategy::Clear,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(one.record_types, vec!["A".to_string()]);
    assert!(one.refreshed.is_empty());
    let first = one.xdp.expect("a clear runs the xdp layer").entries_removed;
    assert!(first >= 1, "the demo cache starts non-empty, got {first}");

    let rest = InstanceControl::flush_cache(&fixture, "dns-node-1", CacheFlush::All)
        .await
        .unwrap();
    assert_eq!(rest.strategy, FlushStrategy::Clear);
    assert!(
        rest.record_types.is_empty(),
        "a full flush takes no type filter"
    );
    assert!(rest.xdp.unwrap().entries_removed >= 1);

    let empty = InstanceControl::flush_cache(&fixture, "dns-node-1", CacheFlush::All)
        .await
        .unwrap();
    assert_eq!(empty.xdp.expect("xdp ran").entries_removed, 0);
}

#[tokio::test]
async fn fixture_flush_refresh_reports_answers_without_removing() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let refreshed = InstanceControl::flush_cache(
        &fixture,
        "dns-node-1",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Refresh,
            view: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(refreshed.strategy, FlushStrategy::Refresh);
    assert_eq!(
        refreshed.record_types,
        vec!["A", "AAAA"],
        "the response names the effective type set"
    );
    assert!(
        refreshed.xdp.is_none(),
        "refresh does not delete xdp entries"
    );
    assert_eq!(refreshed.refreshed.len(), 2);
    assert!(
        refreshed
            .refreshed
            .iter()
            .all(|row| row.status == "NOERROR")
    );
    assert_eq!(refreshed.refreshed[0].records[0].record_type, "A");

    let after = InstanceControl::flush_cache(
        &fixture,
        "dns-node-1",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: Some(vec!["A".to_string()]),
            strategy: FlushStrategy::Clear,
            view: None,
        },
    )
    .await
    .unwrap();
    assert!(
        after.xdp.expect("xdp ran").entries_removed >= 1,
        "a refresh keeps entries, so the following clear still finds one"
    );
}

#[tokio::test]
async fn fixture_flush_rejects_an_unknown_instance() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let error = InstanceControl::flush_cache(&fixture, "missing", CacheFlush::All)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

fn test_policy() -> AclPolicy {
    AclPolicy {
        enabled: true,
        default: AclDefault::Deny,
        allow: vec!["10.0.0.0/8".to_string()],
        deny: vec!["203.0.113.0/24".to_string()],
        action: AclAction::Drop,
    }
}

#[tokio::test]
async fn control_sends_the_whole_acl_policy_and_parses_the_state() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());
    let policy = test_policy();

    let state = InstanceControl::set_acl(&merged, "node-a", AclChange::Set(policy.clone()))
        .await
        .unwrap();

    assert_eq!(state.policy, policy);
    assert_eq!((state.denied, state.dropped), (5, 1));
    let calls = transport.calls();
    assert_eq!(calls[1].0, "http://node-a.internal:19999/mcp");
    assert_eq!(calls[1].1, "set_acl");
    assert_eq!(calls[1].2, json!({ "policy": policy }));
    // The console forwards the instance's own snake_case keys; the equality
    // above compares our serializer with itself and cannot catch key drift.
    let keys: Vec<&str> = calls[1].2["policy"]
        .as_object()
        .expect("policy object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["action", "allow", "default", "deny", "enabled"]);
}

#[tokio::test]
async fn acl_reset_sends_the_reset_flag() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let state = InstanceControl::set_acl(&merged, "node-a", AclChange::Reset)
        .await
        .unwrap();

    assert!(state.policy.enabled);
    assert_eq!(state.policy.allow, vec!["10.0.0.0/8".to_string()]);
    assert_eq!(transport.calls()[1].2, json!({ "reset": true }));
}

#[tokio::test]
async fn control_rejects_an_acl_body_without_the_state_fields() {
    let (merged, _) = merged_with(Arc::new(EmptyStateTransport));

    let error = InstanceControl::set_acl(&merged, "node-a", AclChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "an empty ACL body must not read as an empty policy, got {error:?}"
    );
}

#[tokio::test]
async fn fixture_acl_is_visible_in_the_detail_and_reset_restores_the_startup_policy() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock));

    let before = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime")["acl"]
        .clone();
    assert_eq!(before["policy"]["enabled"], true);
    assert_eq!(before["policy"]["default"], "deny");
    assert_eq!(before["policy"]["action"], "refuse");
    assert_eq!(before["denied"], 12);
    assert_eq!(before["dropped"], 0);

    let set = InstanceControl::set_acl(
        &*fixture,
        "dns-node-1",
        AclChange::Set(AclPolicy {
            enabled: false,
            default: AclDefault::Allow,
            allow: vec![],
            deny: vec![],
            action: AclAction::Drop,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        (set.denied, set.dropped),
        (12, 0),
        "replacing the policy keeps the process-lifetime counters"
    );
    let after = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime")["acl"]
        .clone();
    assert_eq!(after["policy"]["enabled"], false);
    assert_eq!(after["policy"]["default"], "allow");
    assert_eq!(after["policy"]["action"], "drop");

    let reset = InstanceControl::set_acl(&*fixture, "dns-node-1", AclChange::Reset)
        .await
        .unwrap();
    assert_eq!(reset.policy, test_startup_policy());
    assert_eq!((reset.denied, reset.dropped), (12, 0));
}

fn test_startup_policy() -> AclPolicy {
    AclPolicy {
        enabled: true,
        default: AclDefault::Deny,
        allow: vec!["10.0.0.0/8".to_string(), "192.168.0.0/16".to_string()],
        deny: vec!["203.0.113.0/24".to_string()],
        action: AclAction::Refuse,
    }
}

#[tokio::test]
async fn fixture_acl_rejects_an_unknown_instance() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let error = InstanceControl::set_acl(&fixture, "missing", AclChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

struct StaticControlTransport {
    body: Value,
}

#[async_trait]
impl InstanceTransport for StaticControlTransport {
    async fn call(&self, _endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        match tool {
            "get_status" => Ok(json!({ "instanceId": "node-a", "host": "node-a" })),
            _ => Ok(self.body.clone()),
        }
    }
}

fn valid_rrl_body() -> Value {
    json!({
        "policy": serde_json::to_value(RrlPolicy::default()).unwrap(),
        "candidates": 0,
        "exempt": 0,
        "overLimit": 0,
        "dropped": 0,
        "truncated": 0,
        "logged": 0
    })
}

fn valid_reload_body() -> Value {
    json!({
        "result": "unchanged",
        "dryRun": true,
        "generation": 1,
        "changes": [{
            "plugin": "fallback",
            "kind": "forward",
            "action": "modify",
            "fields": ["upstream"],
            "cache": "preserved"
        }],
        "restartRequired": [],
        "message": null
    })
}

fn valid_explain_body() -> Value {
    json!({
        "query": { "name": "api.example.com.", "type": "A", "client_ip": "10.0.1.20" },
        "view": "internal",
        "acl": { "decision": "allow", "action": null },
        "xdp": { "enabled": true },
        "route": {
            "plugin": "sql[catalog]",
            "kind": "sql",
            "matched_zone": "example.com.",
            "authoritative": true,
            "sql": {
                "mode": "lazy",
                "cache": { "state": "hit", "remaining_ttl_secs": 25 },
                "soa_serial": 2026121801,
                "result": { "status": "NOERROR", "aa": 1, "ra": 0 }
            }
        },
        "resolution": null,
        "reason": null
    })
}

#[tokio::test]
async fn flush_refresh_sends_view_and_reports_the_view_it_used() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let result = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Refresh,
            view: Some("internal".to_string()),
        },
    )
    .await
    .unwrap();

    assert_eq!(result.view.as_deref(), Some("internal"));
    let calls = transport.calls();
    assert_eq!(calls[1].1, "flush_cache");
    assert_eq!(
        calls[1].2,
        json!({ "names": ["a.example.com"], "strategy": "refresh", "view": "internal" })
    );

    let default_view = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Refresh,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(default_view.view.as_deref(), Some("default"));
    let calls = transport.calls();
    assert!(
        calls[2].2.get("view").is_none(),
        "an omitted view stays with the instance: {}",
        calls[2].2
    );

    let cleared = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Clear,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(cleared.view, None);
    let calls = transport.calls();
    assert_eq!(calls[5].1, "flush_cache");
    assert!(calls[5].2.get("view").is_none());
}

#[tokio::test]
async fn flush_rejects_a_mistyped_view_field() {
    let mut body = json!({
        "strategy": "clear",
        "record_types": [],
        "xdp": null,
        "resolvers": [],
        "refreshed": []
    });
    body["view"] = json!(7);
    let (merged, _) = merged_with(Arc::new(StaticControlTransport { body }));

    let error = InstanceControl::flush_cache(
        &merged,
        "node-a",
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Clear,
            view: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, DataError::Control(_)),
        "a non-string view must not read as absent, got {error:?}"
    );
}

#[tokio::test]
async fn set_rrl_targets_the_exact_process_and_maps_the_whole_policy() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());
    let policy = RrlPolicy {
        enabled: true,
        positive_per_second: 9,
        window_secs: 30,
        slip: 3,
        log_only: true,
        exempt_clients: vec!["10.0.0.0/8".to_string()],
        ..RrlPolicy::default()
    };

    let state = InstanceControl::set_rrl(&merged, "node-a", RrlChange::Set(policy.clone()))
        .await
        .unwrap();

    assert_eq!(state.policy, policy);
    assert_eq!((state.candidates, state.exempt), (10, 2));
    assert_eq!(
        (state.over_limit, state.dropped, state.truncated),
        (3, 2, 1)
    );
    let calls = transport.calls();
    assert_eq!(calls[1].0, "http://node-a.internal:19999/mcp");
    assert_eq!(calls[1].1, "set_rrl");
    assert_eq!(calls[1].2, json!({ "policy": policy }));
    // The policy crosses the wire in the instance's snake_case spelling even
    // though the counters come back camelCase.
    let keys: Vec<&str> = calls[1].2["policy"]
        .as_object()
        .expect("policy object")
        .keys()
        .map(String::as_str)
        .collect();
    assert!(keys.contains(&"positive_per_second"));
    assert!(keys.contains(&"exempt_clients"));
    assert!(keys.contains(&"max_table_size"));
    assert_eq!(keys.len(), 15);
}

#[tokio::test]
async fn rrl_reset_sends_the_reset_flag() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let state = InstanceControl::set_rrl(&merged, "node-a", RrlChange::Reset)
        .await
        .unwrap();

    assert_eq!(state.policy, RrlPolicy::default());
    assert_eq!(transport.calls()[1].2, json!({ "reset": true }));
}

#[tokio::test]
async fn control_rejects_an_rrl_body_missing_fields_or_mistyping_them() {
    let (merged, _) = merged_with(Arc::new(StaticControlTransport {
        body: valid_rrl_body(),
    }));
    let state = InstanceControl::set_rrl(&merged, "node-a", RrlChange::Reset)
        .await
        .unwrap();
    assert_eq!(state.policy, RrlPolicy::default());

    let mut missing_counter = valid_rrl_body();
    missing_counter.as_object_mut().unwrap().remove("overLimit");
    let mut missing_policy_field = valid_rrl_body();
    missing_policy_field["policy"]
        .as_object_mut()
        .unwrap()
        .remove("positive_per_second");
    let mut mistyped_list = valid_rrl_body();
    mistyped_list["policy"]["exempt_clients"] = json!("10.0.0.0/8");
    let mut mistyped_counter = valid_rrl_body();
    mistyped_counter["dropped"] = json!("two");

    for body in [
        missing_counter,
        missing_policy_field,
        mistyped_list,
        mistyped_counter,
        json!({}),
    ] {
        let (merged, _) = merged_with(Arc::new(StaticControlTransport { body: body.clone() }));
        let error = InstanceControl::set_rrl(&merged, "node-a", RrlChange::Reset)
            .await
            .unwrap_err();
        assert!(
            matches!(error, DataError::Control(_)),
            "malformed RRL body must be a control error, got {error:?}: {body}"
        );
    }
}

#[tokio::test]
async fn reload_config_maps_the_request_and_parses_the_outcome() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let outcome = InstanceControl::reload_config(
        &merged,
        "node-a",
        ReloadRequest {
            dry_run: true,
            expected_generation: Some(1),
        },
    )
    .await
    .unwrap();

    assert_eq!(outcome.result, "planned");
    assert!(outcome.dry_run);
    assert_eq!(outcome.generation, 1);
    assert_eq!(outcome.changes.len(), 1);
    assert_eq!(outcome.changes[0].plugin, "fallback");
    assert_eq!(outcome.changes[0].action, "modify");
    assert_eq!(outcome.changes[0].cache, "preserved");
    assert!(outcome.restart_required.is_empty());
    assert_eq!(outcome.message, None);
    let calls = transport.calls();
    assert_eq!(calls[1].1, "reload_config");
    assert_eq!(
        calls[1].2,
        json!({ "dry_run": true, "expected_generation": 1 })
    );

    let applied = InstanceControl::reload_config(
        &merged,
        "node-a",
        ReloadRequest {
            dry_run: false,
            expected_generation: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.result, "applied");
    assert_eq!(applied.generation, 2);
    let calls = transport.calls();
    assert_eq!(calls[3].1, "reload_config");
    assert_eq!(
        calls[3].2,
        json!({ "dry_run": false }),
        "an absent expected generation must not be sent as a dummy value"
    );
}

#[tokio::test]
async fn control_rejects_a_reload_body_missing_or_mistyping_outcome_fields() {
    let (merged, _) = merged_with(Arc::new(StaticControlTransport {
        body: valid_reload_body(),
    }));
    let outcome = InstanceControl::reload_config(&merged, "node-a", ReloadRequest::default())
        .await
        .unwrap();
    assert_eq!(outcome.generation, 1);

    let mut missing_dry_run = valid_reload_body();
    missing_dry_run.as_object_mut().unwrap().remove("dryRun");
    let mut missing_changes = valid_reload_body();
    missing_changes.as_object_mut().unwrap().remove("changes");
    let mut missing_restart = valid_reload_body();
    missing_restart
        .as_object_mut()
        .unwrap()
        .remove("restartRequired");
    let mut missing_message = valid_reload_body();
    missing_message.as_object_mut().unwrap().remove("message");
    let mut broken_change = valid_reload_body();
    broken_change["changes"][0]
        .as_object_mut()
        .unwrap()
        .remove("fields");
    let mut mistyped_change = valid_reload_body();
    mistyped_change["changes"][0]["cache"] = json!(false);
    let mut mistyped_message = valid_reload_body();
    mistyped_message["message"] = json!(3);

    for body in [
        missing_dry_run,
        missing_changes,
        missing_restart,
        missing_message,
        broken_change,
        mistyped_change,
        mistyped_message,
        json!({}),
    ] {
        let (merged, _) = merged_with(Arc::new(StaticControlTransport { body: body.clone() }));
        let error = InstanceControl::reload_config(&merged, "node-a", ReloadRequest::default())
            .await
            .unwrap_err();
        assert!(
            matches!(error, DataError::Control(_)),
            "malformed reload outcome must be a control error, got {error:?}: {body}"
        );
    }
}

#[tokio::test]
async fn explain_query_sends_the_instance_argument_names_and_parses_the_nested_body() {
    let transport = Arc::new(ControlTransport::default());
    let (merged, _) = merged_with(transport.clone());

    let result = InstanceControl::explain_query(
        &merged,
        "node-a",
        ExplainQuery::new(
            "api.example.com.".to_string(),
            "A".to_string(),
            "10.0.1.20".to_string(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(result.query.name, "api.example.com.");
    assert_eq!(result.query.record_type, "A");
    assert_eq!(result.query.client_ip, "10.0.1.20");
    assert_eq!(result.view, "internal");
    assert_eq!(result.acl.decision, ExplainDecision::Allow);
    assert_eq!(result.acl.action, None);
    assert!(result.xdp.enabled);
    let route = result.route.expect("sql route");
    assert_eq!(route.plugin, "sql[catalog]");
    assert_eq!(route.kind, "sql");
    assert_eq!(route.matched_zone.as_deref(), Some("example.com."));
    assert_eq!(route.authoritative, Some(true));
    let sql = route.sql.expect("sql detail");
    assert_eq!(sql.mode.as_deref(), Some("lazy"));
    let cache = sql.cache.expect("cache detail");
    assert_eq!(cache.state, ExplainCacheState::Hit);
    assert_eq!(cache.remaining_ttl_secs, Some(25));
    assert_eq!(sql.soa_serial, Some(2026121801));
    let sql_result = sql.result.expect("sql result");
    assert_eq!(sql_result.status, "NOERROR");
    assert_eq!((sql_result.aa, sql_result.ra), (1, 0));
    assert_eq!(result.resolution, None);
    assert_eq!(result.reason, None);

    let calls = transport.calls();
    assert_eq!(calls[1].1, "explain_query");
    assert_eq!(
        calls[1].2,
        json!({
            "name": "api.example.com.",
            "type": "A",
            "client_ip": "10.0.1.20",
            "resolve": false
        }),
        "the instance's argument names are `type` and `client_ip`, not `record_type`/`recordTypes`"
    );

    let resolved = InstanceControl::explain_query(
        &merged,
        "node-a",
        ExplainQuery::new(
            "api.example.com.".to_string(),
            "A".to_string(),
            "10.0.1.20".to_string(),
            true,
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let resolution = resolved.resolution.expect("resolution");
    assert_eq!(resolution.status, "NOERROR");
    assert_eq!((resolution.aa, resolution.ra), (1, 0));
    assert_eq!(resolution.answered_by.as_deref(), Some("sql[catalog]"));
    assert_eq!(resolution.answers, 1);
    let calls = transport.calls();
    assert_eq!(calls[3].1, "explain_query");
    assert_eq!(calls[3].2["resolve"], true);
}

#[tokio::test]
async fn explain_query_parses_non_sql_route_details_and_refusals() {
    let mut body = valid_explain_body();
    body["route"] = json!({
        "plugin": "forward[fallback]",
        "kind": "forward",
        "matched_zone": null,
        "authoritative": null,
        "forward": {
            "cache_inspectable": false,
            "reason": "plugin_not_inspectable"
        }
    });
    body["acl"] = json!({ "decision": "deny", "action": "drop" });
    body["reason"] = json!("no_matching_plugin");
    let (merged, _) = merged_with(Arc::new(StaticControlTransport { body }));

    let result = InstanceControl::explain_query(
        &merged,
        "node-a",
        ExplainQuery::new("a.example.".into(), "A".into(), "203.0.113.5".into(), false).unwrap(),
    )
    .await
    .unwrap();

    assert_eq!(result.acl.decision, ExplainDecision::Deny);
    assert_eq!(result.acl.action, Some(ExplainAclAction::Drop));
    let route = result.route.expect("non-sql route");
    assert_eq!(route.kind, "forward");
    assert_eq!(route.matched_zone, None);
    assert_eq!(route.authoritative, None);
    assert_eq!(route.sql, None);
    assert_eq!(route.cache_inspectable, Some(false));
    assert_eq!(route.reason.as_deref(), Some("plugin_not_inspectable"));
    assert_eq!(result.reason.as_deref(), Some("no_matching_plugin"));
}

#[tokio::test]
async fn control_rejects_an_explain_body_missing_fields_or_unknown_enums() {
    let (merged, _) = merged_with(Arc::new(StaticControlTransport {
        body: valid_explain_body(),
    }));
    let query =
        || ExplainQuery::new("a.example.".into(), "A".into(), "10.0.1.20".into(), false).unwrap();
    InstanceControl::explain_query(&merged, "node-a", query())
        .await
        .unwrap();

    let mut missing_view = valid_explain_body();
    missing_view.as_object_mut().unwrap().remove("view");
    let mut missing_resolution = valid_explain_body();
    missing_resolution
        .as_object_mut()
        .unwrap()
        .remove("resolution");
    let mut missing_reason = valid_explain_body();
    missing_reason.as_object_mut().unwrap().remove("reason");
    let mut unknown_decision = valid_explain_body();
    unknown_decision["acl"]["decision"] = json!("maybe");
    let mut unknown_action = valid_explain_body();
    unknown_action["acl"]["action"] = json!("reject");
    let mut unknown_cache_state = valid_explain_body();
    unknown_cache_state["route"]["sql"]["cache"]["state"] = json!("fresh");
    let mut bad_flag = valid_explain_body();
    bad_flag["route"]["sql"]["result"]["aa"] = json!(2);
    let mut missing_nested_reason = valid_explain_body();
    missing_nested_reason["route"] = json!({
        "plugin": "forward[fallback]",
        "kind": "forward",
        "matched_zone": null,
        "authoritative": true,
        "forward": { "cache_inspectable": false }
    });
    let mut missing_query_type = valid_explain_body();
    missing_query_type["query"]
        .as_object_mut()
        .unwrap()
        .remove("type");

    for body in [
        missing_view,
        missing_resolution,
        missing_reason,
        unknown_decision,
        unknown_action,
        unknown_cache_state,
        bad_flag,
        missing_nested_reason,
        missing_query_type,
        json!({}),
    ] {
        let (merged, _) = merged_with(Arc::new(StaticControlTransport { body: body.clone() }));
        let error = InstanceControl::explain_query(&merged, "node-a", query())
            .await
            .unwrap_err();
        assert!(
            matches!(error, DataError::Control(_)),
            "malformed explain body must be a control error, got {error:?}: {body}"
        );
    }
}

#[tokio::test]
async fn fixture_rrl_is_visible_in_the_detail_and_reset_restores_the_startup_policy() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock));

    let before = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .runtime
        .expect("fixture runtime")["rrl"]
        .clone();
    assert_eq!(before["policy"]["enabled"], true);
    assert_eq!(before["policy"]["positive_per_second"], 5);
    assert_eq!(before["overLimit"], 5);
    assert_eq!(before["dropped"], 4);
    assert_eq!(before["truncated"], 1);
    assert_eq!(before["logged"], 0);

    let set = InstanceControl::set_rrl(
        &*fixture,
        "dns-node-1",
        RrlChange::Set(RrlPolicy {
            enabled: false,
            positive_per_second: 9,
            ..RrlPolicy::default()
        }),
    )
    .await
    .unwrap();
    assert_eq!(set.candidates, 1200, "the counters survive a policy swap");
    let detail = fixture.detail("dns-node-1").await.unwrap();
    assert_eq!(
        detail.runtime.expect("runtime")["rrl"]["policy"]["enabled"],
        false
    );
    assert_eq!(detail.config_overrides, vec!["rrl".to_string()]);
    let reload = detail.reload.expect("reload status");
    assert_eq!(reload["overrides"], json!(["rrl"]));
    assert_eq!(
        reload["generation"], 2,
        "activating an override advances the generation"
    );

    let reset = InstanceControl::set_rrl(&*fixture, "dns-node-1", RrlChange::Reset)
        .await
        .unwrap();
    assert!(reset.policy.enabled);
    assert_eq!(reset.policy.exempt_clients, vec!["10.0.0.0/8".to_string()]);
    assert_eq!(reset.candidates, 1200);
    let detail = fixture.detail("dns-node-1").await.unwrap();
    assert_eq!(detail.config_overrides, Vec::<String>::new());
    assert_eq!(detail.reload.unwrap()["generation"], 3);
}

#[tokio::test]
async fn fixture_rrl_rejects_an_unknown_instance() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let error = InstanceControl::set_rrl(&fixture, "missing", RrlChange::Reset)
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

#[tokio::test]
async fn fixture_reload_config_checks_the_generation_and_reports_unchanged() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let status = fixture.detail("dns-node-1").await.unwrap().reload.unwrap();
    assert_eq!(status["source"], "local");
    assert_eq!(status["loadedFrom"], "file");
    assert_eq!(status["generation"], 1);
    assert_eq!(status["lastResult"], "applied");

    let planned = InstanceControl::reload_config(
        &fixture,
        "dns-node-1",
        ReloadRequest {
            dry_run: true,
            expected_generation: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(planned.result, "unchanged");
    assert!(planned.dry_run);
    assert_eq!(planned.generation, 1);
    assert_eq!(
        fixture.detail("dns-node-1").await.unwrap().reload.unwrap()["lastResult"],
        "applied",
        "a dry run must not overwrite lastResult"
    );

    let applied = InstanceControl::reload_config(
        &fixture,
        "dns-node-1",
        ReloadRequest {
            dry_run: false,
            expected_generation: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.result, "unchanged");
    assert!(!applied.dry_run);
    assert_eq!(
        fixture.detail("dns-node-1").await.unwrap().reload.unwrap()["lastResult"],
        "unchanged"
    );

    let error = InstanceControl::reload_config(
        &fixture,
        "dns-node-1",
        ReloadRequest {
            dry_run: true,
            expected_generation: Some(99),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, DataError::Invalid(message) if message.contains("generation")),
        "a stale generation must be rejected before acting, got {error:?}"
    );

    let error = InstanceControl::reload_config(&fixture, "missing", ReloadRequest::default())
        .await
        .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

#[tokio::test]
async fn fixture_explain_query_routes_and_respects_the_acl() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = FixtureSource::new(clock);

    let allowed = InstanceControl::explain_query(
        &fixture,
        "dns-node-1",
        ExplainQuery::new(
            "API.Example.com".into(),
            "a".into(),
            "10.0.1.20".into(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(allowed.query.name, "api.example.com.");
    assert_eq!(allowed.query.record_type, "A");
    assert_eq!(allowed.query.client_ip, "10.0.1.20");
    assert_eq!(allowed.view, "default");
    assert_eq!(allowed.acl.decision, ExplainDecision::Allow);
    assert_eq!(allowed.acl.action, None);
    assert!(allowed.xdp.enabled);
    let route = allowed.route.expect("an allowed query matches a plugin");
    assert_eq!(route.kind, "native");
    assert_eq!(route.cache_inspectable, Some(false));
    assert_eq!(route.reason.as_deref(), Some("plugin_not_inspectable"));
    assert_eq!(allowed.reason, None);
    assert_eq!(allowed.resolution, None);

    let resolved = InstanceControl::explain_query(
        &fixture,
        "dns-node-1",
        ExplainQuery::new(
            "api.example.com.".into(),
            "A".into(),
            "10.0.1.20".into(),
            true,
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let resolution = resolved.resolution.expect("resolve=true fills resolution");
    assert_eq!(resolution.status, "NOERROR");
    assert_eq!(resolution.answered_by.as_deref(), Some("native[0]"));
    assert_eq!(resolution.answers, 1);

    let denied = InstanceControl::explain_query(
        &fixture,
        "dns-node-1",
        ExplainQuery::new(
            "api.example.com.".into(),
            "A".into(),
            "203.0.113.5".into(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(denied.acl.decision, ExplainDecision::Deny);
    assert_eq!(denied.acl.action, Some(ExplainAclAction::Refuse));
    assert_eq!(denied.route, None);
    assert_eq!(
        denied.reason, None,
        "an ACL denial carries no top-level reason"
    );

    let error = InstanceControl::explain_query(
        &fixture,
        "dns-node-1",
        ExplainQuery::new(
            "api.example.com.".into(),
            "A".into(),
            "not-an-ip".into(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, DataError::Invalid(_)),
        "a malformed client IP is the caller's error, got {error:?}"
    );

    let error = InstanceControl::explain_query(
        &fixture,
        "dns-node-1",
        ExplainQuery::new(
            "api.example.com.".into(),
            "AXFR".into(),
            "10.0.1.20".into(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, DataError::Invalid(_)));

    let error = InstanceControl::explain_query(
        &fixture,
        "missing",
        ExplainQuery::new(
            "api.example.com.".into(),
            "A".into(),
            "10.0.0.1".into(),
            false,
        )
        .unwrap(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, DataError::NotFound(_)),
        "expected not found, got {error:?}"
    );
}

#[tokio::test]
async fn explain_query_accepts_a_snapshot_zone_and_an_unknown_kind() {
    let mut snapshot = valid_explain_body();
    snapshot["route"] = json!({
        "plugin": "sql[catalog]",
        "kind": "sql",
        "matched_zone": "example.com.",
        "authoritative": false,
        "sql": { "mode": "snapshot", "cache": null, "soa_serial": null, "result": null }
    });
    let (merged, _) = merged_with(Arc::new(StaticControlTransport { body: snapshot }));
    let query =
        || ExplainQuery::new("a.example.".into(), "A".into(), "10.0.1.20".into(), false).unwrap();
    let result = InstanceControl::explain_query(&merged, "node-a", query())
        .await
        .unwrap();
    let route = result.route.expect("sql route");
    assert_eq!(route.authoritative, Some(false));
    let sql = route.sql.expect("sql detail");
    assert_eq!(sql.mode.as_deref(), Some("snapshot"));
    assert_eq!(sql.cache, None);
    assert_eq!(sql.soa_serial, None);
    assert_eq!(sql.result, None);

    let mut unknown = valid_explain_body();
    unknown["route"] = json!({
        "plugin": "future[0]",
        "kind": "geo",
        "matched_zone": null,
        "authoritative": null,
        "unknown": { "cache_inspectable": false, "reason": "plugin_not_inspectable" }
    });
    let (merged, _) = merged_with(Arc::new(StaticControlTransport { body: unknown }));
    let result = InstanceControl::explain_query(&merged, "node-a", query())
        .await
        .unwrap();
    let route = result.route.expect("unknown-kind route");
    assert_eq!(route.plugin, "future[0]");
    assert_eq!(route.kind, "geo");
    assert_eq!(route.sql, None);
    assert_eq!(route.cache_inspectable, Some(false));
    assert_eq!(route.reason.as_deref(), Some("plugin_not_inspectable"));
}

#[tokio::test]
async fn fixture_log_level_changes_record_the_override_and_generation() {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock));

    let before = fixture.detail("dns-node-1").await.unwrap();
    assert_eq!(before.config_overrides, Vec::<String>::new());
    let reload = before.reload.expect("reload status");
    assert_eq!(reload["generation"], 1);
    assert_eq!(
        reload["lastApplied"], 1_761_436_800u64,
        "lastApplied is epoch seconds, as on the instance"
    );

    InstanceControl::set_log_level(
        &*fixture,
        "dns-node-1",
        LogLevelChange::Set("doggy_dns=debug".to_string()),
    )
    .await
    .unwrap();
    let after = fixture.detail("dns-node-1").await.unwrap();
    assert_eq!(after.config_overrides, vec!["log_level".to_string()]);
    assert_eq!(after.reload.expect("reload status")["generation"], 2);

    InstanceControl::set_log_level(&*fixture, "dns-node-1", LogLevelChange::Reset)
        .await
        .unwrap();
    let reset = fixture.detail("dns-node-1").await.unwrap();
    assert_eq!(reset.config_overrides, Vec::<String>::new());
    assert_eq!(reset.reload.expect("reload status")["generation"], 3);
}

/// Advances one second per read so any per-read recomputation is observable.
struct StepClock(AtomicI64);

impl Clock for StepClock {
    fn now_ms(&self) -> i64 {
        self.0.fetch_add(1000, Ordering::SeqCst)
    }
}

#[tokio::test]
async fn fixture_last_applied_is_fixed_at_startup_not_recomputed_per_read() {
    let clock = Arc::new(StepClock(AtomicI64::new(1_761_436_800_000)));
    let fixture = FixtureSource::new(clock);

    let first = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .reload
        .expect("reload status")["lastApplied"]
        .clone();
    assert_eq!(first, json!(1_761_436_800u64));
    let second = fixture
        .detail("dns-node-1")
        .await
        .unwrap()
        .reload
        .expect("reload status")["lastApplied"]
        .clone();
    assert_eq!(second, first, "lastApplied must not move on repeated reads");

    // An override seeded before any detail read still carries the startup time.
    let fresh = FixtureSource::new(Arc::new(StepClock(AtomicI64::new(1_761_436_900_000))));
    InstanceControl::set_acl(&fresh, "dns-node-1", AclChange::Reset)
        .await
        .unwrap();
    let seeded = fresh
        .detail("dns-node-1")
        .await
        .unwrap()
        .reload
        .expect("reload status");
    assert_eq!(seeded["lastApplied"], json!(1_761_436_900u64));
}
