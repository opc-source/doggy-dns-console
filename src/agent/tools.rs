use std::sync::Arc;

use adk_rust::prelude::{AdkError, Tool, ToolContext};
use adk_rust::tool::StatefulTool;
use adk_rust::{ErrorCategory, ErrorComponent, TOOL_INVALID_ARGUMENTS_CODE};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::{
    AclChange, AclPolicy, CacheFlush, FailureFilter, FlushStrategy, LogLevelChange, Range,
    host_filter,
};
use crate::error::DataError;
use crate::service::ConsoleService;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OverviewArgs {
    /// Relative shortcut; expanded to `[to - n, to]`. Used to derive the start
    /// when from is absent; ignored when from is given.
    pub window_minutes: Option<u32>,
    /// Absolute bracket start in epoch milliseconds. Wins over `windowMinutes`
    /// on its own: `to` need not be present, and an absent `to` is the server
    /// clock.
    pub from: Option<i64>,
    /// Absolute bracket end in epoch milliseconds; also anchors `windowMinutes`
    /// when `from` is absent. Defaults to the server clock.
    pub to: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FailureArgs {
    /// Relative shortcut; expanded to `[to - n, to]`. Used to derive the start
    /// when from is absent; ignored when from is given.
    pub window_minutes: Option<u32>,
    /// Absolute bracket start in epoch milliseconds.
    pub from: Option<i64>,
    /// Absolute bracket end in epoch milliseconds; defaults to now.
    pub to: Option<i64>,
    pub domain: Option<String>,
    pub response_code: Option<String>,
    /// Case-insensitive host equality; omit to cover every host.
    pub instance: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TraceArgs {
    pub trace_id: String,
    pub window_minutes: Option<u32>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub domain: Option<String>,
    pub response_code: Option<String>,
    pub instance: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EmptyArgs {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceArgs {
    pub instance_id: String,
    /// Relative shortcut; expanded to `[to - n, to]`. Used to derive the start
    /// when from is absent; ignored when from is given.
    pub window_minutes: Option<u32>,
    /// Absolute bracket start in epoch milliseconds. Wins over `windowMinutes`
    /// on its own: `to` need not be present, and an absent `to` is the server
    /// clock.
    pub from: Option<i64>,
    /// Absolute bracket end in epoch milliseconds; also anchors `windowMinutes`
    /// when `from` is absent. Defaults to the server clock.
    pub to: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceLogLevelArgs {
    pub instance_id: String,
    /// EnvFilter-style directives, e.g. `doggy_dns_nacos=debug`; mutually
    /// exclusive with `reset`.
    pub directives: Option<String>,
    /// Restore the startup filters; mutually exclusive with `directives`.
    pub reset: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceCacheFlushArgs {
    pub instance_id: String,
    /// Zone names to purge; exactly one of `names` and `all` is required.
    pub names: Option<Vec<String>>,
    /// Purge every entry in every cache layer; mutually exclusive with `names`.
    pub all: Option<bool>,
    /// Record types to touch, e.g. `A`, `AAAA`, `CNAME`; defaults to A and
    /// AAAA and is only valid with `names`.
    pub record_types: Option<Vec<String>>,
    /// `clear` (default) drops entries; `refresh` re-resolves the names and
    /// overwrites the cached answers; requires `names`.
    pub strategy: Option<FlushStrategy>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceAclArgs {
    pub instance_id: String,
    /// Full replacement policy; mutually exclusive with `reset`. Read the
    /// current one from `get_instance_detail` first.
    pub policy: Option<AclPolicy>,
    /// Restore the policy the process started with; mutually exclusive with
    /// `policy`.
    pub reset: Option<bool>,
}

pub struct ConsoleTools {
    pub service: Arc<ConsoleService>,
}

pub async fn get_overview(
    service: &ConsoleService,
    args: OverviewArgs,
) -> Result<Value, DataError> {
    let range = Range::resolve(args.from, args.to, args.window_minutes, service.now_ms())
        .map_err(DataError::Invalid)?;
    let overview = service.overview(range).await?;
    serde_json::to_value(overview).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn list_failures(
    service: &ConsoleService,
    args: FailureArgs,
) -> Result<Value, DataError> {
    let range = Range::resolve(args.from, args.to, args.window_minutes, service.now_ms())
        .map_err(DataError::Invalid)?;
    let filter = FailureFilter {
        range,
        domain: args.domain,
        response_code: args.response_code,
        instance: host_filter(args.instance),
        limit: args.limit.unwrap_or(50).clamp(1, 200),
    };
    let groups = service.failures(filter).await?;
    serde_json::to_value(groups).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn get_failure_detail(
    service: &ConsoleService,
    args: TraceArgs,
) -> Result<Value, DataError> {
    let range = Range::resolve(args.from, args.to, args.window_minutes, service.now_ms())
        .map_err(DataError::Invalid)?;
    let filter = FailureFilter {
        range,
        domain: args.domain,
        response_code: args.response_code,
        instance: host_filter(args.instance),
        limit: 1,
    };
    let detail = service.failure_detail(&args.trace_id, filter).await?;
    serde_json::to_value(detail).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn list_instances(service: &ConsoleService) -> Result<Value, DataError> {
    let instances = service.instances().await?;
    serde_json::to_value(instances).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn get_instance_detail(
    service: &ConsoleService,
    args: InstanceArgs,
) -> Result<Value, DataError> {
    let range = Range::resolve(args.from, args.to, args.window_minutes, service.now_ms())
        .map_err(DataError::Invalid)?;
    let detail = service.instance_detail(&args.instance_id, range).await?;
    serde_json::to_value(detail).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn set_instance_log_level(
    service: &ConsoleService,
    args: InstanceLogLevelArgs,
) -> Result<Value, DataError> {
    let change =
        LogLevelChange::from_parts(args.directives, args.reset).map_err(DataError::Invalid)?;
    let state = service.set_log_level(&args.instance_id, change).await?;
    serde_json::to_value(state).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn flush_instance_cache(
    service: &ConsoleService,
    args: InstanceCacheFlushArgs,
) -> Result<Value, DataError> {
    let flush = CacheFlush::from_parts(args.names, args.all, args.record_types, args.strategy)
        .map_err(DataError::Invalid)?;
    let result = service.flush_cache(&args.instance_id, flush).await?;
    serde_json::to_value(result).map_err(|error| DataError::Invalid(error.to_string()))
}

pub async fn set_instance_acl(
    service: &ConsoleService,
    args: InstanceAclArgs,
) -> Result<Value, DataError> {
    let change = AclChange::from_parts(args.policy, args.reset).map_err(DataError::Invalid)?;
    let state = service.set_acl(&args.instance_id, change).await?;
    serde_json::to_value(state).map_err(|error| DataError::Invalid(error.to_string()))
}

pub fn build_tools(service: Arc<ConsoleService>) -> Vec<Arc<dyn Tool>> {
    let state = Arc::new(ConsoleTools { service });
    let mut tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(
            StatefulTool::new(
                "get_overview",
                "Get fleet-wide DNS health for a time bracket: instances online/total, query volume, failure count, success rate, p95 latency and the trend series. Use this before quoting any KPI. Frame the window with from/to in epoch milliseconds (a span of 5 minutes up to 7 days, i.e. 10080 minutes) or with the windowMinutes shortcut; a bracket shorter than 5 minutes, longer than 10080 minutes, with a start at or after its end, or ending more than 60 seconds in the future is rejected, never clamped. P95 is the worst bucket inside the bracket, so a wider bracket reads higher.",
                state.clone(),
                tool_get_overview,
            )
            .with_parameters_schema::<OverviewArgs>()
            .with_read_only(true)
            .with_concurrency_safe(true),
        ),
        Arc::new(
            StatefulTool::new(
                "list_failures",
                "List DNS failures (SERVFAIL / REFUSED / FORMERR / timeouts) grouped by trace_id. NXDOMAIN is a normal negative answer and is always excluded. Frame the window with from/to in epoch milliseconds (span up to 7 days, i.e. 10080 minutes) or with the windowMinutes shortcut; a bracket under 5 minutes, over 10080 minutes, with start at or after end, or ending more than 60 seconds in the future is rejected. Set instance to a host name to restrict to that node; rows without a host label are then excluded.",
                state.clone(),
                tool_list_failures,
            )
            .with_parameters_schema::<FailureArgs>()
            .with_read_only(true)
            .with_concurrency_safe(true),
        ),
        Arc::new(
            StatefulTool::new(
                "get_failure_detail",
                "Return the failure group, logs and spans for one trace_id so the analysis can cite real evidence. Pass the same from/to/domain/responseCode/instance used by list_failures — or the same windowMinutes — so the detail cannot drift from the row the operator clicked. from/to are epoch milliseconds; a bracket shorter than 5 minutes or longer than 7 days (10080 minutes), with a start at or after its end, or ending more than 60 seconds in the future is rejected, never clamped.",
                state.clone(),
                tool_failure_detail,
            )
            .with_parameters_schema::<TraceArgs>()
            .with_read_only(true)
            .with_concurrency_safe(true),
        ),
        Arc::new(
            StatefulTool::new(
                "list_instances",
                "List doggy-dns instances with online state, version, last seen and whether their MCP endpoint is reachable.",
                state.clone(),
                tool_list_instances,
            )
            .with_parameters_schema::<EmptyArgs>()
            .with_read_only(true)
            .with_concurrency_safe(true),
        ),
        Arc::new(
            StatefulTool::new(
                "get_instance_detail",
                "Return one instance's pid, status, uptime, protocols, plugins, redacted TOML config and live runtime signals (Nacos cache/push freshness, XDP fast path state). Pass the same from/to or windowMinutes the operator is looking at. from/to are epoch milliseconds; a bracket shorter than 5 minutes or longer than 7 days (10080 minutes), with a start at or after its end, or ending more than 60 seconds in the future is rejected, never clamped.",
                state.clone(),
                tool_instance_detail,
            )
            .with_parameters_schema::<InstanceArgs>()
            .with_read_only(true)
            .with_concurrency_safe(true),
        ),
    ];
    // A console without a control handle must not advertise a write the
    // service will refuse; the prompt keys off the tool's absence.
    if state.service.control_enabled() {
        tools.push(Arc::new(
            StatefulTool::new(
                "set_instance_log_level",
                "Change one doggy-dns instance's runtime log filters. Call only when the operator explicitly asks to change logging; read the current filters with get_instance_detail first, and restate the directives you are applying. instanceId must be the exact id reported by list_instances or get_instance_detail (for example \"host-pid\"), not the host. Pass exactly one of directives (EnvFilter-style, e.g. \"doggy_dns_nacos=debug,hickory_proto=info\") or reset=true (restore the startup filters). The change is non-destructive, idempotent and does not persist across a restart; it affects both stdout and OTLP logs.",
                state.clone(),
                tool_set_instance_log_level,
            )
            .with_parameters_schema::<InstanceLogLevelArgs>()
            .with_read_only(false)
            .with_concurrency_safe(false),
        ));
        tools.push(Arc::new(
            StatefulTool::new(
                "flush_instance_cache",
                "Purge one doggy-dns instance's DNS response caches (XDP entries and forward/native resolver caches). Call only when the operator explicitly asks to flush or refresh cached answers. instanceId must be the exact id reported by list_instances or get_instance_detail (for example \"host-pid\"), not the host. Pass exactly one of names or all, never both, never neither: names lists the zones to purge; all=true purges every entry in every layer. strategy=clear (default) drops entries; strategy=refresh re-resolves every (name, type) through the server so fresh answers are cached, and therefore requires names; refresh leaves a name's old entry in place when re-resolution fails, and each name's resolution comes back in `refreshed` with its `status` (NOERROR, NODATA, NXDOMAIN, SERVFAIL, ...), an `answers` count and the `records` (data + ttl) it resolved to. record_types defaults to A, AAAA and is only valid with names. The answer reports xdp.entriesRemoved (null when the xdp layer did not run), the flushed resolver labels and the refreshed rows; restate those numbers and statuses, do not claim the cache is empty beyond what they show.",
                state.clone(),
                tool_flush_instance_cache,
            )
            .with_parameters_schema::<InstanceCacheFlushArgs>()
            .with_read_only(false)
            .with_concurrency_safe(false),
        ));
        tools.push(Arc::new(
            StatefulTool::new(
                "set_instance_acl",
                "Replace or restore one doggy-dns instance's runtime DNS access-control policy. Call only when the operator explicitly asks to change who may query the instance; read the current policy from get_instance_detail's runtime.acl first, and restate the policy you are applying. instanceId must be the exact id reported by list_instances or get_instance_detail (for example \"host-pid\"), not the host. Pass exactly one of policy or reset=true. policy replaces the whole policy: enabled toggles enforcement, default (allow|deny) is the verdict for clients neither list names, allow and deny are CIDR blocks (deny wins on overlap; a bare address is a /32 or /128), and action picks refuse (answer REFUSED) or drop (send nothing). A disabled policy serves everyone. The change is atomic, applies to the next query, is idempotent, does not survive a restart and does not modify the configuration file. The answer reports the effective policy and the process-lifetime denied/dropped counters; restate those, do not claim more than they show.",
                state.clone(),
                tool_set_instance_acl,
            )
            .with_parameters_schema::<InstanceAclArgs>()
            .with_read_only(false)
            .with_concurrency_safe(false),
        ));
    }
    tools
}

async fn tool_get_overview(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    get_overview(&state.service, args).await.map_err(to_adk)
}

async fn tool_list_failures(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    list_failures(&state.service, args).await.map_err(to_adk)
}

async fn tool_failure_detail(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    get_failure_detail(&state.service, args)
        .await
        .map_err(to_adk)
}

async fn tool_list_instances(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    _args: Value,
) -> Result<Value, AdkError> {
    list_instances(&state.service).await.map_err(to_adk)
}

async fn tool_instance_detail(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    get_instance_detail(&state.service, args)
        .await
        .map_err(to_adk)
}

async fn tool_set_instance_log_level(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    set_instance_log_level(&state.service, args)
        .await
        .map_err(to_adk)
}

async fn tool_flush_instance_cache(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    flush_instance_cache(&state.service, args)
        .await
        .map_err(to_adk)
}

async fn tool_set_instance_acl(
    state: Arc<ConsoleTools>,
    _ctx: Arc<dyn ToolContext>,
    args: Value,
) -> Result<Value, AdkError> {
    let args = parse(args)?;
    set_instance_acl(&state.service, args).await.map_err(to_adk)
}

fn parse<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, AdkError> {
    serde_json::from_value(args)
        .map_err(|error| AdkError::tool(format!("invalid arguments: {error}")))
}

fn to_adk(error: DataError) -> AdkError {
    match error {
        DataError::Invalid(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::InvalidInput,
            TOOL_INVALID_ARGUMENTS_CODE,
            message,
        ),
        DataError::NotFound(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::NotFound,
            "tool.not_found",
            message,
        ),
        DataError::NotConfigured(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::Unavailable,
            "tool.not_configured",
            message,
        ),
        DataError::Control(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::Unavailable,
            "tool.control_failed",
            message,
        ),
        DataError::Upstream(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::Unavailable,
            "tool.upstream",
            message,
        ),
        DataError::RateLimited(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::RateLimited,
            "tool.rate_limited",
            message,
        ),
        DataError::Internal(message) => AdkError::new(
            ErrorComponent::Tool,
            ErrorCategory::Internal,
            "tool.internal",
            message,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adk_rust::{ErrorCategory, TOOL_INVALID_ARGUMENTS_CODE};

    #[test]
    fn invalid_errors_are_model_actionable_arguments_errors() {
        let error = to_adk(DataError::Invalid("bad directives".to_string()));
        assert_eq!(error.category, ErrorCategory::InvalidInput);
        assert_eq!(error.code, TOOL_INVALID_ARGUMENTS_CODE);
        assert_eq!(error.message, "bad directives");
    }

    #[test]
    fn not_found_is_a_rejection_with_its_message() {
        let error = to_adk(DataError::NotFound("instance missing".to_string()));
        assert_eq!(error.category, ErrorCategory::NotFound);
        assert_eq!(error.code, "tool.not_found");
        assert_eq!(error.message, "instance missing");
    }

    #[test]
    fn control_failures_are_unavailable() {
        let error = to_adk(DataError::Control("instance down".to_string()));
        assert_eq!(error.category, ErrorCategory::Unavailable);
        assert_eq!(error.code, "tool.control_failed");
        assert_eq!(error.message, "instance down");
    }
}
