use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use doggy_dns_console::agent::tools::{
    self, FailureArgs, InstanceAclArgs, InstanceArgs, InstanceCacheFlushArgs, InstanceExplainArgs,
    InstanceLogLevelArgs, InstanceReloadArgs, InstanceRrlArgs, OverviewArgs, TraceArgs,
};
use doggy_dns_console::datasource::fixture::FixtureSource;
use doggy_dns_console::datasource::{FixedClock, InstanceSource, TelemetrySource};
use doggy_dns_console::domain::{
    AclAction, AclDefault, AclPolicy, FailureDetail, FailureFilter, FailureGroup, FlushStrategy,
    Overview, Range, RrlPolicy, SeenInstance, Window,
};
use doggy_dns_console::error::DataError;
use doggy_dns_console::service::ConsoleService;
use serde_json::json;

fn fixture_service() -> ConsoleService {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock.clone()));
    let telemetry = fixture.clone() as Arc<dyn TelemetrySource>;
    let instances = fixture as Arc<dyn InstanceSource>;
    ConsoleService::new(telemetry, instances, clock)
}

fn fixture_service_with_control() -> ConsoleService {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let fixture = Arc::new(FixtureSource::new(clock.clone()));
    let telemetry = fixture.clone() as Arc<dyn TelemetrySource>;
    let instances = fixture.clone() as Arc<dyn InstanceSource>;
    ConsoleService::new(telemetry, instances, clock).with_control(fixture)
}

#[tokio::test]
async fn get_overview_tool_returns_service_payload() {
    let service = fixture_service();
    let tools = tools::build_tools(Arc::new(service.clone()));
    assert!(tools.iter().any(|tool| tool.name() == "get_overview"));
    assert_eq!(tools.len(), 5);
    assert!(
        tools
            .iter()
            .all(|tool| tool.name() != "set_instance_log_level"),
        "a console without a control handle must not advertise the write tool"
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool.name() != "flush_instance_cache"),
        "a console without a control handle must not advertise the flush tool"
    );
    assert!(
        tools.iter().all(|tool| tool.name() != "set_instance_acl"),
        "a console without a control handle must not advertise the ACL tool"
    );
    for hidden in [
        "set_instance_rrl",
        "reload_instance_config",
        "explain_instance_query",
    ] {
        assert!(
            tools.iter().all(|tool| tool.name() != hidden),
            "a console without a control handle must not advertise {hidden}"
        );
    }
    let value = tools::get_overview(
        &service,
        OverviewArgs {
            window_minutes: Some(60),
            ..OverviewArgs::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(value["windowMinutes"], 60);
    assert!(value["successRate"].is_number());
}

#[tokio::test]
async fn get_instance_detail_tool_returns_live_runtime_and_redactions() {
    let service = fixture_service();
    let value = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-1".to_string(),
            window_minutes: None,
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(value["pid"], 4242);
    assert_eq!(value["status"], "running");
    assert_eq!(value["runtime"]["signals"]["xdp"]["attached"], true);
    assert_eq!(
        value["runtime"]["signals"]["recursive[recursor]"]["primed"],
        true
    );
    assert_eq!(value["runtime"]["rrl"]["policy"]["positive_per_second"], 5);
    assert_eq!(value["reload"]["generation"], 1);
    assert_eq!(value["configOverrides"], json!([]));
    assert!(
        value["redactedKeys"]
            .as_array()
            .is_some_and(|keys| !keys.is_empty())
    );
}

#[tokio::test]
async fn get_instance_detail_tool_counts_the_bracket_it_was_given() {
    let service = fixture_service();
    let one_hour = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-2".to_owned(),
            window_minutes: Some(60),
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    let week = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-2".to_owned(),
            window_minutes: None,
            from: Some(1_761_436_800_000 - 7 * 1440 * 60_000),
            to: Some(1_761_436_800_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(one_hour["failureCount"], 2);
    assert_eq!(week["failureCount"], 13);

    // The same ceiling as every other ranged endpoint, refused rather than
    // clamped, so the model cannot ask for a fortnight and get a week.
    let error = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-2".to_owned(),
            window_minutes: Some(20_000),
            from: None,
            to: None,
        },
    )
    .await
    .expect_err("a bracket over the ceiling must not be clamped");
    assert!(
        matches!(error, DataError::Invalid(_)),
        "expected a rejection, got {error:?}"
    );
    assert!(
        error.to_string().contains("10080-minute ceiling"),
        "{error}"
    );
}

