use super::*;

fn hash(value: &[u8]) -> ContentDigest {
    ContentDigest::sha256_bytes(value)
}
fn fingerprint(body: &[u8], items: &[&str], tools: &str, settings: &str) -> CacheWireFingerprint {
    CacheWireFingerprint::capture(
        body,
        CacheWireComponents {
            format: hash(b"provider-independent-fixture-v1"),
            input: hash(&serde_json::to_vec(items).unwrap()),
            tools: hash(tools.as_bytes()),
            settings: hash(settings.as_bytes()),
            input_items: items.len(),
            item_digests: items.iter().map(|item| hash(item.as_bytes())).collect(),
        },
    )
}
fn request(session: &ModelCacheDiagnostics) -> CacheRequestDiagnostics {
    session.begin_operation(OperationId::new(), None, 0)
}
fn usage(read: Option<u64>) -> ModelUsage {
    ModelUsage {
        input_tokens: Some(100),
        output_tokens: Some(1),
        cached_input_tokens: read,
        ..Default::default()
    }
}

#[test]
fn prefix_is_a_byte_lower_bound_including_short_and_capped_bodies() {
    for (length, change) in [(25, 20), (2050, 2049), (300_000, 280_000)] {
        let original = vec![b'a'; length];
        let mut changed = original.clone();
        changed[change] = b'b';
        let before = fingerprint(&original, &["a"], "t", "s");
        let after = fingerprint(&changed, &["b"], "t", "s");
        let (bound, limited, _) = compare(Some(&before), &after);
        assert_eq!(bound, Some((change / 1024 * 1024).min(256 * 1024)));
        assert!(bound.unwrap() <= change);
        assert_eq!(limited, length > 256 * 1024);
        let (bound, limited, reasons) = compare(Some(&before), &before);
        assert_eq!(bound, Some(length));
        assert!(!limited);
        assert_eq!(reasons, vec![CacheRequestChange::IdenticalRequest]);
    }
}

#[test]
fn component_changes_and_bounded_input_samples_are_distinguished() {
    use CacheRequestChange as Change;
    let before = fingerprint(b"one", &["a", "b"], "tools", "settings");
    for (items, tools, settings, expected) in [
        (
            vec!["a", "b", "c"],
            "tools",
            "settings",
            vec![Change::InputAppended],
        ),
        (vec!["a"], "tools", "settings", vec![Change::InputTruncated]),
        (
            vec!["x", "b"],
            "tools",
            "settings",
            vec![Change::InputModified],
        ),
        (
            vec!["a", "b"],
            "new tools",
            "new settings",
            vec![Change::ToolsChanged, Change::SettingsChanged],
        ),
        (
            vec!["a", "b"],
            "tools",
            "settings",
            vec![Change::OtherWireChange],
        ),
    ] {
        let after = fingerprint(b"two", &items, tools, settings);
        assert_eq!(compare(Some(&before), &after).2, expected);
    }
    let large = vec!["a"; 130];
    let a = fingerprint(b"large", &large, "t", "s");
    let b = fingerprint(b"larger", &vec!["a"; 131], "t", "s");
    assert_eq!(a.items.len(), CACHE_DIAGNOSTIC_MAX_ITEMS);
    assert_eq!(
        compare(Some(&a), &b).2,
        vec![Change::InputChangedOutsideSample]
    );
    let mut other = b;
    other.format = hash(b"different encoding");
    assert_eq!(
        compare(Some(&a), &other),
        (None, false, vec![Change::WireFormatChanged])
    );
}

#[test]
fn input_rewrite_can_be_located_and_metered_without_crediting_tool_changes() {
    use CacheInputItemKind as Kind;
    let session = ModelCacheDiagnostics::default();
    for (body, items, tools, kinds) in [
        (
            b"one".as_slice(),
            ["rule", "current"],
            "tools",
            vec![Kind::Instruction, Kind::ContextOrCurrentState],
        ),
        (
            b"two".as_slice(),
            ["rule", "read"],
            "tools",
            vec![Kind::Instruction, Kind::ToolCall],
        ),
        (
            b"three".as_slice(),
            ["rule", "revised"],
            "new tools",
            vec![Kind::Instruction, Kind::User],
        ),
    ] {
        let mut attempt = request(&session).attempt();
        attempt.observe_wire(fingerprint(body, &items, tools, "settings").with_input_kinds(kinds));
        attempt.finish(Some(&usage(Some(60))), true);
    }
    let status = session.snapshot();
    assert_eq!(
        status.uncached_input_by_changed_item,
        BTreeMap::from([(Kind::ToolCall, 40)])
    );
    assert_eq!(
        status.last_attempt.unwrap().first_changed_input,
        Some(CacheInputChange {
            index: 1,
            previous: Kind::ToolCall,
            current: Kind::User
        })
    );
}

#[test]
fn routing_change_keeps_body_comparison_independent() {
    use CacheRequestChange as Change;
    let before = fingerprint(b"one", &["a"], "tools", "settings");
    let routed =
        fingerprint(b"one", &["a"], "tools", "settings").with_routing_digest(Some(hash(b"route")));
    assert_eq!(
        compare(Some(&before), &routed),
        (Some(3), false, vec![Change::RoutingChanged])
    );
    let changed = fingerprint(b"two", &["b"], "tools", "settings");
    assert_eq!(
        compare(Some(&routed), &changed).2,
        vec![Change::InputModified, Change::RoutingChanged]
    );
}

