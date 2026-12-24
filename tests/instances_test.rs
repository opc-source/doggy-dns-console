use std::sync::Arc;

use async_trait::async_trait;
use doggy_dns_console::datasource::fixture::FixtureSource;
use doggy_dns_console::datasource::instances::{MergedInstanceSource, match_seen};
use doggy_dns_console::datasource::mcp::{InstanceTransport, McpInstanceSource};
use doggy_dns_console::datasource::{FixedClock, InstanceSource, TelemetrySource};
use doggy_dns_console::domain::{
    FailureDetail, FailureFilter, FailureGroup, Instance, InstanceDetail, InstanceIdentity,
    MatchQuality, MetricCounts, Overview, Range, SeenInstance, Window,
};
use doggy_dns_console::error::DataError;
use doggy_dns_console::service::ConsoleService;
use serde_json::{Value, json};

#[derive(Default)]
struct FakeTransport {
    runtime_fails: bool,
}

impl FakeTransport {
    fn ok() -> Self {
        Self::default()
    }
}

#[async_trait]
impl InstanceTransport for FakeTransport {
    async fn call(&self, endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        if endpoint.contains("bad") {
            return Err(DataError::Upstream("connection refused".into()));
        }
        match tool {
            "get_status" => Ok(json!({
                "instanceId": "dns-node-1",
                "host": "dns-node-1",
                "version": "0.1.0",
                "pid": 42,
                "uptimeSeconds": 3600,
                "startedAt": "2026-10-25T09:00:00Z",
                "listenAddr": "0.0.0.0:15353",
                "protocols": ["udp", "tcp"],
                "status": "running"
            })),
            "list_plugins" => Ok(json!({
                "plugins": [
                    {"order": 0, "kind": "forward", "enabled": true, "details": {"upstream": ["8.8.8.8:53"]}}
                ]
            })),
            "get_config" => Ok(json!({
                "format": "toml",
                "content": "[server]\nport = 15353\n",
                "redactedKeys": ["observability.basic_auth.password"],
                "overrides": ["acl"]
            })),
            "get_runtime_status" if self.runtime_fails => {
                Err(DataError::Upstream("tool unavailable".into()))
            }
            "get_runtime_status" => Ok(json!({
                "signals": {
                    "nacos[services]": {"subscribedServices": 3},
                    "xdp": {"attached": true}
                }
            })),
            "get_reload_status" => Ok(json!({
                "source": "local",
                "loadedFrom": "file",
                "generation": 4,
                "lastResult": "applied",
                "lastRemoteSuccess": null,
                "lastApplied": 1_761_436_800u64,
                "inProgress": false,
                "persisted": true,
                "kernelPending": false,
                "overrides": ["acl"],
                "lastError": null
            })),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

#[derive(Default)]
struct BatchingTransport {
    batches: std::sync::Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl InstanceTransport for BatchingTransport {
    async fn call(&self, _endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        if tool == "get_status" {
            Ok(json!({
                "instanceId": "dns-node-1",
                "host": "dns-node-1",
                "version": "0.1.0"
            }))
        } else {
            Err(DataError::Invalid(format!(
                "unexpected individual call {tool}"
            )))
        }
    }

    async fn call_tools(
        &self,
        _endpoint: &str,
        tools: &[&'static str],
    ) -> Vec<Result<Value, DataError>> {
        self.batches
            .lock()
            .unwrap()
            .push(tools.iter().map(|tool| tool.to_string()).collect());
        tools
            .iter()
            .map(|tool| match *tool {
                "list_plugins" => Ok(json!({"plugins": []})),
                "get_config" => Ok(json!({
                    "format": "toml",
                    "content": "",
                    "redactedKeys": [],
                    "overrides": []
                })),
                "get_runtime_status" => Ok(json!({"signals": {}})),
                "get_reload_status" => Ok(json!({"generation": 1})),
                other => Err(DataError::Invalid(format!(
                    "unexpected batched call {other}"
                ))),
            })
            .collect()
    }
}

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

#[tokio::test]
async fn telemetry_only_instance_detail_is_degraded_not_not_found() {
    let now = 1_761_436_800_000;
    let fixture = Arc::new(FixtureSource::new(Arc::new(FixedClock(now))));
    let telemetry = fixture.clone() as Arc<dyn TelemetrySource>;
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FakeTransport::ok()),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let detail = merged.detail("dns-node-2").await.unwrap();
    assert_eq!(detail.instance.id, "dns-node-2");
    assert!(detail.plugins.is_empty());
    assert!(!detail.instance.mcp_reachable);
}

#[tokio::test]
async fn telemetry_only_node_is_online_inside_the_three_minute_window() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now - 150_000,
        endpoint: None,
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FakeTransport::ok()),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let list = merged.list().await.unwrap();
    let node = list
        .iter()
        .find(|instance| instance.host == "node-a")
        .expect("node-a listed");
    assert!(node.online);
}

#[tokio::test]
async fn lists_instances_and_reads_plugins() {
    let source = McpInstanceSource::new(
        vec!["http://good/mcp".to_string()],
        Arc::new(FakeTransport::ok()),
    );
    let instances = source.list().await.unwrap();
    assert_eq!(instances[0].id, "dns-node-1");
    assert!(instances[0].mcp_reachable);

    let detail = source.detail("dns-node-1").await.unwrap();
    assert_eq!(detail.plugins[0].kind, "forward");
    assert!(detail.config_toml.unwrap().contains("port = 15353"));
    assert_eq!(detail.pid, Some(42));
    assert_eq!(detail.status.as_deref(), Some("running"));
    assert_eq!(
        detail.redacted_keys,
        vec!["observability.basic_auth.password"]
    );
    let runtime = detail.runtime.expect("runtime payload");
    assert_eq!(runtime["signals"]["xdp"]["attached"], true);
    assert_eq!(
        runtime["signals"]["nacos[services]"]["subscribedServices"],
        3
    );
    assert_eq!(detail.config_overrides, vec!["acl".to_string()]);
    let reload = detail.reload.expect("reload status payload");
    assert_eq!(reload["generation"], 4);
    assert_eq!(reload["overrides"], json!(["acl"]));
}

#[tokio::test]
async fn runtime_failure_degrades_but_keeps_detail() {
    let source = McpInstanceSource::new(
        vec!["http://good/mcp".to_string()],
        Arc::new(FakeTransport {
            runtime_fails: true,
        }),
    );
    let detail = source.detail("dns-node-1").await.unwrap();
    assert!(detail.runtime.is_none());
    assert!(detail.config_toml.is_some());
    assert_eq!(detail.plugins.len(), 1);
    assert_eq!(detail.pid, Some(42));
}

#[tokio::test]
async fn detail_batches_auxiliary_tools_into_one_transport_call() {
    let transport = Arc::new(BatchingTransport::default());
    let source = McpInstanceSource::new(vec!["http://good/mcp".to_string()], transport.clone());
    source.detail("dns-node-1").await.unwrap();
    let batches = transport.batches.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(
        batches[0],
        vec![
            "list_plugins",
            "get_config",
            "get_runtime_status",
            "get_reload_status"
        ]
    );
}

#[tokio::test]
async fn one_unreachable_endpoint_degrades() {
    let now = 1_761_436_800_000;
    let fixture = Arc::new(FixtureSource::new(Arc::new(FixedClock(now))));
    let telemetry = fixture.clone() as Arc<dyn TelemetrySource>;
    let mcp = Arc::new(McpInstanceSource::new(
        vec!["http://bad/mcp".to_string(), "http://good/mcp".to_string()],
        Arc::new(FakeTransport::ok()),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let list = merged.list().await.unwrap();
    assert!(
        list.iter()
            .any(|item| item.id == "dns-node-1" && item.mcp_reachable)
    );
    assert!(
        list.iter()
            .any(|item| item.id == "dns-node-2" && !item.mcp_reachable)
    );
}

#[derive(Default)]
struct FailingTransport;

#[async_trait]
impl InstanceTransport for FailingTransport {
    async fn call(&self, endpoint: &str, _tool: &str, _args: Value) -> Result<Value, DataError> {
        Err(DataError::Upstream(format!(
            "connection refused: {endpoint}"
        )))
    }
}

#[derive(Default)]
struct RecordingTransport {
    calls: std::sync::Mutex<Vec<String>>,
}

#[async_trait]
impl InstanceTransport for RecordingTransport {
    async fn call(&self, endpoint: &str, tool: &str, _args: Value) -> Result<Value, DataError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("{endpoint} {tool}"));
        let host = if endpoint.contains("node-b") {
            "node-b"
        } else {
            "node-a"
        };
        match tool {
            "get_status" => Ok(json!({
                "instanceId": format!("{host}-42"),
                "host": host,
                "version": "0.2.0"
            })),
            "list_plugins" => Ok(json!({"plugins": []})),
            "get_config" => Ok(json!({"format": "toml", "content": "", "redactedKeys": []})),
            "get_runtime_status" => Ok(json!({"signals": {}})),
            other => Err(DataError::Invalid(format!("unexpected tool {other}"))),
        }
    }
}

fn recording() -> Arc<RecordingTransport> {
    Arc::new(RecordingTransport::default())
}

#[tokio::test]
async fn detail_uses_the_endpoint_advertised_in_telemetry() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19999/mcp".to_string()),
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let detail = merged.detail("node-a").await.unwrap();
    assert!(detail.instance.mcp_reachable);
    let calls = transport.calls.lock().unwrap();
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|call| call.starts_with("http://node-a.internal:19999/mcp "))
    );
}

