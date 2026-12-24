use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::datasource::{Clock, InstanceControl, InstanceSource, TelemetrySource};
use crate::domain::{
    AclAction, AclChange, AclDefault, AclPolicy, AclState, AnswerRecord, CacheFlush,
    CacheFlushResult, ExplainAcl, ExplainAclAction, ExplainDecision, ExplainQuery,
    ExplainQueryEcho, ExplainResolution, ExplainResult, ExplainRoute, ExplainXdp, FailureDetail,
    FailureFilter, FailureGroup, FlushStrategy, Instance, InstanceDetail, LogLevelChange,
    LogLevelState, LogRecord, MetricCounts, Overview, PluginInfo, Range, RefreshedName,
    ReloadOutcome, ReloadRequest, RrlChange, RrlPolicy, RrlState, SeenInstance, SeriesPoint,
    SpanRecord, Window, WindowMetrics, XdpPurge,
};
use crate::error::DataError;

pub struct FixtureSource {
    clock: Arc<dyn Clock>,
    started_at_ms: i64,
    log_level: Mutex<BTreeMap<String, LogLevelState>>,
    cache_entries: Mutex<BTreeMap<String, u64>>,
    acl: Mutex<BTreeMap<String, AclState>>,
    rrl: Mutex<BTreeMap<String, RrlState>>,
    reload: Mutex<BTreeMap<String, FixtureReload>>,
}

#[derive(Debug, Clone)]
struct FixtureReload {
    generation: u64,
    last_result: String,
    last_applied: Option<u64>,
    overrides: Vec<String>,
}

/// Entries each demo instance starts with; a flush drains them like the real
/// cache would, within the process lifetime.
const FIXTURE_CACHE_ENTRIES: u64 = 12;

/// The record types the instance default set uses; the fixture mirrors the
/// control plane's documented default so demo answers read realistically.
const FIXTURE_FLUSH_RECORD_TYPES: [&str; 2] = ["A", "AAAA"];

