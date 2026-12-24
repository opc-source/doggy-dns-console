pub mod fixture;
pub mod instances;
pub mod mcp;
pub mod openobserve;

use crate::domain::{
    AclChange, AclState, CacheFlush, CacheFlushResult, ExplainQuery, ExplainResult, FailureDetail,
    FailureFilter, FailureGroup, Instance, InstanceDetail, InstanceIdentity, LogLevelChange,
    LogLevelState, MatchQuality, MatchedInstance, Overview, Range, ReloadOutcome, ReloadRequest,
    RrlChange, RrlState, SeenInstance, Window, WindowMetrics,
};
use crate::error::DataError;
use async_trait::async_trait;

/// Bracket an IPv6 literal so it can be embedded in a URL authority.
pub(crate) fn bracketed(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub i64);

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[async_trait]
pub trait TelemetrySource: Send + Sync {
    async fn overview(&self, range: Range) -> Result<Overview, DataError>;
    async fn failures(&self, filter: FailureFilter) -> Result<Vec<FailureGroup>, DataError>;
    async fn failure_detail(
        &self,
        trace_id: &str,
        filter: FailureFilter,
    ) -> Result<FailureDetail, DataError>;

    /// Failures in the filter's bracket and domain/responseCode scope that carry no
    /// host label, so the instance equality in the list query cannot reach them.
    ///
    /// Sources that cannot count them keep the default of zero; the UI then hides
    /// the notice instead of inventing a number.
    async fn unlabeled_failures(&self, _filter: FailureFilter) -> Result<u64, DataError> {
        Ok(0)
    }

    /// Failure rows for `filter.instance` (plus its domain/responseCode scope)
    /// inside the bracket, without the list's group cap. Sources that cannot
    /// count return an error rather than zero, which would read as "healthy".
    async fn instance_failure_count(&self, _filter: FailureFilter) -> Result<u64, DataError> {
        Err(DataError::NotConfigured(
            "instance_failure_count not implemented".to_string(),
        ))
    }

    async fn seen_instances(&self, window: Window) -> Result<Vec<SeenInstance>, DataError>;

    /// Aggregate query/failure counts for a window. Sources without metric
    /// support fail explicitly instead of returning zero counts, which would
    /// read as "no failures".
    async fn failure_metrics(
        &self,
        _host: Option<&str>,
        _start_ms: u64,
        _end_ms: u64,
    ) -> Result<WindowMetrics, DataError> {
        Err(DataError::NotConfigured(
            "failure_metrics not implemented".to_string(),
        ))
    }
}

#[async_trait]
pub trait InstanceSource: Send + Sync {
    async fn list(&self) -> Result<Vec<Instance>, DataError>;
    async fn detail(&self, id: &str) -> Result<InstanceDetail, DataError>;

    /// Resolve an exact `service_instance_id` through `detail`. Sources that
    /// can discover instances by host/ip override this.
    ///
    /// The detail is only returned as `Exact` when it identifies the requested
    /// process; a detail resolved by host alone is not an exact match.
    async fn resolve(
        &self,
        wanted: &InstanceIdentity,
    ) -> Result<Option<MatchedInstance>, DataError> {
        let Some(sid) = wanted
            .service_instance_id
            .as_deref()
            .map(str::trim)
            .filter(|sid| !sid.is_empty())
        else {
            return Ok(None);
        };
        match self.detail(sid).await {
            Ok(detail) if detail.instance.id.eq_ignore_ascii_case(sid) => {
                Ok(Some(MatchedInstance {
                    quality: MatchQuality::Exact,
                    reachable: detail.instance.mcp_reachable,
                    detail,
                }))
            }
            Ok(_) => Ok(None),
            Err(DataError::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Runtime control, separate from the read-only [`InstanceSource`] contract so
/// a source can be wired for observation without also gaining writes.
#[async_trait]
pub trait InstanceControl: Send + Sync {
    /// Replace or restore the process's log filters. `id` must be the exact
    /// instance id (for example `host-pid`), not a host alias.
    async fn set_log_level(
        &self,
        id: &str,
        change: LogLevelChange,
    ) -> Result<LogLevelState, DataError>;

    /// Purge the instance's response caches (XDP entries and forward/native
    /// resolver caches), by name or entirely. `id` must be the exact instance
    /// id, as for [`InstanceControl::set_log_level`].
    async fn flush_cache(&self, id: &str, flush: CacheFlush)
    -> Result<CacheFlushResult, DataError>;

    /// Replace or restore the instance's runtime ACL policy. `id` must be the
    /// exact instance id, as for [`InstanceControl::set_log_level`].
    async fn set_acl(&self, id: &str, change: AclChange) -> Result<AclState, DataError>;

    /// Replace or restore the instance's runtime Response Rate Limiting
    /// policy. `id` must be the exact instance id, as for
    /// [`InstanceControl::set_log_level`].
    async fn set_rrl(&self, id: &str, change: RrlChange) -> Result<RrlState, DataError>;

    /// Re-read the instance's configuration source, or dry-run its validation
    /// and field plan. `id` must be the exact instance id.
    async fn reload_config(
        &self,
        id: &str,
        request: ReloadRequest,
    ) -> Result<ReloadOutcome, DataError>;

    /// Diagnose how one hypothetical query would be handled. `resolve = true`
    /// performs a real admin resolution that may write caches. `id` must be
    /// the exact instance id.
    async fn explain_query(
        &self,
        id: &str,
        query: ExplainQuery,
    ) -> Result<ExplainResult, DataError>;
}
