use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ErrorCode, Implementation,
    ProtocolVersion,
};
use rmcp::service::{RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientLifecycleMode, ClientServiceExt, RoleClient};
use serde_json::{Value, json};

use crate::datasource::InstanceSource;
use crate::domain::{
    AclAction, AclChange, AclDefault, AclPolicy, AclState, AnswerRecord, CacheFlush,
    CacheFlushResult, ExplainAcl, ExplainAclAction, ExplainCacheState, ExplainDecision,
    ExplainQuery, ExplainQueryEcho, ExplainResolution, ExplainResult, ExplainRoute, ExplainSql,
    ExplainSqlCache, ExplainSqlResult, ExplainXdp, FlushStrategy, Instance, InstanceDetail,
    LogLevelChange, LogLevelState, PlannedChange, PluginInfo, RefreshedName, ReloadOutcome,
    ReloadRequest, RrlChange, RrlPolicy, RrlState, XdpPurge,
};
use crate::error::DataError;

type McpClient = RunningService<RoleClient, ClientConfig>;

/// One endpoint to probe. `host` is the telemetry identity that published the
/// endpoint, so a failed probe still merges with its telemetry row instead of
/// appearing as a separate instance named after the address.
#[derive(Debug, Clone)]
pub struct Probe {
    pub endpoint: String,
    pub host: Option<String>,
}

impl Probe {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            host: None,
        }
    }

    pub fn discovered(endpoint: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            host: Some(host.into()),
        }
    }
}

#[async_trait]
pub trait InstanceTransport: Send + Sync {
    async fn call(&self, endpoint: &str, tool: &str, args: Value) -> Result<Value, DataError>;

    /// Call a tool that changes runtime state. The default keeps the read
    /// path's behavior; real transports classify upstream validation errors.
    async fn call_control(
        &self,
        endpoint: &str,
        tool: &str,
        args: Value,
    ) -> Result<Value, DataError> {
        self.call(endpoint, tool, args).await
    }

    /// Call several no-argument tools on one endpoint. The default keeps the
    /// per-call behavior; real transports reuse a single MCP session so a
    /// detail view costs one handshake instead of one per tool.
    async fn call_tools(
        &self,
        endpoint: &str,
        tools: &[&'static str],
    ) -> Vec<Result<Value, DataError>> {
        let mut results = Vec::with_capacity(tools.len());
        for tool in tools {
            results.push(
                self.call(endpoint, tool, Value::Object(Default::default()))
                    .await,
            );
        }
        results
    }
}

#[derive(Clone, Copy)]
enum CallKind {
    Read,
    Control,
}

impl CallKind {
    fn wrap(self, message: String) -> DataError {
        match self {
            Self::Read => DataError::Upstream(message),
            // Control failures reach the model, so keep the answer
            // endpoint-free and generic; the transport detail stays in the log.
            Self::Control => {
                tracing::warn!(error = %message, "mcp control call failed");
                DataError::Control("mcp control call failed; see the console log".to_string())
            }
        }
    }

    fn wrap_service(self, error: ServiceError, endpoint: &str, tool: &str) -> DataError {
        match self {
            Self::Read => DataError::Upstream(format!("mcp call {endpoint}/{tool}: {error}")),
            Self::Control => match error {
                ServiceError::McpError(mcp) if mcp.code == ErrorCode::INVALID_PARAMS => {
                    DataError::Invalid(mcp.message.into_owned())
                }
                other => {
                    tracing::warn!(endpoint, tool, error = %other, "mcp control call failed");
                    DataError::Control("mcp control call failed; see the console log".to_string())
                }
            },
        }
    }
}

pub struct RmcpTransport {
    token: Option<String>,
    timeout: Duration,
    // Reused across probes so an instance sweep keeps connections warm.
    http: reqwest::Client,
}

impl RmcpTransport {
    pub fn new(token: Option<String>, timeout: Duration) -> Self {
        Self {
            token,
            timeout,
            http: reqwest::Client::new(),
        }
    }