impl FixtureSource {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let started_at_ms = clock.now_ms();
        Self {
            clock,
            started_at_ms,
            log_level: Mutex::new(BTreeMap::new()),
            cache_entries: Mutex::new(BTreeMap::new()),
            acl: Mutex::new(BTreeMap::new()),
            rrl: Mutex::new(BTreeMap::new()),
            reload: Mutex::new(BTreeMap::new()),
        }
    }

    fn acl_state(&self, id: &str) -> AclState {
        self.acl
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(default_acl_state)
    }

    fn rrl_state(&self, id: &str) -> RrlState {
        self.rrl
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(default_rrl_state)
    }

    fn default_reload(&self) -> FixtureReload {
        FixtureReload {
            generation: 1,
            last_result: "applied".to_string(),
            // Like the instance, `lastApplied` is epoch seconds fixed at
            // startup, not recomputed on every read.
            last_applied: Some(u64::try_from(self.started_at_ms / 1000).unwrap_or(0)),
            overrides: Vec::new(),
        }
    }

    fn reload_state(&self, id: &str) -> FixtureReload {
        let fallback = self.default_reload();
        let mut states = self.reload.lock().unwrap();
        states.entry(id.to_string()).or_insert(fallback).clone()
    }

    /// Mirrors the instance: a runtime ACL/RRL/log override shows up under
    /// `overrides`, and toggling it advances the reload generation.
    fn set_override(&self, id: &str, field: &str, active: bool) {
        let fallback = self.default_reload();
        let mut states = self.reload.lock().unwrap();
        let entry = states.entry(id.to_string()).or_insert(fallback);
        let present = entry.overrides.iter().any(|name| name == field);
        if present != active {
            if active {
                entry.overrides.push(field.to_string());
                entry.overrides.sort();
            } else {
                entry.overrides.retain(|name| name != field);
            }
            entry.generation += 1;
        }
    }

    fn reload_payload(&self, id: &str) -> Value {
        let state = self.reload_state(id);
        json!({
            "source": "local",
            "loadedFrom": "file",
            "generation": state.generation,
            "lastResult": state.last_result,
            "lastRemoteSuccess": null,
            "lastApplied": state.last_applied,
            "inProgress": false,
            "persisted": true,
            "kernelPending": false,
            "overrides": state.overrides,
            "lastError": null
        })
    }

    /// Resolve an exact instance id for a runtime write; like the real control
    /// path, a host alias is never a write target.
    async fn exact_instance(&self, id: &str) -> Result<Instance, DataError> {
        self.list()
            .await?
            .into_iter()
            .find(|instance| instance.id == id)
            .ok_or_else(|| DataError::NotFound(format!("instance {id}")))
    }

    fn log_state(&self, id: &str) -> LogLevelState {
        self.log_level
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(default_log_level)
    }

    /// Eight rows spread from 10 minutes to 8 days across three hosts plus one
    /// host-less row, so "1h" and "7d" answers genuinely differ (D10). Ages are
    /// relative to the fixture clock: `first_seen = now - (age + 10) minutes`,
    /// `last_seen = now - age`; the ten-minute span keeps each group a window,
    /// not a point.
    fn groups(&self) -> Vec<FailureGroup> {
        let now = self.clock.now_ms();
        let rows = [
            (
                "4bf92f3577b34da6",
                "user-service.DEFAULT_GROUP.public.nacos.local.",
                "SERVFAIL",
                "upstream timed out",
                12usize,
                Some("dns-node-1"),
                "nacos[nacos.local]",
                15i64,
            ),
            (
                "5cf92f3577b34da7",
                "payment-service.DEFAULT_GROUP.public.nacos.local.",
                "SERVFAIL",
                "upstream connection refused",
                7,
                Some("dns-node-2"),
                "forward[8.8.8.8:53]",
                180,
            ),
            (
                "6df92f3577b34da8",
                "missing.example.com.",
                "NXDOMAIN",
                "no authority handled query",
                31,
                Some("dns-node-1"),
                "none",
                45,
            ),
            (
                "7ef92f3577b34da9",
                "api.internal.",
                "REFUSED",
                "query refused by policy",
                3,
                Some("dns-node-3"),
                "native",
                3 * 1440,
            ),
            (
                "8ff92f3577b34da0",
                "slow.example.com.",
                "SERVFAIL",
                "upstream timeout after 5s",
                2,
                Some("dns-node-2"),
                "forward[1.1.1.1:53]",
                10,
            ),
            (
                "9af92f3577b34db1",
                "batch.internal.",
                "SERVFAIL",
                "upstream reset",
                4,
                Some("dns-node-2"),
                "forward[9.9.9.9:53]",
                6 * 1440,
            ),
            (
                "a0f92f3577b34db2",
                "old.internal.",
                "SERVFAIL",
                "upstream timed out",
                9,
                Some("dns-node-1"),
                "nacos[nacos.local]",
                8 * 1440,
            ),
            (
                "b1f92f3577b34db3",
                "unlabeled.example.com.",
                "SERVFAIL",
                "upstream timed out",
                5,
                None,
                "forward[8.8.8.8:53]",
                20,
            ),
        ];

        rows.into_iter()
            .map(
                |(trace, query, code, error, count, instance, authority, age_minutes)| {
                    FailureGroup {
                        key: format!("trace:{trace}"),
                        trace_id: Some(trace.to_string()),
                        query: query.to_string(),
                        qtype: "A".to_string(),
                        instance: instance.map(str::to_string),
                        authority: Some(authority.to_string()),
                        response_code: code.to_string(),
                        error: Some(error.to_string()),
                        count: count as u64,
                        first_seen: now - (age_minutes + 10) * 60_000,
                        last_seen: now - age_minutes * 60_000,
                        duration_ms: if code == "SERVFAIL" {
                            Some(5012)
                        } else {
                            Some(2)
                        },
                    }
                },
            )
            .collect()
    }

    /// Demo-side stand-in for the OpenObserve WHERE clause: overlap on the bracket,
    /// substring on the domain, equality on the response code, host equality on the
    /// instance. An unlabeled group is never reachable by the host filter.
    fn matches(&self, group: &FailureGroup, filter: &FailureFilter) -> bool {
        if group.response_code.eq_ignore_ascii_case("NXDOMAIN") {
            return false;
        }
        if group.last_seen < filter.range.start_ms || group.first_seen > filter.range.end_ms {
            return false;
        }
        if let Some(domain) = &filter.domain
            && !group
                .query
                .to_ascii_lowercase()
                .contains(&domain.to_ascii_lowercase())
        {
            return false;
        }
        if let Some(code) = &filter.response_code
            && !group.response_code.eq_ignore_ascii_case(code)
        {
            return false;
        }
        if let Some(instance) = &filter.instance {
            let Some(host) = &group.instance else {
                return false;
            };
            if !host.eq_ignore_ascii_case(instance) {
                return false;
            }
        }
        true
    }
}

