use doggy_dns_console::domain::{
    AclAction, AclChange, AclDefault, AclPolicy, AnswerRecord, CacheFlush, CacheFlushResult,
    ExplainQuery, FailureFilter, FlushStrategy, MAX_BUCKET_MINUTES, Overview, Range, RefreshedName,
    RrlChange, RrlPolicy, RrlState, Window, XdpPurge, host_filter,
};

#[test]
fn success_rate_is_none_without_queries() {
    assert_eq!(Overview::success_rate(0, 0), None);
}

#[test]
fn success_rate_excludes_nxdomain_by_contract() {
    assert_eq!(Overview::success_rate(1000, 12), Some(0.988));
}

#[test]
fn success_rate_is_clamped_when_failures_exceed_queries() {
    assert_eq!(Overview::success_rate(10, 20), Some(0.0));
}

#[test]
fn window_is_clamped_to_five_and_1440_minutes() {
    assert_eq!(Window::new(0).minutes, 5);
    assert_eq!(Window::new(99999).minutes, 1440);
}

#[test]
fn range_from_window_expands_backwards_from_now() {
    let range = Range::from_window(Window::new(60), 1_761_436_800_000);
    assert_eq!(range.end_ms, 1_761_436_800_000);
    assert_eq!(range.start_ms, 1_761_436_800_000 - 60 * 60_000);
}

#[test]
fn range_resolve_prefers_explicit_from_and_to() {
    // The brief's original span (1_000..2_000) was one second, rejected by the
    // five-minute floor this same task documents; widened to ten minutes so the
    // test checks what it names: the explicit pair wins over `windowMinutes`.
    let range = Range::resolve(Some(1_000), Some(601_000), Some(60), 9_000_000_000).unwrap();
    assert_eq!((range.start_ms, range.end_ms), (1_000, 601_000));
}

#[test]
fn range_resolve_falls_back_to_window_minutes_anchored_at_to() {
    // `to` is given, `from` is not: the window is measured backwards from `to`.
    let range = Range::resolve(None, Some(600_000), Some(10), 9_000_000_000).unwrap();
    assert_eq!((range.start_ms, range.end_ms), (0, 600_000));

    // Neither bound is given: `to` defaults to now and the window to 60 minutes.
    let range = Range::resolve(None, None, None, 1_761_436_800_000).unwrap();
    assert_eq!(range.end_ms, 1_761_436_800_000);
    assert_eq!(range.start_ms, 1_761_436_800_000 - 60 * 60_000);
}

#[test]
fn range_checked_rejects_the_four_documented_rules() {
    let now = 1_761_436_800_000;
    let ten_minutes = 10 * 60_000;

    // start >= end
    assert!(Range::checked(now, now, now).is_err());
    assert!(Range::checked(now, now - ten_minutes, now).is_err());

    // span shorter than the 5-minute floor
    assert!(Range::checked(now - 4 * 60_000, now, now).is_err());
    assert!(Range::checked(now - 5 * 60_000, now, now).is_ok());

    // span longer than the 7-day ceiling
    assert!(Range::checked(now - 7 * 1440 * 60_000 - 1, now, now).is_err());
    assert!(Range::checked(now - 7 * 1440 * 60_000, now, now).is_ok());

    // `to` beyond the future tolerance
    assert!(Range::checked(now - ten_minutes, now + 60_001, now).is_err());
    assert!(Range::checked(now - ten_minutes, now + 60_000, now).is_ok());
}

#[test]
fn range_rejects_extreme_bounds_instead_of_overflowing() {
    let now = 1_761_436_800_000;
    // Both directions overflow `end - start`; each must be an Err, not a panic.
    assert!(Range::resolve(Some(i64::MIN), Some(0), None, now).is_err());
    assert!(Range::resolve(None, Some(i64::MIN), None, now).is_err());
    assert!(Range::checked(i64::MIN, 1_000, now).is_err());
}

