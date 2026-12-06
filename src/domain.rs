use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub minutes: u32,
}

impl Window {
    pub fn new(minutes: u32) -> Self {
        Self {
            minutes: minutes.clamp(5, 1440),
        }
    }
}

impl Default for Window {
    fn default() -> Self {
        Self::new(60)
    }
}

pub const MIN_RANGE_MINUTES: u32 = 5;
/// The investigation chain may look back a full week; a bracket outside
/// `MIN_RANGE_MINUTES..=MAX_RANGE_MINUTES` is refused, never clamped. The
/// 1440-minute [`Window::new`] clamp guards no endpoint any more: the only
/// call site left in the crate is the internal discovery window in
/// `src/datasource/instances.rs`, which no request parameter can reach.
pub const MAX_RANGE_MINUTES: u32 = 7 * 1440;
/// The trend chart stays readable at about this many points; the bucket width
/// is derived from it, never tuned per query.
pub const MAX_SERIES_POINTS: u32 = 168;
/// The narrowest rate window a trend query uses.
pub const MIN_RATE_WINDOW_MINUTES: u32 = 5;
/// The widest bucket: seven days at one point per hour.
pub const MAX_BUCKET_MINUTES: u32 = 60;
/// Clock skew between the console and the browser, in milliseconds.
pub const FUTURE_TOLERANCE_MS: i64 = 60_000;
pub const DEFAULT_WINDOW_MINUTES: u32 = 60;