#[async_trait]
impl TelemetrySource for FixtureSource {
    /// Demo trend: the bracket tiled by its own bucket width, so a 1-hour view
    /// still gets 60 points and a week gets ~168. The load formula is the one
    /// this fixture has always used; only the sampling grid follows the range.
    async fn overview(&self, range: Range) -> Result<Overview, DataError> {
        let bucket_ms = i64::from(range.bucket_minutes()) * 60_000;
        let mut series = Vec::new();
        let mut ts = range.end_ms;
        while ts > range.start_ms {
            series.push(SeriesPoint {
                ts,
                queries: 4_800 + (series.len() as u64 * 137 % 1_600),
                failures: 8 + (series.len() as u64 * 7 % 31),
            });
            ts = ts.saturating_sub(bucket_ms);
        }
        series.reverse();
        let queries = series.iter().map(|point| point.queries).sum();
        let failures = series.iter().map(|point| point.failures).sum();
        Ok(Overview {
            window_minutes: range.span_minutes(),
            instances_online: 0,
            instances_total: 0,
            queries,
            failures,
            success_rate: Overview::success_rate(queries, failures),
            p95_latency_ms: Some(12.4),
            series,
        })
    }

    async fn failures(&self, filter: FailureFilter) -> Result<Vec<FailureGroup>, DataError> {
        let mut groups = self.groups();
        groups.retain(|group| self.matches(group, &filter));
        groups.sort_by(|left, right| {
            right
                .count
                .cmp(&left.count)
                .then_with(|| right.last_seen.cmp(&left.last_seen))
        });
        groups.truncate(filter.limit.clamp(1, 200));
        Ok(groups)
    }

    async fn failure_detail(
        &self,
        trace_id: &str,
        filter: FailureFilter,
    ) -> Result<FailureDetail, DataError> {
        let group = self
            .groups()
            .into_iter()
            .find(|group| {
                group.trace_id.as_deref() == Some(trace_id) && self.matches(group, &filter)
            })
            .ok_or_else(|| DataError::NotFound(format!("failure trace {trace_id}")))?;
        let logs = vec![LogRecord {
            // Inside the group's own `[first_seen, last_seen]` window: the
            // drawer's log row must not sit in the future relative to
            // `last_seen`, and it must move with rows that spread across days.
            ts: group.first_seen + 5 * 60_000,
            severity: "ERROR".to_string(),
            message: group
                .error
                .clone()
                .unwrap_or_else(|| "query failed".to_string()),
            trace_id: Some(trace_id.to_string()),
            span_id: Some("00f067aa0ba902b7".to_string()),
            fields: json!({
                "query": group.query,
                "qtype": group.qtype,
                "authority": group.authority,
                // Real telemetry carries the process identity on the failure
                // row; the demo path must exercise the same extraction.
                "host_name": group.instance,
                "service_instance_id": group.instance,
                "doggy_dns_ip_addr": "127.0.0.1",
                "doggy_dns_control_port": "19090",
            }),
        }];
        let spans = vec![SpanRecord {
            span_id: "00f067aa0ba902b7".to_string(),
            name: "dns.error".to_string(),
            duration_ms: Some(5012.0),
            status: "ERROR".to_string(),
            attributes: json!({
                "error.message": group.error,
                "dns.question.name": group.query,
            }),
        }];
        Ok(FailureDetail {
            group,
            logs,
            spans,
            spans_unavailable: false,
        })
    }