#[test]
fn range_resolve_honours_a_lone_from() {
    // `windowMinutes` must not move a start the caller stated, and the resolved
    // end stays the server clock. The span has to stay inside the 7-day ceiling
    // for `checked` to accept it, so `now` is one hour past `from`; the window
    // is half that hour, so a resolver that ignored `from` would produce a
    // different start.
    let now = 1_000 + 60 * 60_000;
    let range = Range::resolve(Some(1_000), None, Some(30), now).unwrap();
    assert_eq!(range.end_ms, now);
    assert_eq!(range.start_ms, 1_000);
}

#[test]
fn host_filter_trims_and_drops_an_empty_label() {
    assert_eq!(host_filter(None), None);
    assert_eq!(host_filter(Some(String::new())), None);
    assert_eq!(host_filter(Some("   ".to_owned())), None);
    assert_eq!(
        host_filter(Some(" dns-node-2 ".to_owned())).as_deref(),
        Some("dns-node-2")
    );
}

#[test]
fn range_resolve_reports_the_rejection_reason() {
    let now = 1_761_436_800_000;
    let error = Range::resolve(Some(now), Some(now), None, now).unwrap_err();
    assert!(error.contains("start"), "unexpected error: {error}");

    let error =
        Range::resolve(Some(now - 60 * 60_000), Some(now + 120_000), None, now).unwrap_err();
    assert!(error.contains("future"), "unexpected error: {error}");
}

#[test]
fn legacy_failure_filter_json_still_decodes() {
    // What src/analysis/store.rs wrote before the absolute range existed.
    // `SqliteInvestigationStore::decode_record` runs this same `from_str`, so a
    // failure here would be a 500 on every historical row.
    let legacy = r#"{"window":{"minutes":60},"domain":null,"responseCode":null,"limit":50}"#;
    let filter: FailureFilter = serde_json::from_str(legacy).unwrap();

    assert_eq!(filter.limit, 50);
    assert_eq!(filter.domain, None);
    assert_eq!(filter.response_code, None);
    assert_eq!(filter.instance, None);
    // The unknown `window` key is ignored and the missing `range` decodes to the
    // inert 0..0 bracket; nothing reads it off the evidence echo after the
    // fingerprint decoupling.
    assert_eq!(filter.range, Range::default());
    assert_eq!(filter.range.start_ms, 0);
    assert_eq!(filter.range.end_ms, 0);
}

#[test]
fn failure_filter_new_defaults_the_limit() {
    let filter = FailureFilter::new(Range::new(1_000, 2_000));
    assert_eq!(filter.range, Range::new(1_000, 2_000));
    assert_eq!(filter.limit, 50);
    assert_eq!(filter.domain, None);
    assert_eq!(filter.response_code, None);
    assert_eq!(filter.instance, None);

    // Default stays available for tests and is defined as `new(0..0)`; the live
    // limit of 50 keeps it out of `#[derive(Default)]`'s reach.
    assert_eq!(
        FailureFilter::default(),
        FailureFilter::new(Range::default())
    );
}

#[test]
fn bucket_width_tiles_a_bracket_into_at_most_168_points() {
    let bracket = |minutes: i64| Range::new(0, minutes * 60_000);
    assert_eq!(bracket(5).bucket_minutes(), 1);
    assert_eq!(bracket(60).bucket_minutes(), 1);
    assert_eq!(bracket(168).bucket_minutes(), 1);
    assert_eq!(bracket(169).bucket_minutes(), 2);
    assert_eq!(bracket(1_440).bucket_minutes(), 9);
    assert_eq!(bracket(10_080).bucket_minutes(), 60);
    assert_eq!(bracket(10_080).step_seconds(), 3_600);
}

#[test]
fn rate_window_never_drops_below_five_minutes() {
    let bracket = |minutes: i64| Range::new(0, minutes * 60_000);
    assert_eq!(bracket(60).rate_window_minutes(), 5);
    assert_eq!(bracket(1_440).rate_window_minutes(), 9);
    assert_eq!(bracket(10_080).rate_window_minutes(), 60);
}

#[test]
fn totals_are_sampled_once_over_the_whole_bracket() {
    assert_eq!(Range::new(0, 60 * 60_000).whole_step_seconds(), 3_600);
    assert_eq!(Range::new(0, 10_080 * 60_000).whole_step_seconds(), 604_800);
    assert_eq!(Range::new(0, 5 * 60_000).span_minutes(), 5);
    assert_eq!(Range::new(0, 90_000).span_minutes(), 2);
}