    async fn connect(&self, endpoint: &str) -> Result<McpClient, String> {
        let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint);
        if let Some(token) = &self.token {
            // rmcp adds the `Bearer ` prefix itself (reqwest `bearer_auth`).
            config = config.auth_header(token.clone());
        }
        let transport = StreamableHttpClientTransport::with_client(self.http.clone(), config);
        let client_config = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("doggy-dns-console", env!("CARGO_PKG_VERSION")),
        );
        let connect = client_config.serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: Some(ProtocolVersion::V_2025_11_25),
            },
        );
        tokio::time::timeout(self.timeout, connect)
            .await
            .map_err(|_| format!("mcp connect timeout: {endpoint}"))?
            .map_err(|error| format!("mcp connect {endpoint}: {error}"))
    }

    async fn call_on(
        &self,
        client: &McpClient,
        endpoint: &str,
        tool: &str,
        args: &Value,
    ) -> Result<Value, DataError> {
        self.call_on_kind(client, endpoint, tool, args, CallKind::Read)
            .await
    }

    async fn call_on_kind(
        &self,
        client: &McpClient,
        endpoint: &str,
        tool: &str,
        args: &Value,
        kind: CallKind,
    ) -> Result<Value, DataError> {
        let arguments = args.as_object().cloned().unwrap_or_default();
        let result = tokio::time::timeout(
            self.timeout,
            client
                .call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(arguments)),
        )
        .await
        .map_err(|_| kind.wrap(format!("mcp call timeout: {endpoint}/{tool}")))?
        .map_err(|error| kind.wrap_service(error, endpoint, tool))?;

        if result.is_error == Some(true) {
            let message = result
                .content
                .iter()
                .find_map(|content| content.as_text())
                .map(|text| text.text.clone())
                .unwrap_or_else(|| "unknown mcp tool error".to_string());
            return Err(kind.wrap(message));
        }
        if let Some(structured) = result.structured_content {
            return Ok(structured);
        }
        let text = result
            .content
            .iter()
            .find_map(|content| content.as_text())
            .map(|text| text.text.clone())
            .ok_or_else(|| kind.wrap("mcp returned no text content".to_string()))?;
        match serde_json::from_str(&text) {
            Ok(value) => Ok(value),
            Err(_) => Ok(Value::String(text)),
        }
    }
}

#[async_trait]
impl InstanceTransport for RmcpTransport {
    async fn call(&self, endpoint: &str, tool: &str, args: Value) -> Result<Value, DataError> {
        let client = self.connect(endpoint).await.map_err(DataError::Upstream)?;
        let result = self.call_on(&client, endpoint, tool, &args).await;
        let _ = client.cancel().await;
        result
    }

    async fn call_control(
        &self,
        endpoint: &str,
        tool: &str,
        args: Value,
    ) -> Result<Value, DataError> {
        let client = self.connect(endpoint).await.map_err(|error| {
            tracing::warn!(endpoint, error = %error, "mcp control connect failed");
            DataError::Control("mcp control endpoint unreachable".to_string())
        })?;
        let result = self
            .call_on_kind(&client, endpoint, tool, &args, CallKind::Control)
            .await;
        let _ = client.cancel().await;
        result
    }

    async fn call_tools(
        &self,
        endpoint: &str,
        tools: &[&'static str],
    ) -> Vec<Result<Value, DataError>> {
        let client = match self.connect(endpoint).await {
            Ok(client) => client,
            Err(reason) => {
                return tools
                    .iter()
                    .map(|_| Err(DataError::Upstream(reason.clone())))
                    .collect();
            }
        };
        let empty = Value::Object(Default::default());
        let mut results = Vec::with_capacity(tools.len());
        for tool in tools {
            results.push(self.call_on(&client, endpoint, tool, &empty).await);
        }
        let _ = client.cancel().await;
        results
    }
}

pub struct McpInstanceSource {
    endpoints: Vec<String>,
    transport: Arc<dyn InstanceTransport>,
}

impl McpInstanceSource {
    pub fn new(endpoints: Vec<String>, transport: Arc<dyn InstanceTransport>) -> Self {
        Self {
            endpoints,
            transport,
        }
    }

    /// Statically configured endpoints (manual override / escape hatch).
    pub fn endpoints(&self) -> &[String] {
        &self.endpoints
    }

    async fn status_at(&self, endpoint: &str) -> Result<Value, DataError> {
        self.transport
            .call(endpoint, "get_status", Value::Object(Default::default()))
            .await
    }