    async fn unlabeled_failures(&self, filter: FailureFilter) -> Result<u64, DataError> {
        let unlabeled = self
            .groups()
            .into_iter()
            .filter(|group| group.instance.is_none())
            .filter(|group| {
                // Same scope as the list, minus the host equality that cannot match.
                let mut scope = filter.clone();
                scope.instance = None;
                self.matches(group, &scope)
            })
            .map(|group| group.count)
            .sum::<u64>();
        Ok(unlabeled)
    }

    /// The demo side of the detail's number: the same rows the list would show
    /// for this host, summed without the group cap the list applies.
    async fn instance_failure_count(&self, filter: FailureFilter) -> Result<u64, DataError> {
        let count = self
            .groups()
            .into_iter()
            .filter(|group| self.matches(group, &filter))
            .map(|group| group.count)
            .sum::<u64>();
        Ok(count)
    }

    async fn seen_instances(&self, _window: Window) -> Result<Vec<SeenInstance>, DataError> {
        let now = self.clock.now_ms();
        Ok(vec![
            SeenInstance {
                id: "dns-node-1".to_string(),
                host: "dns-node-1".to_string(),
                last_seen: now,
                endpoint: None,
            },
            SeenInstance {
                id: "dns-node-2".to_string(),
                host: "dns-node-2".to_string(),
                last_seen: now - 30_000,
                endpoint: None,
            },
            SeenInstance {
                id: "dns-node-3".to_string(),
                host: "dns-node-3".to_string(),
                last_seen: now - 4 * 60 * 1000,
                endpoint: None,
            },
        ])
    }

    async fn failure_metrics(
        &self,
        host: Option<&str>,
        _start_ms: u64,
        _end_ms: u64,
    ) -> Result<WindowMetrics, DataError> {
        Ok(WindowMetrics {
            host: host.map(|_| MetricCounts {
                queries: 120,
                failures: 12,
            }),
            global: MetricCounts {
                queries: 4800,
                failures: 421,
            },
        })
    }
}

#[async_trait]
impl InstanceSource for FixtureSource {
    async fn list(&self) -> Result<Vec<Instance>, DataError> {
        let now = self.clock.now_ms();
        Ok(vec![
            instance("dns-node-1", true, true, now, "0.1.0"),
            instance("dns-node-2", true, true, now - 30_000, "0.1.0"),
            instance("dns-node-3", true, false, now - 4 * 60 * 1000, "0.0.9"),
            instance(
                "dns-node-4",
                false,
                false,
                now - 3 * 60 * 60 * 1000,
                "0.0.8",
            ),
        ])
    }