#[test]
fn the_totals_window_start_lands_its_last_sample_on_the_bracket_end() {
    // A minute-aligned bracket needs no alignment: the derived start IS its
    // own start, which is why every pre-existing overview test is unchanged.
    let aligned = Range::new(1_761_433_200_000, 1_761_436_800_000);
    assert_eq!(aligned.whole_window_start_ms(), aligned.start_ms);

    // A 59.5-minute bracket rounds its start back to the whole minute the
    // `increase` step covers, so the last evaluation is exactly `end_ms` —
    // never the lone sample at the real start, which describes the period
    // before the bracket.
    let sub_minute = Range::new(1_761_433_230_000, 1_761_436_800_000);
    assert_eq!(sub_minute.span_minutes(), 60);
    assert_eq!(sub_minute.whole_step_seconds(), 3_600);
    assert_eq!(sub_minute.whole_window_start_ms(), 1_761_433_200_000);
    assert!(sub_minute.whole_window_start_ms() < sub_minute.start_ms);

    // Sub-second residue survives the ms->s truncation in the client: the
    // rounded-back start is a whole number of seconds below `end_ms`, so the
    // request still spans exactly one step after both bounds are truncated.
    let odd = Range::new(1_000_000_600, 1_003_600_500);
    assert_eq!(odd.span_minutes(), 60);
    assert_eq!(odd.whole_window_start_ms(), 1_000_000_500);
    assert_eq!(
        odd.end_ms / 1000 - odd.whole_window_start_ms() / 1000,
        i64::try_from(odd.whole_step_seconds()).expect("a step fits in i64")
    );

    // Never panics on a bracket that skipped `checked`: saturating throughout,
    // like the other bucket methods.
    let hostile = Range::new(i64::MIN, i64::MAX);
    assert_eq!(
        hostile.whole_window_start_ms(),
        i64::MAX - i64::from(u32::MAX) * 60_000
    );
}

#[test]
fn bucket_math_survives_a_bracket_that_never_went_through_checked() {
    // The bucket methods are `pub` on a value object a caller can build with
    // `Range::new` straight out of deserialised storage, so they must saturate
    // rather than panic the way a plain `+` does in a debug build.
    let hostile = Range::new(i64::MIN, i64::MAX);
    assert_eq!(hostile.span_minutes(), u32::MAX);
    assert_eq!(hostile.bucket_minutes(), MAX_BUCKET_MINUTES);
    assert_eq!(hostile.rate_window_minutes(), MAX_BUCKET_MINUTES);
    assert_eq!(hostile.step_seconds(), u64::from(MAX_BUCKET_MINUTES) * 60);
}

#[test]
fn flush_requires_exactly_one_of_names_and_all() {
    // neither
    assert!(CacheFlush::from_parts(None, None, None, None, None).is_err());
    assert!(CacheFlush::from_parts(None, Some(false), None, None, None).is_err());
    // both
    let error = CacheFlush::from_parts(
        Some(vec!["a.example.com".to_string()]),
        Some(true),
        None,
        None,
        None,
    )
    .unwrap_err();
    assert!(error.contains("not both"), "{error}");
}

#[test]
fn flush_all_rejects_the_shapes_it_cannot_honour() {
    let error = CacheFlush::from_parts(None, Some(true), None, Some(FlushStrategy::Refresh), None)
        .unwrap_err();
    assert!(error.contains("refresh"), "{error}");

    let error = CacheFlush::from_parts(None, Some(true), Some(vec!["A".to_string()]), None, None)
        .unwrap_err();
    assert!(
        error.contains("record_types") || error.contains("record types"),
        "{error}"
    );

    let error = CacheFlush::from_parts(None, Some(true), None, None, Some("internal".to_string()))
        .unwrap_err();
    assert!(error.contains("view"), "{error}");
}