#[tokio::test]
async fn nodes_without_an_advertised_endpoint_fall_back_to_the_control_port() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: None,
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19191, Arc::new(FixedClock(now)));

    let list = merged.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].mcp_reachable);
    let calls = transport.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("http://node-a:19191/mcp "))
    );
}

#[tokio::test]
async fn unknown_hosts_are_not_probed() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "unknown".to_string(),
        host: "unknown".to_string(),
        last_seen: now,
        endpoint: None,
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let list = merged.list().await.unwrap();
    assert_eq!(list[0].host, "unknown");
    assert!(!list[0].mcp_reachable);
    assert!(transport.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn static_endpoints_are_probed_alongside_discovered_ones() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: None,
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(
        vec!["http://127.0.0.1:19090/mcp".to_string()],
        transport.clone(),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    merged.list().await.unwrap();
    let calls = transport.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("http://127.0.0.1:19090/mcp "))
    );
    assert!(
        calls
            .iter()
            .any(|call| call.starts_with("http://node-a:19090/mcp "))
    );
}

#[tokio::test]
async fn failed_discovered_probe_merges_with_its_telemetry_instance() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now - 30_000,
        endpoint: Some("http://10.0.0.9:19090/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FailingTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let list = merged.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "node-a");
    assert_eq!(list[0].host, "node-a");
    assert_eq!(list[0].last_seen, now - 30_000);
    assert!(list[0].online);
    assert!(!list[0].mcp_reachable);
}