    async fn detail(&self, id: &str) -> Result<InstanceDetail, DataError> {
        let instance = self
            .list()
            .await?
            .into_iter()
            .find(|instance| instance.id == id || instance.host == id)
            .ok_or_else(|| DataError::NotFound(format!("instance {id}")))?;
        let logs = self.log_state(&instance.id);
        let acl = self.acl_state(&instance.id);
        let rrl = self.rrl_state(&instance.id);
        let reload = self.reload_payload(&instance.id);
        let config_overrides = self.reload_state(&instance.id).overrides;
        Ok(InstanceDetail {
            instance,
            pid: Some(4242),
            status: Some("running".to_string()),
            uptime_seconds: Some(86_400),
            started_at: Some("2026-10-25T09:00:00Z".to_string()),
            listen_addr: Some("0.0.0.0:15353".to_string()),
            protocols: vec!["udp".to_string(), "tcp".to_string()],
            plugins: fixture_plugins(),
            config_toml: Some(
                "[server]\nlisten_addr = \"0.0.0.0\"\nport = 15353\n\n[control]\nenabled = true\nport = 19090\n"
                    .to_string(),
            ),
            redacted_keys: vec!["observability.basic_auth.password".to_string()],
            config_overrides,
            runtime: Some(json!({
                "signals": {
                    "nacos[nacos.local]": {"subscribedServices": 42},
                    "sql[catalog]": {
                        "configured": 1,
                        "loaded": 1,
                        "refreshFailures": 0,
                        "pollAgeSecs": 2,
                        "sourceDown": false,
                        "zones": [{
                            "origin": "example.com.",
                            "serial": 1,
                            "authoritative": true,
                            "mode": "lazy",
                            "epoch": 0,
                            "metadataAgeSecs": 2,
                            "lazy": {
                                "entries": 1,
                                "bytes": 123,
                                "retiredEntries": 0,
                                "retiredBytes": 0,
                                "hits": 0,
                                "misses": 1,
                                "staleHits": 0,
                                "outageStaleHits": 0,
                                "retiredHits": 0,
                                "refreshes": 0,
                                "failures": 0,
                                "rejectedStale": 0,
                                "rejectedInflight": 0,
                                "inFlight": 0
                            }
                        }]
                    },
                    "recursive[recursor]": {
                        "pool": "shared",
                        "workerThreads": null,
                        "primed": true,
                        "lastError": null,
                        "lastSuccessAgeSecs": 12
                    },
                    "config": {
                        "source": "local",
                        "available": true,
                        "lkgActive": false,
                        "rejected": false,
                        "persisted": true
                    },
                    "xdp": {"attached": true}
                },
                "logs": logs,
                "acl": acl,
                "rrl": rrl
            })),
            reload: Some(reload),
            failure_count: None,
        })
    }
}

fn fixture_plugins() -> Vec<PluginInfo> {
    vec![
        PluginInfo {
            order: 0,
            kind: "nacos".to_string(),
            enabled: false,
            details: json!({
                "serverAddr": "127.0.0.1:8848",
                "namespace": "public",
                "group": "DEFAULT_GROUP",
                "zones": ["nacos.local."],
                "nameservers": ["ns1.example.com."],
                "maxTtl": 6,
                "authoritative": true
            }),
        },
        PluginInfo {
            order: 1,
            kind: "native".to_string(),
            enabled: true,
            details: json!({
                "zones": [],
                "cacheSize": 4096,
                "minTtl": 10,
                "maxTtl": 300,
                "authoritative": true
            }),
        },
        PluginInfo {
            order: 2,
            kind: "forward".to_string(),
            enabled: true,
            details: json!({
                "upstream": ["8.8.8.8:53", "1.1.1.1:53"],
                "zones": [],
                "cacheSize": 1024,
                "authoritative": true
            }),
        },
    ]
}

fn instance(
    id: &str,
    online: bool,
    mcp_reachable: bool,
    last_seen: i64,
    version: &str,
) -> Instance {
    Instance {
        id: id.to_string(),
        host: id.to_string(),
        version: Some(version.to_string()),
        online,
        last_seen,
        mcp_reachable,
    }
}