    /// Query each endpoint's `get_status`. Unreachable endpoints degrade to an
    /// offline instance instead of failing the whole list.
    pub async fn list_endpoints(&self, probes: &[Probe]) -> Vec<Instance> {
        let futures = probes.iter().map(|probe| self.status_at(&probe.endpoint));
        let results = futures::future::join_all(futures).await;
        let mut instances = Vec::new();
        for (probe, result) in probes.iter().zip(results) {
            match result {
                Ok(value) => match instance_from_status(&value) {
                    Some(instance) => instances.push(instance),
                    None => {
                        tracing::warn!(endpoint = %probe.endpoint, "mcp get_status missing instance identity")
                    }
                },
                Err(error) => {
                    tracing::warn!(endpoint = %probe.endpoint, error = %error, "mcp instance unavailable");
                    instances.push(unreachable_instance(&probe.endpoint, probe.host.as_deref()));
                }
            }
        }
        instances
    }

    /// The first probe whose `get_status` identifies `id` (or its host), with
    /// the identity and the raw status payload. Unreachable or foreign probes
    /// are logged and skipped, so a later endpoint can still answer.
    async fn matched_status<'a>(
        &self,
        probes: &'a [Probe],
        id: &str,
        context: &'static str,
    ) -> Option<(&'a Probe, Instance, Value)> {
        for probe in probes {
            let status = match self.status_at(&probe.endpoint).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(endpoint = %probe.endpoint, error = %error, "mcp {} unavailable", context);
                    continue;
                }
            };
            let Some(instance) = instance_from_status(&status) else {
                tracing::warn!(endpoint = %probe.endpoint, "mcp get_status missing instance identity");
                continue;
            };
            if instance.id != id && instance.host != id {
                continue;
            }
            return Some((probe, instance, status));
        }
        None
    }

    /// Resolves an exact instance id to the probe a write should use. A host
    /// alias is an invalid request; an answered probe with another identity is
    /// not found; a probe set that never identified anyone is a control
    /// failure, not an unknown instance.
    async fn control_endpoint<'a>(
        &self,
        probes: &'a [Probe],
        id: &str,
    ) -> Result<&'a Probe, DataError> {
        if probes.is_empty() {
            return Err(DataError::NotFound(format!("instance {id}")));
        }
        let mut identified = false;
        let mut host_alias = false;
        for probe in probes {
            let status = match self.status_at(&probe.endpoint).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(endpoint = %probe.endpoint, error = %error, "mcp control unavailable");
                    continue;
                }
            };
            let Some(instance) = instance_from_status(&status) else {
                tracing::warn!(endpoint = %probe.endpoint, "mcp get_status missing instance identity");
                continue;
            };
            identified = true;
            if instance.id == id {
                return Ok(probe);
            }
            if instance.host == id {
                host_alias = true;
            }
        }
        if host_alias {
            return Err(DataError::Invalid(format!(
                "pass the exact instance id, not the host alias {id}"
            )));
        }
        if identified {
            return Err(DataError::NotFound(format!("instance {id}")));
        }
        Err(DataError::Control(format!(
            "instance {id} is not reachable at its control endpoint"
        )))
    }

    pub async fn detail_at(&self, probes: &[Probe], id: &str) -> Result<InstanceDetail, DataError> {
        let Some((probe, mut instance, status)) = self.matched_status(probes, id, "detail").await
        else {
            return Err(DataError::NotFound(format!("instance {id}")));
        };
        instance.mcp_reachable = true;
        instance.online = true;

        let mut auxiliary = self
            .transport
            .call_tools(
                &probe.endpoint,
                &[
                    "list_plugins",
                    "get_config",
                    "get_runtime_status",
                    "get_reload_status",
                ],
            )
            .await
            .into_iter();
        let plugins = auxiliary
            .next()
            .and_then(Result::ok)
            .map(|value| plugins_from_value(&value))
            .unwrap_or_default();
        let config = auxiliary.next().and_then(Result::ok);
        let config_toml = config
            .as_ref()
            .and_then(|value| value.get("content").and_then(Value::as_str))
            .map(ToString::to_string);
        let redacted_keys = config
            .as_ref()
            .map(|value| string_array(value, "redactedKeys"))
            .unwrap_or_default();
        let config_overrides = match config.as_ref() {
            Some(value) => match optional_string_list(value, "overrides") {
                Some(overrides) => overrides,
                None => {
                    tracing::warn!(
                        endpoint = %probe.endpoint,
                        "mcp get_config overrides is not a list of strings"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let runtime = auxiliary.next().and_then(Result::ok);
        let reload = auxiliary.next().and_then(Result::ok);

        Ok(InstanceDetail {
            instance,
            pid: status
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok()),
            status: status
                .get("status")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            uptime_seconds: status.get("uptimeSeconds").and_then(Value::as_u64),
            started_at: status
                .get("startedAt")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            listen_addr: status
                .get("listenAddr")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            protocols: status
                .get("protocols")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            plugins,
            config_toml,
            redacted_keys,
            config_overrides,
            runtime,
            reload,
            failure_count: None,
        })
    }

    pub async fn set_log_level_at(
        &self,
        probes: &[Probe],
        id: &str,
        change: LogLevelChange,
    ) -> Result<LogLevelState, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let args = match &change {
            LogLevelChange::Set(directives) => json!({ "directives": directives }),
            LogLevelChange::Reset => json!({ "reset": true }),
        };
        let state = self
            .transport
            .call_control(&probe.endpoint, "set_log_level", args)
            .await?;
        log_level_from_value(&state).ok_or_else(|| {
            DataError::Control("mcp set_log_level returned an unexpected body".to_string())
        })
    }

    pub async fn flush_cache_at(
        &self,
        probes: &[Probe],
        id: &str,
        flush: CacheFlush,
    ) -> Result<CacheFlushResult, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let args = match &flush {
            CacheFlush::All => json!({ "all": true }),
            CacheFlush::Names {
                names,
                record_types,
                strategy,
                view,
            } => {
                let mut args = json!({ "names": names });
                if let Some(record_types) = record_types {
                    args["record_types"] = json!(record_types);
                }
                if *strategy == FlushStrategy::Refresh {
                    args["strategy"] = json!("refresh");
                }
                if let Some(view) = view {
                    args["view"] = json!(view);
                }
                args
            }
        };
        let body = self
            .transport
            .call_control(&probe.endpoint, "flush_cache", args)
            .await?;
        flush_result_from_value(&body).ok_or_else(|| {
            DataError::Control("mcp flush_cache returned an unexpected body".to_string())
        })
    }

    pub async fn set_acl_at(
        &self,
        probes: &[Probe],
        id: &str,
        change: AclChange,
    ) -> Result<AclState, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let args = match &change {
            AclChange::Set(policy) => json!({ "policy": policy }),
            AclChange::Reset => json!({ "reset": true }),
        };
        let state = self
            .transport
            .call_control(&probe.endpoint, "set_acl", args)
            .await?;
        acl_state_from_value(&state).ok_or_else(|| {
            DataError::Control("mcp set_acl returned an unexpected body".to_string())
        })
    }

    pub async fn set_rrl_at(
        &self,
        probes: &[Probe],
        id: &str,
        change: RrlChange,
    ) -> Result<RrlState, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let args = match &change {
            RrlChange::Set(policy) => json!({ "policy": policy }),
            RrlChange::Reset => json!({ "reset": true }),
        };
        let state = self
            .transport
            .call_control(&probe.endpoint, "set_rrl", args)
            .await?;
        rrl_state_from_value(&state).ok_or_else(|| {
            DataError::Control("mcp set_rrl returned an unexpected body".to_string())
        })
    }

    pub async fn reload_config_at(
        &self,
        probes: &[Probe],
        id: &str,
        request: ReloadRequest,
    ) -> Result<ReloadOutcome, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let mut args = json!({ "dry_run": request.dry_run });
        if let Some(expected) = request.expected_generation {
            args["expected_generation"] = json!(expected);
        }
        let outcome = self
            .transport
            .call_control(&probe.endpoint, "reload_config", args)
            .await?;
        reload_outcome_from_value(&outcome).ok_or_else(|| {
            DataError::Control("mcp reload_config returned an unexpected body".to_string())
        })
    }

    pub async fn explain_query_at(
        &self,
        probes: &[Probe],
        id: &str,
        query: ExplainQuery,
    ) -> Result<ExplainResult, DataError> {
        let probe = self.control_endpoint(probes, id).await?;
        let args = json!({
            "name": query.name,
            "type": query.record_type,
            "client_ip": query.client_ip,
            "resolve": query.resolve,
        });
        let outcome = self
            .transport
            .call_control(&probe.endpoint, "explain_query", args)
            .await?;
        explain_result_from_value(&outcome).ok_or_else(|| {
            DataError::Control("mcp explain_query returned an unexpected body".to_string())
        })
    }
}