#[test]
fn flush_names_rejects_empty_payloads() {
    let error = CacheFlush::from_parts(Some(vec![]), None, None, None, None).unwrap_err();
    assert!(error.contains("names"), "{error}");

    let error = CacheFlush::from_parts(
        Some(vec!["a.example.com".to_string()]),
        None,
        Some(vec![]),
        None,
        None,
    )
    .unwrap_err();
    assert!(error.contains("record"), "{error}");
}

#[test]
fn flush_view_requires_refresh_and_must_not_be_empty() {
    let names = Some(vec!["a.example.com".to_string()]);
    let error = CacheFlush::from_parts(names.clone(), None, None, None, Some("internal".into()))
        .unwrap_err();
    assert!(error.contains("view"), "{error}");

    let error = CacheFlush::from_parts(
        names.clone(),
        None,
        None,
        Some(FlushStrategy::Refresh),
        Some("  ".into()),
    )
    .unwrap_err();
    assert!(error.contains("view"), "{error}");

    assert_eq!(
        CacheFlush::from_parts(
            names,
            None,
            None,
            Some(FlushStrategy::Refresh),
            Some(" internal ".into()),
        )
        .unwrap(),
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Refresh,
            view: Some("internal".to_string()),
        }
    );
}

#[test]
fn flush_defaults_to_clear_and_keeps_record_types_optional() {
    assert_eq!(
        CacheFlush::from_parts(
            Some(vec!["a.example.com".to_string()]),
            None,
            None,
            None,
            None,
        )
        .unwrap(),
        CacheFlush::Names {
            names: vec!["a.example.com".to_string()],
            record_types: None,
            strategy: FlushStrategy::Clear,
            view: None,
        }
    );
}

#[test]
fn flush_strategy_crosses_the_wire_in_snake_case() {
    assert_eq!(
        serde_json::to_string(&FlushStrategy::Refresh).unwrap(),
        "\"refresh\""
    );
    assert_eq!(
        serde_json::from_str::<FlushStrategy>("\"clear\"").unwrap(),
        FlushStrategy::Clear
    );
    assert!(serde_json::from_str::<FlushStrategy>("\"RELOAD\"").is_err());
}

#[test]
fn flush_result_serialises_camel_case_for_the_ui() {
    let result = CacheFlushResult {
        strategy: FlushStrategy::Refresh,
        record_types: vec!["A".to_string()],
        view: Some("internal".to_string()),
        xdp: None,
        resolvers: vec!["native".to_string()],
        refreshed: vec![RefreshedName {
            name: "a.example.com".to_string(),
            record_type: "A".to_string(),
            status: "NOERROR".to_string(),
            answers: 1,
            records: vec![AnswerRecord {
                name: "a.example.com".to_string(),
                record_type: "A".to_string(),
                ttl: 60,
                data: "192.0.2.10".to_string(),
            }],
        }],
    };
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["strategy"], "refresh");
    assert_eq!(value["recordTypes"][0], "A");
    assert_eq!(value["view"], "internal");
    assert!(value["xdp"].is_null());
    assert_eq!(value["refreshed"][0]["recordType"], "A");
    assert_eq!(value["refreshed"][0]["status"], "NOERROR");
    assert_eq!(value["refreshed"][0]["records"][0]["data"], "192.0.2.10");
    assert_eq!(value["refreshed"][0]["records"][0]["ttl"], 60);

    let cleared = CacheFlushResult {
        strategy: FlushStrategy::Clear,
        record_types: vec![],
        view: None,
        xdp: Some(XdpPurge {
            entries_removed: 12,
        }),
        resolvers: vec![],
        refreshed: vec![],
    };
    let value = serde_json::to_value(&cleared).unwrap();
    assert!(value["view"].is_null());
    assert_eq!(value["xdp"]["entriesRemoved"], 12);
}

#[test]
fn acl_change_requires_exactly_one_of_policy_and_reset() {
    let policy = AclPolicy::default();
    assert!(matches!(
        AclChange::from_parts(Some(policy.clone()), None),
        Ok(AclChange::Set(_))
    ));
    assert!(matches!(
        AclChange::from_parts(None, Some(true)),
        Ok(AclChange::Reset)
    ));
    assert!(AclChange::from_parts(Some(policy), Some(true)).is_err());
    assert!(AclChange::from_parts(None, None).is_err());
    assert!(AclChange::from_parts(None, Some(false)).is_err());
}