#[tokio::test]
async fn failed_fallback_probe_keeps_telemetry_recency() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now - 10_000,
        endpoint: None,
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FailingTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let list = merged.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].host, "node-a");
    assert_eq!(list[0].last_seen, now - 10_000);
    assert!(list[0].online);
    assert!(!list[0].mcp_reachable);
}

#[tokio::test]
async fn unreachable_discovered_endpoint_degrades_detail_with_telemetry_identity() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now - 10_000,
        endpoint: Some("http://10.0.0.9:19090/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FailingTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let detail = merged.detail("node-a").await.unwrap();
    assert_eq!(detail.instance.id, "node-a");
    assert_eq!(detail.instance.host, "node-a");
    assert!(detail.instance.online);
    assert!(!detail.instance.mcp_reachable);
}

#[tokio::test]
async fn detail_probes_only_endpoints_matching_the_requested_instance() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![
        SeenInstance {
            id: "node-b".to_string(),
            host: "node-b".to_string(),
            last_seen: now,
            endpoint: Some("http://node-b.internal:19090/mcp".to_string()),
        },
        SeenInstance {
            id: "node-a".to_string(),
            host: "node-a".to_string(),
            last_seen: now,
            endpoint: Some("http://node-a.internal:19090/mcp".to_string()),
        },
    ]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let detail = merged.detail("node-a").await.unwrap();
    assert!(detail.instance.mcp_reachable);
    let calls = transport.calls.lock().unwrap();
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|call| call.starts_with("http://node-a.internal:19090/mcp "))
    );
}

#[tokio::test]
async fn detail_by_instance_id_probes_the_publishing_host() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19090/mcp".to_string()),
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));

    let detail = merged.detail("node-a-42").await.unwrap();
    assert_eq!(detail.instance.id, "node-a-42");
    let calls = transport.calls.lock().unwrap();
    assert!(
        calls
            .iter()
            .all(|call| call.starts_with("http://node-a.internal:19090/mcp "))
    );
}