#[tokio::test]
async fn the_instance_detail_tool_tells_the_model_which_bracket_to_pass() {
    let service = fixture_service();
    let tools = tools::build_tools(Arc::new(service.clone()));
    let detail = tools
        .iter()
        .find(|tool| tool.name() == "get_instance_detail")
        .expect("get_instance_detail is registered");
    let text = detail.description();
    assert!(
        text.contains("Pass the same from/to or windowMinutes the operator is looking at."),
        "the detail tool no longer tells the model to match the operator's range: {text}"
    );
    // Spec D9: the model must LEARN the band from the description instead of
    // discovering it by eating a 400, so the instance detail spells out the
    // same three rejection rules and the future tolerance the failure tools do.
    for needle in [
        "from",
        "to",
        "windowMinutes",
        "epoch milliseconds",
        "5 minutes",
        "7 days",
        "10080",
        "at or after its end",
        "60 seconds in the future",
        "rejected",
    ] {
        assert!(
            text.contains(needle),
            "get_instance_detail description lost `{needle}`: {text}"
        );
    }
    assert!(!text.contains("1440"), "{text}");
    assert!(!text.contains("clamps"), "{text}");
}

#[tokio::test]
async fn failure_tool_descriptions_state_the_absolute_range_and_the_real_ceilings() {
    let service = fixture_service();
    let tools = tools::build_tools(Arc::new(service.clone()));

    let list = tools
        .iter()
        .find(|tool| tool.name() == "list_failures")
        .expect("list_failures");
    let detail = tools
        .iter()
        .find(|tool| tool.name() == "get_failure_detail")
        .expect("get_failure_detail");

    let list_text = list.description();
    let detail_text = detail.description();
    for text in [&list_text, &detail_text] {
        assert!(text.contains("from"), "{text}");
        assert!(text.contains("to"), "{text}");
        assert!(text.contains("instance"), "{text}");
        assert!(text.contains("10080") || text.contains("7 days"), "{text}");
        assert!(text.contains("epoch milliseconds"), "{text}");
    }
    assert!(
        detail_text.contains("same from/to/domain/responseCode/instance"),
        "the detail tool no longer tells the model to match the list call: {detail_text}"
    );
    assert!(
        detail_text.contains("rejected"),
        "the detail tool still promises a clamp: {detail_text}"
    );
    assert!(!detail_text.contains("capped"), "{detail_text}");
    assert!(
        detail_text.contains("windowMinutes"),
        "the detail tool omits the relative shortcut the model actually has: {detail_text}"
    );
}

#[tokio::test]
async fn list_failures_resolves_an_absolute_bracket_and_rejects_an_impossible_one() {
    let service = fixture_service();

    let value = tools::list_failures(
        &service,
        FailureArgs {
            from: Some(1_761_436_800_000 - 3 * 24 * 60 * 60_000),
            to: Some(1_761_436_800_000),
            ..FailureArgs::default()
        },
    )
    .await
    .unwrap();
    assert!(value.is_array(), "expected a group array, got {value}");

    let error = tools::list_failures(
        &service,
        FailureArgs {
            from: Some(1_761_436_800_000 - 8 * 24 * 60 * 60_000),
            to: Some(1_761_436_800_000),
            ..FailureArgs::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, DataError::Invalid(_)),
        "expected a rejection, got {error:?}"
    );
}

/// Telemetry double that records the exact filter the tools hand to the
/// service. The pin is at the tool layer — the resolved bracket, the caller's
/// instance and the limit — not at the fixture, which only starts filtering
/// its own rows in Task 7.
struct RecordingTelemetry {
    inner: FixtureSource,
    last_filter: Arc<Mutex<Option<FailureFilter>>>,
}