#[async_trait]
impl InstanceControl for FixtureSource {
    async fn set_log_level(
        &self,
        id: &str,
        change: LogLevelChange,
    ) -> Result<LogLevelState, DataError> {
        let instance = self.exact_instance(id).await?;
        let overridden = matches!(change, LogLevelChange::Set(_));
        let next = {
            let mut state = self.log_level.lock().unwrap();
            match change {
                LogLevelChange::Set(directives) => {
                    let next = LogLevelState {
                        stdout: Some(directives.clone()),
                        otlp: Some(directives),
                    };
                    state.insert(instance.id.clone(), next.clone());
                    next
                }
                LogLevelChange::Reset => {
                    state.remove(&instance.id);
                    default_log_level()
                }
            }
        };
        self.set_override(&instance.id, "log_level", overridden);
        Ok(next)
    }

    async fn flush_cache(
        &self,
        id: &str,
        flush: CacheFlush,
    ) -> Result<CacheFlushResult, DataError> {
        let instance = self.exact_instance(id).await?;
        let mut entries = self.cache_entries.lock().unwrap();
        let count = entries
            .entry(instance.id.clone())
            .or_insert(FIXTURE_CACHE_ENTRIES);
        let (strategy, record_types, view, xdp, refreshed) = match flush {
            CacheFlush::All => {
                let removed = std::mem::take(count);
                (
                    FlushStrategy::Clear,
                    Vec::new(),
                    None,
                    Some(XdpPurge {
                        entries_removed: removed,
                    }),
                    Vec::new(),
                )
            }
            CacheFlush::Names {
                names,
                record_types,
                strategy,
                view,
            } => {
                let record_types = record_types.unwrap_or_else(|| {
                    FIXTURE_FLUSH_RECORD_TYPES
                        .iter()
                        .map(ToString::to_string)
                        .collect()
                });
                match strategy {
                    FlushStrategy::Clear => {
                        let wanted = (names.len() * record_types.len()) as u64;
                        let removed = wanted.min(*count);
                        *count -= removed;
                        (
                            FlushStrategy::Clear,
                            record_types,
                            None,
                            Some(XdpPurge {
                                entries_removed: removed,
                            }),
                            Vec::new(),
                        )
                    }
                    FlushStrategy::Refresh => {
                        let refreshed = names
                            .iter()
                            .flat_map(|name| {
                                record_types.iter().map(move |record_type| {
                                    let data = fixture_answer_data(name, record_type);
                                    RefreshedName {
                                        name: name.clone(),
                                        record_type: record_type.clone(),
                                        status: "NOERROR".to_string(),
                                        answers: 1,
                                        records: vec![AnswerRecord {
                                            name: name.clone(),
                                            record_type: record_type.clone(),
                                            ttl: 60,
                                            data,
                                        }],
                                    }
                                })
                            })
                            .collect();
                        // Like the instance, an omitted view resolves through
                        // `default` and the report echoes the view it used.
                        (
                            FlushStrategy::Refresh,
                            record_types,
                            Some(view.clone().unwrap_or_else(|| "default".to_string())),
                            None,
                            refreshed,
                        )
                    }
                }
            }
        };
        Ok(CacheFlushResult {
            strategy,
            record_types,
            view,
            xdp,
            resolvers: vec!["native".to_string()],
            refreshed,
        })
    }

    async fn set_acl(&self, id: &str, change: AclChange) -> Result<AclState, DataError> {
        let instance = self.exact_instance(id).await?;
        let mut states = self.acl.lock().unwrap();
        let current = states
            .get(&instance.id)
            .cloned()
            .unwrap_or_else(default_acl_state);
        // Like the instance, replacing or restoring the policy keeps the
        // process-lifetime counters.
        let overridden = matches!(change, AclChange::Set(_));
        let policy = match change {
            AclChange::Set(policy) => policy,
            AclChange::Reset => default_acl_state().policy,
        };
        let next = AclState {
            policy,
            denied: current.denied,
            dropped: current.dropped,
        };
        states.insert(instance.id.clone(), next.clone());
        drop(states);
        self.set_override(&instance.id, "acl", overridden);
        Ok(next)
    }