#[test]
fn acl_policy_defaults_every_field_like_the_instance() {
    let policy: AclPolicy = serde_json::from_str("{}").unwrap();
    assert_eq!(policy, AclPolicy::default());
    assert!(!policy.enabled);
    assert_eq!(policy.default, AclDefault::Deny);
    assert_eq!(policy.action, AclAction::Refuse);
    assert!(policy.allow.is_empty());
    assert!(policy.deny.is_empty());

    // A typo'd key must fail instead of silently dropping the rule it names.
    assert!(serde_json::from_str::<AclPolicy>(r#"{"alow":["10.0.0.0/8"]}"#).is_err());
}

#[test]
fn rrl_change_requires_exactly_one_of_policy_and_reset() {
    let policy = RrlPolicy::default();
    assert!(matches!(
        RrlChange::from_parts(Some(policy.clone()), None),
        Ok(RrlChange::Set(_))
    ));
    assert!(matches!(
        RrlChange::from_parts(None, Some(true)),
        Ok(RrlChange::Reset)
    ));
    assert!(RrlChange::from_parts(Some(policy), Some(true)).is_err());
    assert!(RrlChange::from_parts(None, None).is_err());
    assert!(RrlChange::from_parts(None, Some(false)).is_err());
}

#[test]
fn rrl_policy_defaults_every_field_like_the_instance() {
    let policy: RrlPolicy = serde_json::from_str("{}").unwrap();
    assert_eq!(policy, RrlPolicy::default());
    assert!(!policy.enabled);
    assert_eq!(policy.positive_per_second, 5);
    assert_eq!(policy.nodata_per_second, 5);
    assert_eq!(policy.nxdomain_per_second, 5);
    assert_eq!(policy.referral_per_second, 5);
    assert_eq!(policy.errors_per_second, 5);
    assert_eq!(policy.all_per_second, 0);
    assert_eq!(policy.bytes_per_second, 0);
    assert_eq!(policy.window_secs, 15);
    assert_eq!(policy.slip, 2);
    assert_eq!(policy.ipv4_prefix_len, 24);
    assert_eq!(policy.ipv6_prefix_len, 56);
    assert!(!policy.log_only);
    assert!(policy.exempt_clients.is_empty());
    assert_eq!(policy.max_table_size, 200_000);

    // A typo'd key must fail instead of silently weakening the limiter.
    assert!(serde_json::from_str::<RrlPolicy>(r#"{"nxdomian_per_second":9}"#).is_err());
}

#[test]
fn rrl_state_serialises_camel_case_counters_and_snake_case_policy() {
    let state = RrlState {
        policy: RrlPolicy::default(),
        candidates: 1,
        exempt: 2,
        over_limit: 3,
        dropped: 4,
        truncated: 5,
        logged: 6,
    };
    let value = serde_json::to_value(&state).unwrap();
    assert_eq!(value["overLimit"], 3);
    assert_eq!(value["candidates"], 1);
    assert_eq!(value["policy"]["positive_per_second"], 5);
    assert_eq!(value["policy"]["exempt_clients"], serde_json::json!([]));
    assert_eq!(value["policy"]["max_table_size"], 200_000);
}

#[test]
fn explain_query_rejects_blank_required_fields() {
    assert!(ExplainQuery::new(String::new(), "A".into(), "10.0.0.1".into(), false).is_err());
    assert!(ExplainQuery::new("a.example.".into(), " ".into(), "10.0.0.1".into(), false).is_err());
    assert!(ExplainQuery::new("a.example.".into(), "A".into(), String::new(), false).is_err());
    let query = ExplainQuery::new(
        " a.example. ".into(),
        " A ".into(),
        " 10.0.0.1 ".into(),
        true,
    )
    .unwrap();
    assert_eq!(query.name, "a.example.");
    assert_eq!(query.record_type, "A");
    assert_eq!(query.client_ip, "10.0.0.1");
    assert!(query.resolve);
}