#[async_trait]
impl InstanceSource for McpInstanceSource {
    async fn list(&self) -> Result<Vec<Instance>, DataError> {
        Ok(self.list_endpoints(&self.static_probes()).await)
    }

    async fn detail(&self, id: &str) -> Result<InstanceDetail, DataError> {
        self.detail_at(&self.static_probes(), id).await
    }
}

impl McpInstanceSource {
    fn static_probes(&self) -> Vec<Probe> {
        self.endpoints.iter().cloned().map(Probe::new).collect()
    }
}

fn unreachable_instance(endpoint: &str, host: Option<&str>) -> Instance {
    let host = host
        .map(str::to_string)
        .or_else(|| {
            url::Url::parse(endpoint)
                .ok()
                .and_then(|url| url.host_str().map(ToString::to_string))
        })
        .unwrap_or_else(|| endpoint.to_string());
    Instance {
        id: host.clone(),
        host,
        version: None,
        online: false,
        last_seen: 0,
        mcp_reachable: false,
    }
}

fn instance_from_status(value: &Value) -> Option<Instance> {
    let id = value
        .get("instanceId")
        .or_else(|| value.get("instance_id"))
        .and_then(Value::as_str)?;
    let host = value.get("host").and_then(Value::as_str).unwrap_or(id);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    Some(Instance {
        id: id.to_string(),
        host: host.to_string(),
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        online: true,
        last_seen: now,
        mcp_reachable: true,
    })
}

