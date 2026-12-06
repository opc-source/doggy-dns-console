use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use doggy_dns_console::datasource::fixture::FixtureSource;
use doggy_dns_console::datasource::instances::MergedInstanceSource;
use doggy_dns_console::datasource::mcp::{InstanceTransport, McpInstanceSource, Probe};
use doggy_dns_console::datasource::{FixedClock, InstanceControl, InstanceSource, TelemetrySource};
use doggy_dns_console::domain::{
    AclAction, AclChange, AclDefault, AclPolicy, CacheFlush, FailureDetail, FailureFilter,
    FailureGroup, FlushStrategy, LogLevelChange, LogLevelState, Overview, Range, SeenInstance,
    Window,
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
    Ok(json!({
        "strategy": strategy,
        "record_types": record_types,
        "xdp": if strategy == "refresh" { Value::Null } else { json!({"entries_removed": 2}) },
        "resolvers": ["native"],
        "refreshed": refreshed
    }))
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