#[test]
fn match_quality_serializes_as_snake_case() {
    assert_eq!(
        serde_json::to_string(&MatchQuality::HostIp).unwrap(),
        "\"host_ip\""
    );
    assert_eq!(
        serde_json::to_string(&MatchQuality::None).unwrap(),
        "\"none\""
    );
}

#[test]
fn instance_identity_serializes_camel_case_and_skips_absent_fields() {
    let identity = InstanceIdentity {
        service_instance_id: Some("host1-4242".to_string()),
        host: Some("host1".to_string()),
        ip: None,
    };
    let value = serde_json::to_value(&identity).unwrap();
    assert_eq!(value["serviceInstanceId"], "host1-4242");
    assert_eq!(value["host"], "host1");
    assert!(value.get("ip").is_none());
}

#[test]
fn match_seen_prefers_exact_sid_match() {
    let seen = vec![
        SeenInstance {
            id: "host1-4242".to_string(),
            host: "host1".to_string(),
            last_seen: 1000,
            endpoint: Some("http://127.0.0.1:8080/mcp".to_string()),
        },
        SeenInstance {
            id: "host2-1234".to_string(),
            host: "host2".to_string(),
            last_seen: 2000,
            endpoint: Some("http://127.0.0.2:8080/mcp".to_string()),
        },
    ];
    let identity = InstanceIdentity {
        service_instance_id: Some("host1-4242".to_string()),
        host: Some("host1".to_string()),
        ip: Some("127.0.0.1".to_string()),
    };
    let (matched, quality) = match_seen(&seen, &identity).unwrap();
    assert_eq!(matched.id, "host1-4242");
    assert_eq!(quality, MatchQuality::Exact);
}

#[test]
fn match_seen_treats_host_pid_sid_as_exact_for_the_publishing_host() {
    // Telemetry publishes the host as the seen instance id; the process id
    // only exists in service_instance_id. The pair is a provisional exact
    // match that resolution verifies against the control plane.
    let seen = vec![SeenInstance {
        id: "host1".to_string(),
        host: "host1".to_string(),
        last_seen: 1000,
        endpoint: Some("http://127.0.0.1:8080/mcp".to_string()),
    }];
    let identity = InstanceIdentity {
        service_instance_id: Some("host1-4242".to_string()),
        host: Some("host1".to_string()),
        ip: None,
    };
    let (matched, quality) = match_seen(&seen, &identity).unwrap();
    assert_eq!(matched.id, "host1");
    assert_eq!(quality, MatchQuality::Exact);
}

#[test]
fn match_seen_falls_back_to_host_ip() {
    let seen = vec![SeenInstance {
        id: "other-9999".to_string(),
        host: "host1".to_string(),
        last_seen: 1000,
        endpoint: Some("http://127.0.0.1:8080/mcp".to_string()),
    }];
    let identity = InstanceIdentity {
        service_instance_id: Some("missing-4242".to_string()),
        host: Some("host1".to_string()),
        ip: Some("127.0.0.1".to_string()),
    };
    let (matched, quality) = match_seen(&seen, &identity).unwrap();
    assert_eq!(matched.id, "other-9999");
    assert_eq!(quality, MatchQuality::HostIp);
}

#[test]
fn match_seen_falls_back_to_host() {
    let seen = vec![SeenInstance {
        id: "other-9999".to_string(),
        host: "host1".to_string(),
        last_seen: 1000,
        endpoint: Some("http://127.0.0.2:8080/mcp".to_string()),
    }];
    let identity = InstanceIdentity {
        service_instance_id: Some("missing-4242".to_string()),
        host: Some("host1".to_string()),
        ip: Some("127.0.0.1".to_string()),
    };
    let (matched, quality) = match_seen(&seen, &identity).unwrap();
    assert_eq!(matched.id, "other-9999");
    assert_eq!(quality, MatchQuality::Host);
}

#[test]
fn match_seen_returns_none_without_a_matching_identity() {
    let seen = vec![SeenInstance {
        id: "host1".to_string(),
        host: "host1".to_string(),
        last_seen: 1000,
        endpoint: None,
    }];
    assert!(match_seen(&seen, &InstanceIdentity::default()).is_none());
    let identity = InstanceIdentity {
        service_instance_id: Some("other-1".to_string()),
        host: Some("other".to_string()),
        ip: None,
    };
    assert!(match_seen(&seen, &identity).is_none());
}