fn log_level_from_value(value: &Value) -> Option<LogLevelState> {
    let object = value.as_object()?;
    if !object.contains_key("stdout") || !object.contains_key("otlp") {
        return None;
    }
    Some(LogLevelState {
        stdout: value
            .get("stdout")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        otlp: value
            .get("otlp")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    })
}

fn string_array(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// An array of strings that must be present: a missing list is a malformed
/// body, not an empty policy.
fn string_list(value: &Value, key: &str) -> Option<Vec<String>> {
    value
        .get(key)?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(ToString::to_string))
        .collect()
}

/// A list older node builds may omit entirely; a present key still has to be
/// an array of strings, so schema drift is not silently read as "empty".
fn optional_string_list(value: &Value, key: &str) -> Option<Vec<String>> {
    match value.get(key) {
        None => Some(Vec::new()),
        Some(_) => string_list(value, key),
    }
}

fn required_str(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(ToString::to_string)
}

/// A key that must be present, with `null` reading as `None`.
fn nullable_str(value: &Value, key: &str) -> Option<Option<String>> {
    match value.get(key)? {
        Value::Null => Some(None),
        Value::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

fn required_bool(value: &Value, key: &str) -> Option<bool> {
    value.get(key)?.as_bool()
}

fn required_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key)?.as_u64()
}

fn required_u32(value: &Value, key: &str) -> Option<u32> {
    u32::try_from(required_u64(value, key)?).ok()
}

fn required_usize(value: &Value, key: &str) -> Option<usize> {
    usize::try_from(required_u64(value, key)?).ok()
}

fn required_u8(value: &Value, key: &str) -> Option<u8> {
    u8::try_from(required_u64(value, key)?).ok()
}

/// Parses the `set_acl` body, which the control plane emits in snake_case. A
/// body missing any policy field or counter is malformed: an unknown enum value
/// must not read as the default verdict or action.
fn acl_state_from_value(value: &Value) -> Option<AclState> {
    let policy = value.get("policy")?;
    Some(AclState {
        policy: AclPolicy {
            enabled: policy.get("enabled")?.as_bool()?,
            default: match policy.get("default")?.as_str()? {
                "allow" => AclDefault::Allow,
                "deny" => AclDefault::Deny,
                _ => return None,
            },
            allow: string_list(policy, "allow")?,
            deny: string_list(policy, "deny")?,
            action: match policy.get("action")?.as_str()? {
                "refuse" => AclAction::Refuse,
                "drop" => AclAction::Drop,
                _ => return None,
            },
        },
        denied: value.get("denied")?.as_u64()?,
        dropped: value.get("dropped")?.as_u64()?,
    })
}