#[async_trait]
impl TelemetrySource for RecordingTelemetry {
    async fn overview(&self, range: Range) -> Result<Overview, DataError> {
        self.inner.overview(range).await
    }
    async fn failures(&self, filter: FailureFilter) -> Result<Vec<FailureGroup>, DataError> {
        *self.last_filter.lock().unwrap() = Some(filter);
        Ok(vec![])
    }
    async fn failure_detail(
        &self,
        trace_id: &str,
        filter: FailureFilter,
    ) -> Result<FailureDetail, DataError> {
        *self.last_filter.lock().unwrap() = Some(filter.clone());
        Ok(FailureDetail {
            group: FailureGroup {
                key: trace_id.to_owned(),
                trace_id: Some(trace_id.to_owned()),
                query: "failure.example".to_owned(),
                qtype: "A".to_owned(),
                instance: filter.instance.clone(),
                authority: None,
                response_code: "SERVFAIL".to_owned(),
                error: None,
                count: 1,
                first_seen: 0,
                last_seen: 0,
                duration_ms: None,
            },
            logs: vec![],
            spans: vec![],
            spans_unavailable: false,
        })
    }
    async fn seen_instances(&self, window: Window) -> Result<Vec<SeenInstance>, DataError> {
        self.inner.seen_instances(window).await
    }
}

fn recording_service() -> (ConsoleService, Arc<Mutex<Option<FailureFilter>>>) {
    let clock = Arc::new(FixedClock(1_761_436_800_000));
    let recorder = Arc::new(RecordingTelemetry {
        inner: FixtureSource::new(clock.clone()),
        last_filter: Arc::new(Mutex::new(None)),
    });
    let recorded = recorder.last_filter.clone();
    let instances = Arc::new(FixtureSource::new(clock.clone())) as Arc<dyn InstanceSource>;
    let service = ConsoleService::new(recorder as Arc<dyn TelemetrySource>, instances, clock);
    (service, recorded)
}

#[tokio::test]
async fn failure_tools_treat_a_blank_instance_as_no_filter() {
    let (service, recorded) = recording_service();

    for args in [
        FailureArgs {
            instance: Some("  ".to_owned()),
            ..FailureArgs::default()
        },
        FailureArgs::default(),
    ] {
        tools::list_failures(&service, args).await.unwrap();
        let filter = recorded
            .lock()
            .unwrap()
            .clone()
            .expect("list_failures handed the service a filter");
        assert_eq!(filter.instance, None);
    }

    tools::get_failure_detail(
        &service,
        TraceArgs {
            trace_id: "trace-1".to_owned(),
            window_minutes: None,
            from: None,
            to: None,
            domain: None,
            response_code: None,
            instance: Some("  ".to_owned()),
        },
    )
    .await
    .unwrap();
    let filter = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("get_failure_detail handed the service a filter");
    assert_eq!(filter.instance, None);
}

#[tokio::test]
async fn failure_tools_pass_the_resolved_bracket_and_instance_into_the_filter() {
    let (service, recorded) = recording_service();
    let from = 1_761_436_800_000 - 7 * 1440 * 60_000;
    let to = 1_761_436_800_000;

    tools::list_failures(
        &service,
        FailureArgs {
            from: Some(from),
            to: Some(to),
            instance: Some("dns-node-3".to_owned()),
            ..FailureArgs::default()
        },
    )
    .await
    .unwrap();
    let filter = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("list_failures handed the service a filter");
    assert_eq!(filter.instance.as_deref(), Some("dns-node-3"));
    assert_eq!(filter.range, Range::new(from, to));

    tools::get_failure_detail(
        &service,
        TraceArgs {
            trace_id: "trace-1".to_owned(),
            window_minutes: None,
            from: Some(from),
            to: Some(to),
            domain: None,
            response_code: None,
            instance: Some("dns-node-3".to_owned()),
        },
    )
    .await
    .unwrap();
    let filter = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("get_failure_detail handed the service a filter");
    assert_eq!(filter.instance.as_deref(), Some("dns-node-3"));
    assert_eq!(filter.range, Range::new(from, to));
    assert_eq!(filter.limit, 1);
}

#[tokio::test]
async fn the_overview_tool_promises_the_bracket_it_actually_takes() {
    let service = fixture_service();
    let tools = tools::build_tools(Arc::new(service.clone()));
    let overview = tools
        .iter()
        .find(|tool| tool.name() == "get_overview")
        .expect("get_overview is registered");
    let text = overview.description();
    for needle in [
        "from",
        "to",
        "windowMinutes",
        "epoch milliseconds",
        "7 days",
        "10080",
        "worst bucket",
        "rejected",
    ] {
        assert!(
            text.contains(needle),
            "get_overview description lost `{needle}`: {text}"
        );
    }
    // 反向钉子:描述不许再承诺 clamp,也不许再提 1440(那是看板不再有
    // 的旧 live 类上限)。
    assert!(!text.contains("1440"), "{text}");
    assert!(!text.contains("clamps"), "{text}");
}