#[tokio::test]
async fn resolve_returns_exact_match_from_seen() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19090/mcp".to_string()),
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let identity = InstanceIdentity {
        service_instance_id: Some("node-a-42".to_string()),
        host: Some("node-a".to_string()),
        ip: None,
    };

    let matched = merged.resolve(&identity).await.unwrap().unwrap();
    assert_eq!(matched.quality, MatchQuality::Exact);
    assert!(matched.reachable);
    assert_eq!(matched.detail.instance.id, "node-a-42");

    let calls = transport.calls.lock().unwrap();
    assert!(!calls.is_empty());
    assert!(
        calls
            .iter()
            .all(|call| call.starts_with("http://node-a.internal:19090/mcp "))
    );
}

#[tokio::test]
async fn resolve_downgrades_exact_when_the_detail_is_a_different_process() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "dns-node-1".to_string(),
        host: "dns-node-1".to_string(),
        last_seen: now,
        endpoint: None,
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FakeTransport::ok()),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let identity = InstanceIdentity {
        service_instance_id: Some("dns-node-1-9999".to_string()),
        host: Some("dns-node-1".to_string()),
        ip: None,
    };

    let matched = merged.resolve(&identity).await.unwrap().unwrap();
    assert_eq!(matched.quality, MatchQuality::Host);
    assert!(matched.reachable);
    assert_eq!(matched.detail.instance.id, "dns-node-1");
}

#[tokio::test]
async fn resolve_preserves_telemetry_identity_when_the_probe_fails() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now - 10_000,
        endpoint: Some("http://10.0.0.9:19090/mcp".to_string()),
    }]));
    let mcp = Arc::new(McpInstanceSource::new(
        Vec::new(),
        Arc::new(FailingTransport),
    ));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let identity = InstanceIdentity {
        service_instance_id: Some("node-a-42".to_string()),
        host: Some("node-a".to_string()),
        ip: Some("10.0.0.9".to_string()),
    };

    let matched = merged.resolve(&identity).await.unwrap().unwrap();
    assert_eq!(matched.quality, MatchQuality::Host);
    assert!(!matched.reachable);
    assert_eq!(matched.detail.instance.id, "node-a");
    assert_eq!(matched.detail.instance.host, "node-a");
    assert!(matched.detail.config_toml.is_none());
    assert!(matched.detail.plugins.is_empty());
    assert!(matched.detail.runtime.is_none());
}