/// Parses the `flush_cache` outcome body, which the control plane emits in
/// snake_case. A body missing any outcome field is malformed, not an empty
/// flush: only an explicit `null` reads as "the xdp layer did not run".
fn flush_result_from_value(value: &Value) -> Option<CacheFlushResult> {
    let strategy = match value.get("strategy").and_then(Value::as_str)? {
        "clear" => FlushStrategy::Clear,
        "refresh" => FlushStrategy::Refresh,
        _ => return None,
    };
    let view = match value.get("view") {
        None | Some(Value::Null) => None,
        Some(Value::String(view)) => Some(view.clone()),
        Some(_) => return None,
    };
    let xdp = match value.get("xdp")? {
        Value::Null => None,
        purged => Some(XdpPurge {
            entries_removed: purged.get("entries_removed")?.as_u64()?,
        }),
    };
    let refreshed = value
        .get("refreshed")?
        .as_array()?
        .iter()
        .map(|row| {
            let records = row
                .get("records")?
                .as_array()?
                .iter()
                .map(|record| {
                    Some(AnswerRecord {
                        name: record.get("name")?.as_str()?.to_string(),
                        record_type: record.get("record_type")?.as_str()?.to_string(),
                        ttl: u32::try_from(record.get("ttl")?.as_u64()?).ok()?,
                        data: record.get("data")?.as_str()?.to_string(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(RefreshedName {
                name: row.get("name")?.as_str()?.to_string(),
                record_type: row.get("record_type")?.as_str()?.to_string(),
                status: row.get("status")?.as_str()?.to_string(),
                answers: u16::try_from(row.get("answers")?.as_u64()?).ok()?,
                records,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CacheFlushResult {
        strategy,
        record_types: string_array(value, "record_types"),
        view,
        xdp,
        resolvers: string_array(value, "resolvers"),
        refreshed,
    })
}

/// Parses the `set_rrl` / `get_runtime_status.rrl` body: `policy` in
/// snake_case with every field required, counters in camelCase.
fn rrl_policy_from_value(value: &Value) -> Option<RrlPolicy> {
    value.as_object()?;
    Some(RrlPolicy {
        enabled: required_bool(value, "enabled")?,
        positive_per_second: required_u32(value, "positive_per_second")?,
        nodata_per_second: required_u32(value, "nodata_per_second")?,
        nxdomain_per_second: required_u32(value, "nxdomain_per_second")?,
        referral_per_second: required_u32(value, "referral_per_second")?,
        errors_per_second: required_u32(value, "errors_per_second")?,
        all_per_second: required_u32(value, "all_per_second")?,
        bytes_per_second: required_u32(value, "bytes_per_second")?,
        window_secs: required_u32(value, "window_secs")?,
        slip: required_u32(value, "slip")?,
        ipv4_prefix_len: required_u8(value, "ipv4_prefix_len")?,
        ipv6_prefix_len: required_u8(value, "ipv6_prefix_len")?,
        log_only: required_bool(value, "log_only")?,
        exempt_clients: string_list(value, "exempt_clients")?,
        max_table_size: required_usize(value, "max_table_size")?,
    })
}

fn rrl_state_from_value(value: &Value) -> Option<RrlState> {
    value.as_object()?;
    Some(RrlState {
        policy: rrl_policy_from_value(value.get("policy")?)?,
        candidates: required_u64(value, "candidates")?,
        exempt: required_u64(value, "exempt")?,
        over_limit: required_u64(value, "overLimit")?,
        dropped: required_u64(value, "dropped")?,
        truncated: required_u64(value, "truncated")?,
        logged: required_u64(value, "logged")?,
    })
}

fn planned_change_from_value(value: &Value) -> Option<PlannedChange> {
    value.as_object()?;
    Some(PlannedChange {
        plugin: required_str(value, "plugin")?,
        kind: required_str(value, "kind")?,
        action: required_str(value, "action")?,
        fields: string_list(value, "fields")?,
        cache: required_str(value, "cache")?,
    })
}

fn reload_outcome_from_value(value: &Value) -> Option<ReloadOutcome> {
    value.as_object()?;
    let changes = value
        .get("changes")?
        .as_array()?
        .iter()
        .map(planned_change_from_value)
        .collect::<Option<Vec<_>>>()?;
    Some(ReloadOutcome {
        result: required_str(value, "result")?,
        dry_run: required_bool(value, "dryRun")?,
        generation: required_u64(value, "generation")?,
        changes,
        restart_required: string_list(value, "restartRequired")?,
        message: nullable_str(value, "message")?,
    })
}

/// `aa`/`ra` are 0/1 flags; any other value is malformed, not a truthy flag.
fn explain_flag(value: &Value, key: &str) -> Option<u8> {
    let flag = u8::try_from(required_u64(value, key)?).ok()?;
    (flag <= 1).then_some(flag)
}

fn explain_sql_result_from_value(value: &Value) -> Option<ExplainSqlResult> {
    value.as_object()?;
    Some(ExplainSqlResult {
        status: required_str(value, "status")?,
        aa: explain_flag(value, "aa")?,
        ra: explain_flag(value, "ra")?,
    })
}

fn explain_sql_cache_from_value(value: &Value) -> Option<ExplainSqlCache> {
    value.as_object()?;
    let remaining_ttl_secs = match value.get("remaining_ttl_secs")? {
        Value::Null => None,
        other => Some(other.as_u64()?),
    };
    Some(ExplainSqlCache {
        state: ExplainCacheState::parse(value.get("state")?.as_str()?)?,
        remaining_ttl_secs,
    })
}

fn explain_sql_from_value(value: &Value) -> Option<ExplainSql> {
    value.as_object()?;
    let mode = match value.get("mode")? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        _ => return None,
    };
    let cache = match value.get("cache")? {
        Value::Null => None,
        object => Some(explain_sql_cache_from_value(object)?),
    };
    let soa_serial = match value.get("soa_serial")? {
        Value::Null => None,
        other => Some(u32::try_from(other.as_u64()?).ok()?),
    };
    let result = match value.get("result")? {
        Value::Null => None,
        object => Some(explain_sql_result_from_value(object)?),
    };
    Some(ExplainSql {
        mode,
        cache,
        soa_serial,
        result,
    })
}

fn explain_route_from_value(value: &Value) -> Option<ExplainRoute> {
    value.as_object()?;
    let plugin = required_str(value, "plugin")?;
    let kind = required_str(value, "kind")?;
    let matched_zone = nullable_str(value, "matched_zone")?;
    let authoritative = match value.get("authoritative")? {
        Value::Null => None,
        Value::Bool(flag) => Some(*flag),
        _ => return None,
    };
    if kind == "sql" {
        let sql = explain_sql_from_value(value.get("sql")?)?;
        Some(ExplainRoute {
            plugin,
            kind,
            matched_zone,
            authoritative,
            sql: Some(sql),
            cache_inspectable: None,
            reason: None,
        })
    } else {
        let detail = value.get(&kind).or_else(|| value.get("unknown"))?;
        detail.as_object()?;
        Some(ExplainRoute {
            plugin,
            kind,
            matched_zone,
            authoritative,
            sql: None,
            cache_inspectable: Some(required_bool(detail, "cache_inspectable")?),
            reason: Some(required_str(detail, "reason")?),
        })
    }
}

fn explain_resolution_from_value(value: &Value) -> Option<ExplainResolution> {
    value.as_object()?;
    Some(ExplainResolution {
        status: required_str(value, "status")?,
        aa: explain_flag(value, "aa")?,
        ra: explain_flag(value, "ra")?,
        answered_by: nullable_str(value, "answered_by")?,
        answers: u16::try_from(required_u64(value, "answers")?).ok()?,
    })
}

fn explain_result_from_value(value: &Value) -> Option<ExplainResult> {
    value.as_object()?;
    let query = value.get("query")?;
    query.as_object()?;
    let acl = value.get("acl")?;
    acl.as_object()?;
    let decision = match required_str(acl, "decision")?.as_str() {
        "allow" => ExplainDecision::Allow,
        "deny" => ExplainDecision::Deny,
        _ => return None,
    };
    let action = match acl.get("action")? {
        Value::Null => None,
        Value::String(action) => Some(match action.as_str() {
            "refuse" => ExplainAclAction::Refuse,
            "drop" => ExplainAclAction::Drop,
            _ => return None,
        }),
        _ => return None,
    };
    let xdp = value.get("xdp")?;
    xdp.as_object()?;
    let route = match value.get("route")? {
        Value::Null => None,
        object => Some(explain_route_from_value(object)?),
    };
    let resolution = match value.get("resolution")? {
        Value::Null => None,
        object => Some(explain_resolution_from_value(object)?),
    };
    Some(ExplainResult {
        query: ExplainQueryEcho {
            name: required_str(query, "name")?,
            record_type: required_str(query, "type")?,
            client_ip: required_str(query, "client_ip")?,
        },
        view: required_str(value, "view")?,
        acl: ExplainAcl { decision, action },
        xdp: ExplainXdp {
            enabled: required_bool(xdp, "enabled")?,
        },
        route,
        resolution,
        reason: nullable_str(value, "reason")?,
    })
}

fn plugins_from_value(value: &Value) -> Vec<PluginInfo> {
    value
        .get("plugins")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(PluginInfo {
                        order: item.get("order").and_then(Value::as_u64).unwrap_or(0) as usize,
                        kind: item.get("kind").and_then(Value::as_str)?.to_string(),
                        enabled: item.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                        details: item
                            .get("details")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use rmcp::model::ErrorData;
    use rmcp::service::ServiceError;

    use super::*;

    #[test]
    fn invalid_params_from_a_control_call_is_the_callers_error() {
        let mapped = CallKind::Control.wrap_service(
            ServiceError::McpError(ErrorData::invalid_params("bad directives", None)),
            "http://node/mcp",
            "set_log_level",
        );
        assert!(matches!(mapped, DataError::Invalid(message) if message == "bad directives"));
    }

    #[test]
    fn other_control_failures_are_control_errors() {
        let mapped = CallKind::Control.wrap_service(
            ServiceError::TransportClosed,
            "http://node/mcp",
            "set_log_level",
        );
        assert!(matches!(
            mapped,
            DataError::Control(message) if message == "mcp control call failed; see the console log"
        ));
    }

    #[test]
    fn read_calls_keep_their_upstream_error() {
        let mapped = CallKind::Read.wrap_service(
            ServiceError::McpError(ErrorData::internal_error("boom", None)),
            "http://node/mcp",
            "get_status",
        );
        assert!(matches!(mapped, DataError::Upstream(_)));
    }

    #[test]
    fn acl_state_requires_every_field_and_known_enum_values() {
        let valid = json!({
            "policy": {
                "enabled": true,
                "default": "allow",
                "allow": ["10.0.0.0/8"],
                "deny": [],
                "action": "drop"
            },
            "denied": 2,
            "dropped": 3
        });
        let state = acl_state_from_value(&valid).expect("valid body");
        assert_eq!(state.policy.default, AclDefault::Allow);
        assert_eq!(state.policy.action, AclAction::Drop);
        assert_eq!((state.denied, state.dropped), (2, 3));

        let without_counter = json!({ "policy": valid["policy"].clone() });
        assert!(acl_state_from_value(&without_counter).is_none());

        for (key, value) in [("default", "maybe"), ("action", "reject")] {
            let mut broken = valid.clone();
            broken["policy"][key] = json!(value);
            assert!(acl_state_from_value(&broken).is_none(), "unknown {key}");
        }

        let mut missing_list = valid.clone();
        missing_list["policy"]
            .as_object_mut()
            .unwrap()
            .remove("allow");
        assert!(acl_state_from_value(&missing_list).is_none());

        let mut mistyped_list = valid.clone();
        mistyped_list["policy"]["deny"] = json!("203.0.113.0/24");
        assert!(acl_state_from_value(&mistyped_list).is_none());
    }

    #[test]
    fn optional_string_list_tolerates_missing_but_rejects_mistyped() {
        assert_eq!(optional_string_list(&json!({}), "overrides"), Some(vec![]));
        assert_eq!(
            optional_string_list(&json!({ "overrides": ["acl"] }), "overrides"),
            Some(vec!["acl".to_string()])
        );
        assert_eq!(
            optional_string_list(&json!({ "overrides": "acl" }), "overrides"),
            None
        );
        assert_eq!(
            optional_string_list(&json!({ "overrides": [1] }), "overrides"),
            None
        );
    }
}