/// An absolute `[start, end]` bracket in epoch milliseconds.
///
/// `Default` is the deliberately inert `0..0`: legacy `filter_json` blobs stored
/// before the range was introduced decode into it, and nothing reads the range
/// off the evidence echo any more (see the fingerprint decoupling).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl Range {
    pub fn new(start_ms: i64, end_ms: i64) -> Self {
        Self { start_ms, end_ms }
    }

    /// Expand a relative window into `[now - minutes, now]`.
    pub fn from_window(window: Window, now_ms: i64) -> Self {
        let span = i64::from(window.minutes) * 60_000;
        Self::new(now_ms - span, now_ms)
    }

    /// Apply the precedence rule: an explicit `from`/`to` pair wins, otherwise
    /// `windowMinutes` (default 60) is measured backwards from `to` (default
    /// `now`). A lone `from` or lone `to` still participates, which is why the
    /// fallback anchors on the resolved `end`.
    pub fn resolve(
        from: Option<i64>,
        to: Option<i64>,
        window_minutes: Option<u32>,
        now_ms: i64,
    ) -> Result<Self, String> {
        let end_ms = to.unwrap_or(now_ms);
        let minutes = i64::from(window_minutes.unwrap_or(DEFAULT_WINDOW_MINUTES));
        // `saturating_sub` keeps a hostile `to = i64::MIN` inside `checked`'s
        // rejection path instead of panicking in a debug build.
        let start_ms = from.unwrap_or(end_ms.saturating_sub(minutes * 60_000));
        Self::checked(start_ms, end_ms, now_ms)
    }

    /// The three rejection rules plus the future tolerance, and nothing else.
    pub fn checked(start_ms: i64, end_ms: i64, now_ms: i64) -> Result<Self, String> {
        if start_ms >= end_ms {
            return Err("range start must be before range end".to_owned());
        }
        if end_ms > now_ms.saturating_add(FUTURE_TOLERANCE_MS) {
            return Err("range end is too far in the future".to_owned());
        }
        let span_ms = end_ms.saturating_sub(start_ms);
        if span_ms < i64::from(MIN_RANGE_MINUTES) * 60_000 {
            return Err(format!(
                "range is shorter than the {MIN_RANGE_MINUTES}-minute floor"
            ));
        }
        if span_ms > i64::from(MAX_RANGE_MINUTES) * 60_000 {
            return Err(format!(
                "range is longer than the {MAX_RANGE_MINUTES}-minute ceiling"
            ));
        }
        Ok(Self::new(start_ms, end_ms))
    }

    /// Whole minutes covered by the bracket, rounded up so a sub-minute sliver
    /// still gets its own bucket instead of a zero-width one. Saturating
    /// throughout: a `Range` that never went through `checked` can carry
    /// `i64::MIN..i64::MAX`, and a hostile bracket must clamp to `u32::MAX`
    /// instead of panicking (dev) or truncating (release) to a nonsense span.
    pub fn span_minutes(&self) -> u32 {
        let span_ms = self.end_ms.saturating_sub(self.start_ms).max(0);
        let minutes = span_ms.saturating_add(59_999) / 60_000;
        u32::try_from(minutes).unwrap_or(u32::MAX).max(1)
    }

    /// Bucket width the trend and p95 queries share (spec D15). A one-hour
    /// bracket gets `1`, so the default chart keeps the 60-second step it has
    /// always used.
    pub fn bucket_minutes(&self) -> u32 {
        self.span_minutes()
            .div_ceil(MAX_SERIES_POINTS)
            .clamp(1, MAX_BUCKET_MINUTES)
    }

    /// Rate window for the trend and p95 queries: never narrower than five
    /// minutes, which is what keeps the default one-hour curve byte-identical
    /// to the pre-bracket version.
    pub fn rate_window_minutes(&self) -> u32 {
        self.bucket_minutes().max(MIN_RATE_WINDOW_MINUTES)
    }

    /// Range-query step, in seconds, that tiles the bracket into buckets.
    pub fn step_seconds(&self) -> u64 {
        u64::from(self.bucket_minutes()) * 60
    }

    /// Range-query step, in seconds, for a single sample covering the bracket.
    /// Totals use this so a seven-day chart does not replay the same
    /// `increase` window ten thousand times.
    pub fn whole_step_seconds(&self) -> u64 {
        u64::from(self.span_minutes()) * 60
    }

    /// Bracket start that makes the whole-span totals query evaluate its LAST
    /// sample exactly at `end_ms`. A `query_range` steps forward from `start`, so
    /// passing the real (possibly sub-minute) start would leave one sample at
    /// `start` — a window covering the period BEFORE the bracket.
    pub fn whole_window_start_ms(&self) -> i64 {
        self.end_ms
            .saturating_sub(i64::from(self.span_minutes()) * 60_000)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SeriesPoint {
    pub ts: i64,
    pub queries: u64,
    pub failures: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub window_minutes: u32,
    pub instances_online: u32,
    pub instances_total: u32,
    pub queries: u64,
    pub failures: u64,
    pub success_rate: Option<f64>,
    pub p95_latency_ms: Option<f64>,
    pub series: Vec<SeriesPoint>,
}

impl Overview {
    pub fn success_rate(queries: u64, failures: u64) -> Option<f64> {
        if queries == 0 {
            return None;
        }
        let rate = (1.0 - failures as f64 / queries as f64).clamp(0.0, 1.0);
        Some((rate * 1_000_000.0).round() / 1_000_000.0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FailureFilter {
    /// The absolute bracket the investigation chain queries. `#[serde(default)]`
    /// keeps rows written before this field existed decodable.
    #[serde(default)]
    pub range: Range,
    pub domain: Option<String>,
    pub response_code: Option<String>,
    /// Case-insensitive equality against the telemetry `host_name` column.
    pub instance: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FailureGroup {
    pub key: String,
    pub trace_id: Option<String>,
    pub query: String,
    pub qtype: String,
    pub instance: Option<String>,
    pub authority: Option<String>,
    pub response_code: String,
    pub error: Option<String>,
    pub count: u64,
    pub first_seen: i64,
    pub last_seen: i64,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LogRecord {
    pub ts: i64,
    pub severity: String,
    pub message: String,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
    pub fields: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SpanRecord {
    pub span_id: String,
    pub name: String,
    pub duration_ms: Option<f64>,
    pub status: String,
    pub attributes: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FailureDetail {
    pub group: FailureGroup,
    pub logs: Vec<LogRecord>,
    pub spans: Vec<SpanRecord>,
    /// True when the span lookup failed. The detail remains usable: logs and
    /// instance evidence are still valid, but spans must not be read as absent.
    #[serde(default)]
    pub spans_unavailable: bool,
}

/// How a telemetry identity was matched to a seen instance, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchQuality {
    Exact,
    HostIp,
    Host,
    None,
}

/// Instance identity carried by failure telemetry rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_instance_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
}

/// A seen instance matched to a telemetry identity. `detail` carries the
/// telemetry identity even when the probe failed; `reachable` says whether
/// config/runtime/plugin evidence was actually collected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchedInstance {
    pub quality: MatchQuality,
    pub reachable: bool,
    pub detail: InstanceDetail,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricCounts {
    pub queries: u64,
    pub failures: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowMetrics {
    /// Per-host counts; absent when the host is unknown or has no series.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<MetricCounts>,
    pub global: MetricCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub id: String,
    pub host: String,
    pub version: Option<String>,
    pub online: bool,
    pub last_seen: i64,
    pub mcp_reachable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SeenInstance {
    pub id: String,
    pub host: String,
    pub last_seen: i64,
    /// MCP endpoint joined from the node's published address and control port
    /// (`doggy_dns.ip_addr`/`doggy_dns.control.port`). `None` for older nodes
    /// or when the listener was not exported.
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub order: usize,
    pub kind: String,
    pub enabled: bool,
    pub details: Value,
}

/// The log filter directives in force on each output; `None` means that output
/// is disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLevelState {
    pub stdout: Option<String>,
    pub otlp: Option<String>,
}

/// One `set_log_level` request: replace the directives, or restore the startup
/// filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogLevelChange {
    Set(String),
    Reset,
}

impl LogLevelChange {
    /// Interprets the wire shape shared by the HTTP body and the Copilot tool:
    /// exactly one of `directives` and `reset = true`.
    pub fn from_parts(directives: Option<String>, reset: Option<bool>) -> Result<Self, String> {
        match (directives, reset.unwrap_or(false)) {
            (Some(_), true) => Err("pass either directives or reset, not both".to_string()),
            (None, false) => Err("pass directives or reset".to_string()),
            (Some(directives), false) => {
                let directives = directives.trim();
                if directives.is_empty() {
                    Err("directives must not be empty".to_string())
                } else {
                    Ok(Self::Set(directives.to_string()))
                }
            }
            (None, true) => Ok(Self::Reset),
        }
    }
}

/// Which layers the instance's `flush_cache` tool touches: `clear` drops
/// entries; `refresh` also re-resolves each (name, type) through the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlushStrategy {
    #[default]
    Clear,
    Refresh,
}

/// One validated `flush_cache` request: purge everything, or purge the named
/// zones. The shape mirrors what the control plane honours, so an
/// unsupported combination never reaches the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheFlush {
    All,
    Names {
        names: Vec<String>,
        /// `None` leaves the record-type default to the instance.
        record_types: Option<Vec<String>>,
        strategy: FlushStrategy,
    },
}

impl CacheFlush {
    /// Interprets the wire shape shared by the HTTP body and the Copilot
    /// tool. The instance stays authoritative for name and type syntax; this
    /// only rejects shapes the control plane cannot honour.
    pub fn from_parts(
        names: Option<Vec<String>>,
        all: Option<bool>,
        record_types: Option<Vec<String>>,
        strategy: Option<FlushStrategy>,
    ) -> Result<Self, String> {
        let strategy = strategy.unwrap_or_default();
        match (names, all.unwrap_or(false)) {
            (Some(_), true) => Err("pass either names or all, not both".to_string()),
            (None, false) => Err("pass names or all".to_string()),
            (None, true) => {
                if strategy == FlushStrategy::Refresh {
                    return Err("strategy refresh requires names".to_string());
                }
                if record_types.is_some() {
                    return Err("record_types cannot be combined with all".to_string());
                }
                Ok(Self::All)
            }
            (Some(names), false) => {
                if names.is_empty() {
                    return Err("names must not be empty".to_string());
                }
                if record_types.as_ref().is_some_and(Vec::is_empty) {
                    return Err("record_types must not be empty".to_string());
                }
                Ok(Self::Names {
                    names,
                    record_types,
                    strategy,
                })
            }
        }
    }
}

/// The XDP layer's share of a flush: how many kernel entries it deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XdpPurge {
    pub entries_removed: u64,
}

/// One answer record a refresh resolution produced, RDATA in text form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnswerRecord {
    /// Record owner, FQDN-normalized.
    pub name: String,
    pub record_type: String,
    pub ttl: u32,
    /// An address, a target name, ... in its textual form.
    pub data: String,
}

/// One refreshed (name, type) pair and what its re-resolution produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshedName {
    pub name: String,
    pub record_type: String,
    /// `NOERROR`, `NODATA` (NOERROR with no answers), `NXDOMAIN`, `SERVFAIL`,
    /// or another RFC mnemonic.
    pub status: String,
    pub answers: u16,
    pub records: Vec<AnswerRecord>,
}

/// What one `flush_cache` call did, per layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheFlushResult {
    pub strategy: FlushStrategy,
    pub record_types: Vec<String>,
    /// `None` when the XDP layer did not run (disabled, or refresh strategy).
    pub xdp: Option<XdpPurge>,
    pub resolvers: Vec<String>,
    pub refreshed: Vec<RefreshedName>,
}