#[tokio::test]
async fn get_overview_tool_takes_a_week_without_clamping_it() {
    let service = fixture_service();
    let value = tools::get_overview(
        &service,
        OverviewArgs {
            window_minutes: Some(10_080),
            ..OverviewArgs::default()
        },
    )
    .await
    .expect("a week is inside the ceiling");
    // 桥接实现会在这里报 1440。
    assert_eq!(value["windowMinutes"], 10_080);
}

#[tokio::test]
async fn get_overview_tool_refuses_a_week_plus_a_day() {
    let service = fixture_service();
    let error = tools::get_overview(
        &service,
        OverviewArgs {
            from: Some(1_761_436_800_000 - 11_000 * 60_000),
            to: Some(1_761_436_800_000),
            ..OverviewArgs::default()
        },
    )
    .await
    .expect_err("a bracket over the ceiling must not be clamped");
    assert!(
        error.to_string().contains("10080-minute ceiling"),
        "{error}"
    );
}

#[tokio::test]
async fn set_instance_log_level_tool_applies_and_resets() {
    let service = fixture_service_with_control();
    let value = tools::set_instance_log_level(
        &service,
        InstanceLogLevelArgs {
            instance_id: "dns-node-1".to_string(),
            directives: Some("doggy_dns_nacos=debug".to_string()),
            reset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(value["stdout"], "doggy_dns_nacos=debug");
    assert_eq!(value["otlp"], "doggy_dns_nacos=debug");

    let detail = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-1".to_string(),
            window_minutes: None,
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(detail["runtime"]["logs"]["stdout"], "doggy_dns_nacos=debug");

    let reset = tools::set_instance_log_level(
        &service,
        InstanceLogLevelArgs {
            instance_id: "dns-node-1".to_string(),
            directives: None,
            reset: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(reset["stdout"], "info");
}

#[tokio::test]
async fn set_instance_log_level_rejects_both_and_neither() {
    let service = fixture_service_with_control();
    for (directives, reset) in [(Some("debug".to_string()), Some(true)), (None, None)] {
        let error = tools::set_instance_log_level(
            &service,
            InstanceLogLevelArgs {
                instance_id: "dns-node-1".to_string(),
                directives,
                reset,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, DataError::Invalid(_)),
            "expected a rejection, got {error:?}"
        );
    }
}

#[tokio::test]
async fn set_instance_log_level_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    assert_eq!(tools.len(), 11);
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "set_instance_log_level")
        .expect("set_instance_log_level is registered");
    assert!(!tool.is_read_only(), "a log-level change is a write");
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    assert!(
        tool.description().contains("not the host"),
        "the tool must tell the model to pass the exact id: {}",
        tool.description()
    );
}

#[tokio::test]
async fn flush_instance_cache_tool_clears_and_refreshes() {
    let service = fixture_service_with_control();
    let cleared = tools::flush_instance_cache(
        &service,
        InstanceCacheFlushArgs {
            instance_id: "dns-node-1".to_string(),
            names: Some(vec!["a.example.com".to_string()]),
            all: None,
            record_types: Some(vec!["A".to_string()]),
            strategy: None,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(cleared["strategy"], "clear");
    assert_eq!(cleared["recordTypes"], json!(["A"]));
    assert!(cleared["xdp"]["entriesRemoved"].as_u64().unwrap() >= 1);

    let refreshed = tools::flush_instance_cache(
        &service,
        InstanceCacheFlushArgs {
            instance_id: "dns-node-1".to_string(),
            names: Some(vec!["a.example.com".to_string()]),
            all: None,
            record_types: Some(vec!["A".to_string()]),
            strategy: Some(FlushStrategy::Refresh),
            view: None,
        },
    )
    .await
    .unwrap();
    assert!(refreshed["xdp"].is_null());
    assert_eq!(refreshed["refreshed"][0]["status"], "NOERROR");
    assert_eq!(
        refreshed["refreshed"][0]["records"][0]["data"],
        "192.0.2.10"
    );

    let all = tools::flush_instance_cache(
        &service,
        InstanceCacheFlushArgs {
            instance_id: "dns-node-1".to_string(),
            names: None,
            all: Some(true),
            record_types: None,
            strategy: None,
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(all["recordTypes"], json!([]));
}

#[tokio::test]
async fn flush_instance_cache_rejects_unsupported_shapes() {
    let service = fixture_service_with_control();
    for (names, all, record_types, strategy) in [
        (
            Some(vec!["a.example.com".to_string()]),
            Some(true),
            None,
            None,
        ),
        (None, None, None, None),
        (None, Some(true), None, Some(FlushStrategy::Refresh)),
        (Some(vec![]), None, None, None),
    ] {
        let error = tools::flush_instance_cache(
            &service,
            InstanceCacheFlushArgs {
                instance_id: "dns-node-1".to_string(),
                names,
                all,
                record_types,
                strategy,
                view: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, DataError::Invalid(_)),
            "expected a rejection, got {error:?}"
        );
    }
}

#[tokio::test]
async fn flush_instance_cache_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "flush_instance_cache")
        .expect("flush_instance_cache is registered");
    assert!(!tool.is_read_only(), "a flush changes runtime state");
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    let description = tool.description();
    assert!(
        description.contains("names or all"),
        "the tool must state the exclusivity: {description}"
    );
    assert!(
        description.contains("not the host"),
        "the tool must demand the exact id: {description}"
    );
}

fn acl_policy() -> AclPolicy {
    AclPolicy {
        enabled: true,
        default: AclDefault::Deny,
        allow: vec!["10.0.0.0/8".to_string()],
        deny: vec!["203.0.113.0/24".to_string()],
        action: AclAction::Drop,
    }
}

#[tokio::test]
async fn set_instance_acl_tool_applies_and_resets() {
    let service = fixture_service_with_control();
    let value = tools::set_instance_acl(
        &service,
        InstanceAclArgs {
            instance_id: "dns-node-1".to_string(),
            policy: Some(acl_policy()),
            reset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(value["policy"]["enabled"], true);
    assert_eq!(value["policy"]["default"], "deny");
    assert_eq!(value["policy"]["allow"], json!(["10.0.0.0/8"]));
    assert_eq!(value["policy"]["deny"], json!(["203.0.113.0/24"]));
    assert_eq!(value["policy"]["action"], "drop");
    assert_eq!(value["denied"], 12);
    assert_eq!(value["dropped"], 0);

    let detail = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-1".to_string(),
            window_minutes: None,
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(detail["runtime"]["acl"]["policy"]["action"], "drop");
    assert_eq!(detail["runtime"]["acl"]["denied"], 12);

    let reset = tools::set_instance_acl(
        &service,
        InstanceAclArgs {
            instance_id: "dns-node-1".to_string(),
            policy: None,
            reset: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(reset["policy"]["enabled"], true);
    assert_eq!(reset["policy"]["action"], "refuse");
    assert_eq!(reset["policy"]["deny"], json!(["203.0.113.0/24"]));
}

#[tokio::test]
async fn set_instance_acl_rejects_both_and_neither() {
    let service = fixture_service_with_control();
    for (policy, reset) in [(Some(acl_policy()), Some(true)), (None, None)] {
        let error = tools::set_instance_acl(
            &service,
            InstanceAclArgs {
                instance_id: "dns-node-1".to_string(),
                policy,
                reset,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, DataError::Invalid(_)),
            "expected a rejection, got {error:?}"
        );
    }
}

#[tokio::test]
async fn set_instance_acl_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "set_instance_acl")
        .expect("set_instance_acl is registered");
    assert!(!tool.is_read_only(), "an ACL change is a write");
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    let description = tool.description();
    assert!(
        description.contains("not the host"),
        "the tool must demand the exact id: {description}"
    );
    assert!(
        description.contains("replaces the whole policy"),
        "the replacement semantics must be stated: {description}"
    );
    assert!(
        description.contains("deny wins on overlap"),
        "the match order must be stated: {description}"
    );
}

#[tokio::test]
async fn flush_instance_cache_tool_carries_the_view_only_for_refresh() {
    let service = fixture_service_with_control();
    let refreshed = tools::flush_instance_cache(
        &service,
        InstanceCacheFlushArgs {
            instance_id: "dns-node-1".to_string(),
            names: Some(vec!["a.example.com".to_string()]),
            all: None,
            record_types: None,
            strategy: Some(FlushStrategy::Refresh),
            view: Some("internal".to_string()),
        },
    )
    .await
    .unwrap();
    assert_eq!(refreshed["view"], "internal");

    let default = tools::flush_instance_cache(
        &service,
        InstanceCacheFlushArgs {
            instance_id: "dns-node-1".to_string(),
            names: Some(vec!["a.example.com".to_string()]),
            all: None,
            record_types: None,
            strategy: Some(FlushStrategy::Refresh),
            view: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(default["view"], "default");

    for (strategy, view) in [
        (Some(FlushStrategy::Clear), Some("internal".to_string())),
        (Some(FlushStrategy::Refresh), Some(" ".to_string())),
    ] {
        let error = tools::flush_instance_cache(
            &service,
            InstanceCacheFlushArgs {
                instance_id: "dns-node-1".to_string(),
                names: Some(vec!["a.example.com".to_string()]),
                all: None,
                record_types: None,
                strategy,
                view,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, DataError::Invalid(_)), "got {error:?}");
    }
}

fn rrl_policy() -> RrlPolicy {
    RrlPolicy {
        enabled: true,
        positive_per_second: 9,
        window_secs: 30,
        slip: 3,
        log_only: true,
        exempt_clients: vec!["10.0.0.0/8".to_string()],
        ..RrlPolicy::default()
    }
}

#[tokio::test]
async fn set_instance_rrl_tool_applies_and_resets() {
    let service = fixture_service_with_control();
    let value = tools::set_instance_rrl(
        &service,
        InstanceRrlArgs {
            instance_id: "dns-node-1".to_string(),
            policy: Some(rrl_policy()),
            reset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(value["policy"]["enabled"], true);
    assert_eq!(value["policy"]["positive_per_second"], 9);
    assert_eq!(value["policy"]["window_secs"], 30);
    assert_eq!(value["policy"]["slip"], 3);
    assert_eq!(value["policy"]["log_only"], true);
    assert_eq!(value["policy"]["exempt_clients"], json!(["10.0.0.0/8"]));
    assert_eq!(value["policy"]["nodata_per_second"], 5);
    assert_eq!(value["overLimit"], 5);
    assert_eq!(value["candidates"], 1200);

    let detail = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-1".to_string(),
            window_minutes: None,
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(detail["runtime"]["rrl"]["policy"]["positive_per_second"], 9);
    assert_eq!(detail["configOverrides"], json!(["rrl"]));

    let reset = tools::set_instance_rrl(
        &service,
        InstanceRrlArgs {
            instance_id: "dns-node-1".to_string(),
            policy: None,
            reset: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(reset["policy"]["enabled"], true);
    assert_eq!(reset["policy"]["positive_per_second"], 5);
    assert_eq!(reset["policy"]["exempt_clients"], json!(["10.0.0.0/8"]));
}

#[tokio::test]
async fn set_instance_rrl_rejects_both_and_neither() {
    let service = fixture_service_with_control();
    for (policy, reset) in [(Some(rrl_policy()), Some(true)), (None, None)] {
        let error = tools::set_instance_rrl(
            &service,
            InstanceRrlArgs {
                instance_id: "dns-node-1".to_string(),
                policy,
                reset,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, DataError::Invalid(_)),
            "expected a rejection, got {error:?}"
        );
    }
}

#[tokio::test]
async fn set_instance_rrl_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "set_instance_rrl")
        .expect("set_instance_rrl is registered");
    assert!(!tool.is_read_only(), "an RRL change is a write");
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    let description = tool.description();
    assert!(
        description.contains("not the host"),
        "the tool must demand the exact id: {description}"
    );
    assert!(
        description.contains("replaces the whole policy"),
        "the replacement semantics must be stated: {description}"
    );
    assert!(
        description.contains("enabled=false"),
        "the defaults must be stated: {description}"
    );
}

#[tokio::test]
async fn reload_instance_config_tool_dry_runs_and_checks_generation() {
    let service = fixture_service_with_control();
    let planned = tools::reload_instance_config(
        &service,
        InstanceReloadArgs {
            instance_id: "dns-node-1".to_string(),
            dry_run: Some(true),
            expected_generation: Some(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(planned["result"], "unchanged");
    assert_eq!(planned["dryRun"], true);
    assert_eq!(planned["generation"], 1);
    assert_eq!(planned["changes"], json!([]));
    assert_eq!(planned["restartRequired"], json!([]));
    assert!(planned["message"].is_null());

    let stale = tools::reload_instance_config(
        &service,
        InstanceReloadArgs {
            instance_id: "dns-node-1".to_string(),
            dry_run: Some(true),
            expected_generation: Some(99),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&stale, DataError::Invalid(message) if message.contains("generation")),
        "a stale generation must be a model-actionable rejection, got {stale:?}"
    );

    let applied = tools::reload_instance_config(
        &service,
        InstanceReloadArgs {
            instance_id: "dns-node-1".to_string(),
            dry_run: None,
            expected_generation: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(applied["dryRun"], false);

    let detail = tools::get_instance_detail(
        &service,
        InstanceArgs {
            instance_id: "dns-node-1".to_string(),
            window_minutes: None,
            from: None,
            to: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(detail["reload"]["lastResult"], "unchanged");
}

#[tokio::test]
async fn reload_instance_config_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "reload_instance_config")
        .expect("reload_instance_config is registered");
    assert!(!tool.is_read_only(), "a configuration reload is a write");
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    let description = tool.description();
    assert!(
        description.contains("not the host"),
        "the tool must demand the exact id: {description}"
    );
    assert!(
        description.contains("dryRun"),
        "the dry-run switch must be stated: {description}"
    );
}

#[tokio::test]
async fn explain_instance_query_tool_returns_the_route_and_resolution() {
    let service = fixture_service_with_control();
    let value = tools::explain_instance_query(
        &service,
        InstanceExplainArgs {
            instance_id: "dns-node-1".to_string(),
            name: "api.example.com.".to_string(),
            record_type: "A".to_string(),
            client_ip: "10.0.1.20".to_string(),
            resolve: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(value["query"]["name"], "api.example.com.");
    assert_eq!(value["query"]["recordType"], "A");
    assert_eq!(value["view"], "default");
    assert_eq!(value["acl"]["decision"], "allow");
    assert_eq!(value["xdp"]["enabled"], true);
    assert_eq!(value["route"]["kind"], "native");
    assert_eq!(value["route"]["cacheInspectable"], false);
    assert_eq!(value["route"]["reason"], "plugin_not_inspectable");
    assert!(value["resolution"].is_null());

    let resolved = tools::explain_instance_query(
        &service,
        InstanceExplainArgs {
            instance_id: "dns-node-1".to_string(),
            name: "api.example.com.".to_string(),
            record_type: "A".to_string(),
            client_ip: "10.0.1.20".to_string(),
            resolve: Some(true),
        },
    )
    .await
    .unwrap();
    assert_eq!(resolved["resolution"]["status"], "NOERROR");
    assert_eq!(resolved["resolution"]["answeredBy"], "native[0]");
    assert_eq!(resolved["resolution"]["answers"], 1);
}

#[tokio::test]
async fn explain_instance_query_rejects_blank_arguments() {
    let service = fixture_service_with_control();
    for (name, record_type, client_ip) in [
        ("", "A", "10.0.1.20"),
        ("a.example.", "", "10.0.1.20"),
        ("a.example.", "A", ""),
    ] {
        let error = tools::explain_instance_query(
            &service,
            InstanceExplainArgs {
                instance_id: "dns-node-1".to_string(),
                name: name.to_string(),
                record_type: record_type.to_string(),
                client_ip: client_ip.to_string(),
                resolve: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, DataError::Invalid(_)),
            "expected a rejection, got {error:?}"
        );
    }
}

#[tokio::test]
async fn explain_instance_query_tool_is_registered_as_a_write() {
    let service = fixture_service_with_control();
    let tools = tools::build_tools(Arc::new(service));
    let tool = tools
        .iter()
        .find(|tool| tool.name() == "explain_instance_query")
        .expect("explain_instance_query is registered");
    assert!(
        !tool.is_read_only(),
        "resolve=true may write caches, so the tool is a write"
    );
    assert!(!tool.is_concurrency_safe(), "writes must run one at a time");
    let description = tool.description();
    assert!(
        description.contains("not the host"),
        "the tool must demand the exact id: {description}"
    );
    assert!(
        description.contains("resolve=true"),
        "the write-capable resolve flag must be stated: {description}"
    );
}
