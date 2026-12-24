use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};

use crate::api::RangeQuery;
use crate::api::error::ApiError;
use crate::api::state::ApiState;
use crate::domain::{
    AclChange, AclPolicy, AclState, CacheFlush, CacheFlushResult, ExplainQuery, ExplainResult,
    FlushStrategy, Instance, InstanceDetail, LogLevelChange, LogLevelState, ReloadOutcome,
    ReloadRequest, RrlChange, RrlPolicy, RrlState,
};
use crate::error::DataError;

/// The detail payload plus the process-wide capability bit the drawer needs to
/// decide whether to render the runtime controls.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceDetailResponse {
    #[serde(flatten)]
    detail: InstanceDetail,
    control_enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLevelRequest {
    pub directives: Option<String>,
    pub reset: Option<bool>,
}

impl LogLevelRequest {
    fn into_change(self) -> Result<LogLevelChange, DataError> {
        LogLevelChange::from_parts(self.directives, self.reset).map_err(DataError::Invalid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlushCacheRequest {
    pub names: Option<Vec<String>>,
    pub all: Option<bool>,
    pub record_types: Option<Vec<String>>,
    pub strategy: Option<FlushStrategy>,
    pub view: Option<String>,
}

impl FlushCacheRequest {
    fn into_flush(self) -> Result<CacheFlush, DataError> {
        CacheFlush::from_parts(
            self.names,
            self.all,
            self.record_types,
            self.strategy,
            self.view,
        )
        .map_err(DataError::Invalid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AclRequest {
    pub policy: Option<AclPolicy>,
    pub reset: Option<bool>,
}

impl AclRequest {
    fn into_change(self) -> Result<AclChange, DataError> {
        AclChange::from_parts(self.policy, self.reset).map_err(DataError::Invalid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RrlRequest {
    pub policy: Option<RrlPolicy>,
    pub reset: Option<bool>,
}

impl RrlRequest {
    fn into_change(self) -> Result<RrlChange, DataError> {
        RrlChange::from_parts(self.policy, self.reset).map_err(DataError::Invalid)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloadConfigRequest {
    #[serde(default)]
    pub dry_run: bool,
    pub expected_generation: Option<u64>,
}

impl ReloadConfigRequest {
    fn into_request(self) -> ReloadRequest {
        ReloadRequest {
            dry_run: self.dry_run,
            expected_generation: self.expected_generation,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainQueryRequest {
    pub name: String,
    pub record_type: String,
    pub client_ip: String,
    pub resolve: Option<bool>,
}

impl ExplainQueryRequest {
    fn into_query(self) -> Result<ExplainQuery, DataError> {
        ExplainQuery::new(
            self.name,
            self.record_type,
            self.client_ip,
            self.resolve.unwrap_or(false),
        )
        .map_err(DataError::Invalid)
    }
}

/// The list takes no bracket: it is the fleet inventory, not a time series
/// (spec D17). Only the detail resolves one.
pub async fn instances(State(state): State<ApiState>) -> Result<Json<Vec<Instance>>, ApiError> {
    Ok(Json(state.service.instances().await?))
}

pub async fn instance_detail(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(query): Query<RangeQuery>,
) -> Result<Json<InstanceDetailResponse>, ApiError> {
    let range = query.range(state.service.now_ms())?;
    let detail = state.service.instance_detail(&id, range).await?;
    Ok(Json(InstanceDetailResponse {
        detail,
        control_enabled: state.service.control_enabled(),
    }))
}

pub async fn set_log_level(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<LogLevelRequest>, JsonRejection>,
) -> Result<Json<LogLevelState>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    let change = request.into_change()?;
    Ok(Json(state.service.set_log_level(&id, change).await?))
}

pub async fn flush_cache(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<FlushCacheRequest>, JsonRejection>,
) -> Result<Json<CacheFlushResult>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    let flush = request.into_flush()?;
    Ok(Json(state.service.flush_cache(&id, flush).await?))
}

pub async fn set_acl(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<AclRequest>, JsonRejection>,
) -> Result<Json<AclState>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    let change = request.into_change()?;
    Ok(Json(state.service.set_acl(&id, change).await?))
}

pub async fn set_rrl(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<RrlRequest>, JsonRejection>,
) -> Result<Json<RrlState>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    let change = request.into_change()?;
    Ok(Json(state.service.set_rrl(&id, change).await?))
}

pub async fn reload_config(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<ReloadConfigRequest>, JsonRejection>,
) -> Result<Json<ReloadOutcome>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    Ok(Json(
        state
            .service
            .reload_config(&id, request.into_request())
            .await?,
    ))
}

pub async fn explain_query(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    payload: Result<Json<ExplainQueryRequest>, JsonRejection>,
) -> Result<Json<ExplainResult>, ApiError> {
    let Json(request) = payload.map_err(|rejection| DataError::Invalid(rejection.body_text()))?;
    let query = request.into_query()?;
    Ok(Json(state.service.explain_query(&id, query).await?))
}