/// Verdict for a client the ACL's allow and deny lists do not name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AclDefault {
    Allow,
    #[default]
    Deny,
}

/// What the instance does with a query its ACL refuses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AclAction {
    /// Answer `REFUSED`.
    #[default]
    Refuse,
    /// Drop the query without a response.
    Drop,
}

/// Whole policy the instance's `set_acl` tool replaces in one step: `deny` wins
/// over `allow`, both lists are CIDR blocks, and a disabled policy serves
/// everyone. Every field defaults like the instance's wire type, so a partial
/// object is a valid replacement; `deny_unknown_fields` keeps a misspelled key
/// from silently applying a weaker policy than the caller asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
// No rename: the object is forwarded verbatim to the instance, whose wire
// spelling is snake_case.
#[serde(default, deny_unknown_fields)]
pub struct AclPolicy {
    pub enabled: bool,
    pub default: AclDefault,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub action: AclAction,
}

/// The policy in force plus the counters it has produced since startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AclState {
    pub policy: AclPolicy,
    pub denied: u64,
    pub dropped: u64,
}

/// One `set_acl` request: replace the whole policy, or restore the startup one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AclChange {
    Set(AclPolicy),
    Reset,
}

impl AclChange {
    /// Interprets the wire shape shared by the HTTP body and the Copilot tool:
    /// exactly one of `policy` and `reset = true`. The instance stays
    /// authoritative for CIDR syntax, as it does for flush names and types.
    pub fn from_parts(policy: Option<AclPolicy>, reset: Option<bool>) -> Result<Self, String> {
        match (policy, reset.unwrap_or(false)) {
            (Some(_), true) => Err("pass either policy or reset, not both".to_string()),
            (None, false) => Err("pass policy or reset".to_string()),
            (Some(policy), false) => Ok(Self::Set(policy)),
            (None, true) => Ok(Self::Reset),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceDetail {
    pub instance: Instance,
    pub pid: Option<u32>,
    pub status: Option<String>,
    pub uptime_seconds: Option<u64>,
    pub started_at: Option<String>,
    pub listen_addr: Option<String>,
    pub protocols: Vec<String>,
    pub plugins: Vec<PluginInfo>,
    pub config_toml: Option<String>,
    pub redacted_keys: Vec<String>,
    /// Raw `get_runtime_status` payload (`{"signals": {...}}`); absent when
    /// the instance's MCP build predates the tool or the call failed.
    pub runtime: Option<Value>,
    /// Failure rows attributed to this host inside the bracket the caller
    /// asked for. `None` when the telemetry source cannot count them — the
    /// drawer shows an em dash rather than a fabricated zero.
    pub failure_count: Option<u64>,
}

/// The `instance` filter as the telemetry layer means it: a trimmed host label,
/// or none. `?instance=` and `?instance=%20` must mean "no host filter", never
/// "only the rows that have no host".
pub fn host_filter(value: Option<String>) -> Option<String> {
    value
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty())
}

impl FailureFilter {
    pub fn new(range: Range) -> Self {
        Self {
            range,
            domain: None,
            response_code: None,
            instance: None,
            limit: 50,
        }
    }
}

impl Default for FailureFilter {
    fn default() -> Self {
        Self::new(Range::default())
    }
}