    async fn set_rrl(&self, id: &str, change: RrlChange) -> Result<RrlState, DataError> {
        let instance = self.exact_instance(id).await?;
        let mut states = self.rrl.lock().unwrap();
        let current = states
            .get(&instance.id)
            .cloned()
            .unwrap_or_else(default_rrl_state);
        let overridden = matches!(change, RrlChange::Set(_));
        let policy = match change {
            RrlChange::Set(policy) => policy,
            RrlChange::Reset => default_rrl_state().policy,
        };
        let next = RrlState { policy, ..current };
        states.insert(instance.id.clone(), next.clone());
        drop(states);
        self.set_override(&instance.id, "rrl", overridden);
        Ok(next)
    }

    async fn reload_config(
        &self,
        id: &str,
        request: ReloadRequest,
    ) -> Result<ReloadOutcome, DataError> {
        let instance = self.exact_instance(id).await?;
        let fallback = self.default_reload();
        let mut states = self.reload.lock().unwrap();
        let state = states.entry(instance.id.clone()).or_insert(fallback);
        if let Some(expected) = request.expected_generation
            && expected != state.generation
        {
            return Err(DataError::Invalid(format!(
                "generation changed: expected {expected}, current {}",
                state.generation
            )));
        }
        // The demo configuration never changes between calls, like the
        // instance's unchanged reload; a dry run leaves lastResult alone.
        let result = "unchanged";
        if !request.dry_run {
            state.last_result = result.to_string();
        }
        Ok(ReloadOutcome {
            result: result.to_string(),
            dry_run: request.dry_run,
            generation: state.generation,
            changes: Vec::new(),
            restart_required: Vec::new(),
            message: None,
        })
    }

    async fn explain_query(
        &self,
        id: &str,
        query: ExplainQuery,
    ) -> Result<ExplainResult, DataError> {
        let instance = self.exact_instance(id).await?;
        let record_type = query.record_type.trim().to_ascii_uppercase();
        if matches!(record_type.as_str(), "AXFR" | "IXFR") {
            return Err(DataError::Invalid(format!(
                "record type {record_type} cannot be explained"
            )));
        }
        let parsed_ip: IpAddr = query
            .client_ip
            .parse()
            .map_err(|_| DataError::Invalid(format!("invalid client_ip: {}", query.client_ip)))?;
        let client_ip = match parsed_ip {
            IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map(IpAddr::V4)
                .unwrap_or(IpAddr::V6(v6)),
            other => other,
        };
        let name = query.name.trim().to_ascii_lowercase();
        let name = if name.ends_with('.') {
            name
        } else {
            format!("{name}.")
        };

        let acl_state = self.acl_state(&instance.id);
        let (decision, action) = acl_verdict(&acl_state, client_ip);
        let chosen_plugin = fixture_plugins()
            .into_iter()
            .find(|plugin| plugin.enabled)
            .map(|plugin| plugin.kind);
        let route = if decision == ExplainDecision::Deny {
            None
        } else {
            chosen_plugin.as_ref().map(|kind| ExplainRoute {
                plugin: format!("{kind}[0]"),
                kind: kind.clone(),
                matched_zone: None,
                authoritative: Some(true),
                sql: None,
                cache_inspectable: Some(false),
                reason: Some("plugin_not_inspectable".to_string()),
            })
        };
        let reason = if decision == ExplainDecision::Deny || route.is_some() {
            None
        } else {
            Some("no_matching_plugin".to_string())
        };
        let resolution = query.resolve.then(|| {
            let answered_by = chosen_plugin.as_ref().map(|kind| format!("{kind}[0]"));
            let answered = answered_by.is_some();
            ExplainResolution {
                status: if answered { "NOERROR" } else { "SERVFAIL" }.to_string(),
                aa: u8::from(answered),
                ra: 0,
                answered_by,
                answers: u16::from(answered),
            }
        });
        Ok(ExplainResult {
            query: ExplainQueryEcho {
                name,
                record_type,
                client_ip: client_ip.to_string(),
            },
            view: "default".to_string(),
            acl: ExplainAcl { decision, action },
            xdp: ExplainXdp { enabled: true },
            route,
            resolution,
            reason,
        })
    }
}