#[test]
fn retries_keep_attempt_correlation_without_becoming_usage_or_miss_authority() {
    let session = ModelCacheDiagnostics::default();
    let operation = request(&session);
    for (success, read) in [(false, None), (true, Some(0)), (true, Some(80))] {
        let mut attempt = operation.clone().attempt();
        attempt.observe_wire(fingerprint(b"same", &["a"], "t", "s"));
        // A duplicate callback must not inflate counts.
        attempt.observe_wire(fingerprint(b"ignored", &["x"], "t", "s"));
        attempt.finish(Some(&usage(read)), success);
    }
    let snapshot = session.snapshot();
    assert_eq!(snapshot.operations, 1);
    assert_eq!(snapshot.operations_observed, 1);
    assert_eq!(snapshot.wire_attempts, 3);
    assert_eq!(snapshot.completed_attempts, 3);
    assert_eq!(snapshot.failed_attempts, 1);
    assert_eq!(snapshot.cache_read_missing, 1);
    assert_eq!(
        snapshot.zero_read_contexts[&ZeroCacheReadContext::IdenticalRequest],
        1
    );
    assert_eq!(snapshot.positive_cache_reads, 1);
    assert_eq!(snapshot.changes[&CacheRequestChange::IdenticalRequest], 2);
}

#[test]
fn late_cancelled_operations_cannot_replace_successor_comparison_baseline() {
    let session = ModelCacheDiagnostics::default();
    let old = request(&session);
    let current = request(&session);
    let mut current_attempt = current.attempt();
    current_attempt.observe_wire(fingerprint(b"current", &["current"], "t", "s"));
    current_attempt.finish(Some(&usage(Some(0))), true);
    let mut late = old.attempt();
    late.observe_wire(fingerprint(b"late", &["late"], "t", "s"));
    drop(late);
    let mut next = request(&session).attempt();
    next.observe_wire(fingerprint(b"current", &["current"], "t", "s"));
    next.finish(Some(&usage(Some(0))), true);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.abandoned_attempts, 1);
    assert_eq!(snapshot.changes[&CacheRequestChange::StaleOperation], 1);
    assert_eq!(
        snapshot.last_attempt.unwrap().changes,
        vec![CacheRequestChange::IdenticalRequest]
    );
    // Restore/cancellation generations and task focus switches start a new baseline.
    for (task, generation) in [(None, 1), (Some(TaskId::new()), 1)] {
        let mut changed = session
            .begin_operation(OperationId::new(), task, generation)
            .attempt();
        changed.observe_wire(fingerprint(b"current", &["current"], "t", "s"));
        assert_eq!(
            session.snapshot().last_attempt.unwrap().changes,
            vec![CacheRequestChange::NoPreviousRequest]
        );
    }
}

#[test]
fn unknown_invalid_abandoned_and_uninstrumented_attempts_stay_distinct() {
    let session = ModelCacheDiagnostics::default();
    drop(request(&session).attempt()); // No wire observation, no attempted send.
    let operation = request(&session);
    let mut pending = operation.attempt();
    pending.observe_wire(fingerprint(b"first", &["a"], "t", "s"));
    assert_eq!(session.snapshot().completed_attempts, 0);
    drop(pending);
    let mut invalid = operation.attempt();
    invalid.observe_wire(fingerprint(b"second", &["b"], "t", "s"));
    invalid.finish(Some(&usage(Some(101))), true);
    let mut rejected = operation.attempt();
    rejected.observe_wire(fingerprint(b"third", &["b"], "t", "s"));
    rejected.reported_rejection(CacheReportedRejection::BreakpointsUnsupported);
    rejected.finish(None, false);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.operations, 2);
    assert_eq!(snapshot.operations_observed, 1);
    assert_eq!(snapshot.abandoned_attempts, 1);
    assert_eq!(snapshot.cache_read_invalid, 1);
    assert_eq!(snapshot.cache_read_missing, 2);
    assert_eq!(snapshot.zero_cache_reads, 0);
    assert_eq!(snapshot.reported_rejections, 1);
}

#[test]
fn diagnostics_are_body_free_and_request_serialization_is_unchanged() {
    let session = ModelCacheDiagnostics::default();
    let mut request = crate::ModelRequest::default();
    let plain = serde_json::to_vec(&request).unwrap();
    request.cache_diagnostics = Some(super::tests::request(&session));
    assert_eq!(plain, serde_json::to_vec(&request).unwrap());
    let mut attempt = request.cache_diagnostics.as_ref().unwrap().attempt();
    attempt.observe_wire(fingerprint(
        b"private body",
        &["private input"],
        "private tool",
        "private secret",
    ));
    attempt.finish(Some(&usage(Some(0))), true);
    assert!(
        !serde_json::to_string(&session.snapshot())
            .unwrap()
            .contains("private")
    );
    let mut writer = CacheFingerprintWriter::default();
    for part in [b"abc".as_slice(), b"def"] {
        writer.write_all(part).unwrap();
    }
    assert_eq!(writer.finish(), hash(b"abcdef"));
    let body: Vec<u8> = (0..10037).map(|index| (index % 256) as u8).collect();
    for chunk_size in [1, 3, 33, 1023, 1024, 1025, 8192] {
        let mut writer = CacheFingerprintWriter::default();
        for (index, chunk) in body.chunks(chunk_size).enumerate() {
            writer.write_all(chunk).unwrap();
            if index % 11 == 0 {
                writer.flush().unwrap();
            }
        }
        assert_eq!(writer.finish(), hash(&body));
    }
}

#[test]
fn diagnostic_lock_failure_does_not_fail_the_model_operation() {
    let session = ModelCacheDiagnostics::default();
    let broken = session.clone();
    let _ = std::thread::spawn(move || {
        let _guard = broken.0.lock().unwrap();
        panic!("injected diagnostic-only failure");
    })
    .join();
    let mut attempt = request(&session).attempt();
    attempt.observe_wire(fingerprint(b"a", &["a"], "t", "s"));
    attempt.finish(None, true);
    assert!(!session.snapshot().available);
}