#[tokio::test]
async fn resolve_does_not_probe_when_nothing_matches() {
    let now = 1_761_436_800_000;
    let telemetry: Arc<dyn TelemetrySource> = Arc::new(SeenOnly(vec![SeenInstance {
        id: "node-a".to_string(),
        host: "node-a".to_string(),
        last_seen: now,
        endpoint: Some("http://node-a.internal:19090/mcp".to_string()),
    }]));
    let transport = recording();
    let mcp = Arc::new(McpInstanceSource::new(Vec::new(), transport.clone()));
    let merged = MergedInstanceSource::new(mcp, telemetry, 19090, Arc::new(FixedClock(now)));
    let identity = InstanceIdentity {
        service_instance_id: Some("other-1".to_string()),
        host: Some("other".to_string()),
        ip: None,
    };

    assert!(merged.resolve(&identity).await.unwrap().is_none());
    assert!(transport.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fixture_failure_metrics_reports_host_and_global_counts() {
    let fixture = FixtureSource::new(Arc::new(FixedClock(1_761_436_800_000)));
    let metrics = fixture
        .failure_metrics(Some("dns-node-1"), 0, 600_000)
        .await
        .unwrap();
    assert_eq!(
        metrics.host,
        Some(MetricCounts {
            queries: 120,
            failures: 12
        })
    );
    assert_eq!(
        metrics.global,
        MetricCounts {
            queries: 4800,
            failures: 421
        }
    );

    let global_only = fixture.failure_metrics(None, 0, 600_000).await.unwrap();
    assert!(global_only.host.is_none());
}

#[tokio::test]
async fn failure_metrics_defaults_to_not_configured() {
    let telemetry = SeenOnly(Vec::new());
    let result = telemetry.failure_metrics(None, 0, 1).await;
    assert!(matches!(result, Err(DataError::NotConfigured(_))));
}

/// Telemetry double that records the `instance` label of every count query the
/// service hands it, and answers a fixed number when it answers at all.
struct CountingTelemetry {
    asked_for: std::sync::Mutex<Vec<Option<String>>>,
    answer: u64,
}

impl CountingTelemetry {
    fn new(answer: u64) -> Self {
        Self {
            asked_for: std::sync::Mutex::new(Vec::new()),
            answer,
        }
    }
}

#[async_trait]
impl TelemetrySource for CountingTelemetry {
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
        Ok(Vec::new())
    }
    async fn instance_failure_count(&self, filter: FailureFilter) -> Result<u64, DataError> {
        self.asked_for.lock().unwrap().push(filter.instance.clone());
        Ok(self.answer)
    }
}

/// The fixture's rows, but for a node whose telemetry never published a host
/// label — the only shape that can turn a per-instance count into a fleet one.
struct HostlessFixture(Arc<FixtureSource>);

#[async_trait]
impl InstanceSource for HostlessFixture {
    async fn list(&self) -> Result<Vec<Instance>, DataError> {
        self.0.list().await
    }
    async fn detail(&self, id: &str) -> Result<InstanceDetail, DataError> {
        let mut detail = self.0.detail(id).await?;
        detail.instance.host = "   ".to_string();
        Ok(detail)
    }
}

fn service_with(
    telemetry: Arc<dyn TelemetrySource>,
    instances: Arc<dyn InstanceSource>,
) -> ConsoleService {
    ConsoleService::new(
        telemetry,
        instances,
        Arc::new(FixedClock(1_761_436_800_000)),
    )
}

#[tokio::test]
async fn instance_detail_reports_no_number_when_the_source_cannot_count() {
    let now = 1_761_436_800_000;
    // `SeenOnly` does not implement `instance_failure_count`, so the trait
    // default answers `Err` — exactly what a source without count support does.
    let instances =
        Arc::new(FixtureSource::new(Arc::new(FixedClock(now)))) as Arc<dyn InstanceSource>;
    let service = service_with(Arc::new(SeenOnly(Vec::new())), instances);

    let detail = service
        .instance_detail("dns-node-1", Range::new(now - 60 * 60_000, now))
        .await
        .unwrap();
    assert_eq!(detail.instance.id, "dns-node-1");
    // The point of D17: an unavailable number stays absent instead of being
    // invented as 0, which the drawer would read as "this node was healthy".
    assert_eq!(detail.failure_count, None);
}

#[tokio::test]
async fn instance_detail_never_counts_a_host_less_node_across_the_fleet() {
    let now = 1_761_436_800_000;
    let fixture = Arc::new(FixtureSource::new(Arc::new(FixedClock(now))));
    let counting = Arc::new(CountingTelemetry::new(99));
    let service = service_with(counting.clone(), Arc::new(HostlessFixture(fixture.clone())));

    let detail = service
        .instance_detail("dns-node-1", Range::new(now - 60 * 60_000, now))
        .await
        .unwrap();

    assert_eq!(detail.failure_count, None);
    // And the query must not be issued at all: with no host label the filter
    // would carry no host clause, and 99 fleet-wide rows would be attributed
    // to this one node.
    assert!(
        counting.asked_for.lock().unwrap().is_empty(),
        "a host-less instance still asked the telemetry for a count: {:?}",
        *counting.asked_for.lock().unwrap()
    );

    // Control: the same stub does answer for a node that has a host label, and
    // scopes the count to it.
    let service = service_with(counting.clone(), fixture);
    let detail = service
        .instance_detail("dns-node-2", Range::new(now - 60 * 60_000, now))
        .await
        .unwrap();
    assert_eq!(detail.failure_count, Some(99));
    assert_eq!(
        counting.asked_for.lock().unwrap().as_slice(),
        [Some("dns-node-2".to_string())]
    );
}

#[tokio::test]
async fn default_resolve_requires_the_detail_to_be_the_requested_process() {
    let fixture = FixtureSource::new(Arc::new(FixedClock(1_761_436_800_000)));
    let identity = InstanceIdentity {
        service_instance_id: Some("dns-node-1".to_string()),
        host: Some("dns-node-1".to_string()),
        ip: None,
    };
    let matched = fixture.resolve(&identity).await.unwrap().unwrap();
    assert_eq!(matched.quality, MatchQuality::Exact);
    assert!(matched.reachable);

    let different = InstanceIdentity {
        service_instance_id: Some("dns-node-1-9999".to_string()),
        host: Some("dns-node-1".to_string()),
        ip: None,
    };
    assert!(fixture.resolve(&different).await.unwrap().is_none());
}