fn acl_verdict(state: &AclState, client_ip: IpAddr) -> (ExplainDecision, Option<ExplainAclAction>) {
    if !state.policy.enabled {
        return (ExplainDecision::Allow, None);
    }
    let deny = matches(&state.policy.deny, client_ip);
    let allow = matches(&state.policy.allow, client_ip);
    let verdict = if deny {
        ExplainDecision::Deny
    } else if allow {
        ExplainDecision::Allow
    } else {
        match state.policy.default {
            AclDefault::Allow => ExplainDecision::Allow,
            AclDefault::Deny => ExplainDecision::Deny,
        }
    };
    let action = (verdict == ExplainDecision::Deny).then_some(match state.policy.action {
        AclAction::Refuse => ExplainAclAction::Refuse,
        AclAction::Drop => ExplainAclAction::Drop,
    });
    (verdict, action)
}

fn matches(cidrs: &[String], client_ip: IpAddr) -> bool {
    cidrs.iter().any(|cidr| ip_in_cidr(client_ip, cidr))
}

fn ip_in_cidr(ip: IpAddr, cidr: &str) -> bool {
    let (address, prefix) = match cidr.split_once('/') {
        Some((address, prefix)) => (address.trim(), Some(prefix.trim())),
        None => (cidr.trim(), None),
    };
    let Ok(network) = address.parse::<IpAddr>() else {
        return false;
    };
    match (ip, network) {
        (IpAddr::V4(address), IpAddr::V4(network)) => {
            let Some(prefix) = parse_prefix(prefix, 32) else {
                return false;
            };
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            (u32::from(address) & mask) == (u32::from(network) & mask)
        }
        (IpAddr::V6(address), IpAddr::V6(network)) => {
            let Some(prefix) = parse_prefix(prefix, 128) else {
                return false;
            };
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - u32::from(prefix))
            };
            (u128::from(address) & mask) == (u128::from(network) & mask)
        }
        _ => false,
    }
}

fn parse_prefix(prefix: Option<&str>, max: u8) -> Option<u8> {
    match prefix {
        Some(prefix) => prefix.parse::<u8>().ok().filter(|prefix| *prefix <= max),
        None => Some(max),
    }
}

fn default_acl_state() -> AclState {
    AclState {
        policy: AclPolicy {
            enabled: true,
            default: AclDefault::Deny,
            allow: vec!["10.0.0.0/8".to_string(), "192.168.0.0/16".to_string()],
            deny: vec!["203.0.113.0/24".to_string()],
            action: AclAction::Refuse,
        },
        denied: 12,
        dropped: 0,
    }
}

fn default_rrl_state() -> RrlState {
    RrlState {
        policy: RrlPolicy {
            enabled: true,
            exempt_clients: vec!["10.0.0.0/8".to_string()],
            ..RrlPolicy::default()
        },
        candidates: 1200,
        exempt: 18,
        over_limit: 5,
        dropped: 4,
        truncated: 1,
        logged: 0,
    }
}

fn default_log_level() -> LogLevelState {
    LogLevelState {
        stdout: Some("info".to_string()),
        otlp: Some("info".to_string()),
    }
}

/// Plausible RDATA per record type for the demo refresh rows: documentation
/// prefixes for addresses, an origin target for CNAME, the owner name else.
fn fixture_answer_data(name: &str, record_type: &str) -> String {
    match record_type {
        "A" => "192.0.2.10".to_string(),
        "AAAA" => "2001:db8::10".to_string(),
        "CNAME" => format!("origin.{name}"),
        other => format!("{name} fixture {other} answer"),
    }
}
