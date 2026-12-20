use super::*;
use crate::{
    ModelInput, ModelMessage, ModelResponseState, PromptLayout, ToolCall, ToolSpec, TurnCheckpoint,
    TurnFrame,
};
use serde_json::json;

fn policy() -> PromptCachePolicy {
    PromptCachePolicy {
        read_rate_ppm: 50_000,
        write_rate_ppm: 1_250_000,
        hit_probability_lower_ppm: 1_000_000,
        input_ceiling_tokens: 10_000,
        task_premium_budget_microunits: 100_000_000_000,
        min_prefix_bytes: 0,
        max_prefix_bytes: 1_000_000,
    }
}
fn view(round: usize) -> CachePreparedView {
    CachePreparedView {
        profile: ContentDigest::sha256_bytes(b"profile"),
        static_end: 1,
        stable_end: round + 2,
        growth_allowed: true,
        eligible: (1..=round + 2)
            .map(|end| CachePrefix {
                end,
                bytes: end * 100,
                seal: ContentDigest::sha256_bytes(end.to_string().as_bytes()),
            })
            .collect(),
    }
}
fn usage(read: u64, write: u64) -> ModelUsage {
    ModelUsage {
        input_tokens: Some(2000),
        output_tokens: Some(10),
        cached_input_tokens: Some(read),
        cache_write_input_tokens: Some(write),
        cache_write_tokens_by_ttl: Some(Box::new(crate::CacheWriteTokensByTtl {
            ttl_30m_tokens: Some(write),
            ttl_12h_tokens: Some(0),
        })),
        ..Default::default()
    }
}
fn prepared(session: &PromptCacheSession, round: usize, attempts: u32) -> PreparedPromptCache {
    let p = policy();
    let v = view(round);
    let request = ModelRequest {
        cache_session: Some(session.clone()),
        cache_attempt_limit: attempts,
        ..Default::default()
    };
    PreparedPromptCache::new(
        json!({}),
        &request,
        v.profile,
        p.clone(),
        session.plan(&v, &p, attempts, round as u64),
    )
}

#[test]
fn tb154_never_started_request_releases_only_its_own_cache_reservation() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 33);
    assert!(session.ledger().premium_committed_or_reserved > 0);
    drop(call);
    assert_eq!(session.ledger().premium_committed_or_reserved, 0);
    assert_eq!(session.ledger().bootstrap_requests, 0);
    assert!(!session.ledger().suspended);
    assert!(!prepared(&session, 1, 1).decision.endpoints.is_empty());
}

#[test]
fn tb154_unknown_started_attempt_keeps_its_reservation_not_unused_retry_slots() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 33);
    assert!(call.begin_attempt());
    call.observe_attempt(None);
    call.finish(false, 0);
    call.finish(false, 1);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        10_000 * 250_000
    );
    assert!(session.ledger().suspended);
    assert_eq!(session.ledger().bootstrap_requests, 1);
}

#[test]
fn moving_frontier_reuses_confirmed_endpoint_until_growth_settles() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(first.begin_attempt());
    first.observe_attempt(Some(&usage(0, 1000)));
    first.finish(true, 0);
    for round in 1..=4 {
        let next = prepared(&session, round, 1);
        assert_eq!(
            next.decision
                .endpoints
                .iter()
                .map(|p| p.end)
                .collect::<Vec<_>>(),
            [2]
        );
        assert!(next.begin_attempt());
        next.observe_attempt(Some(&usage(1000, 0)));
        next.finish(true, round as u64);
    }
    let settled = prepared(&session, 4, 1);
    assert_eq!(
        settled
            .decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [6]
    );
    assert!(settled.begin_attempt());
    settled.observe_attempt(Some(&usage(1000, 100)));
    settled.finish(true, 5);
    let next = prepared(&session, 4, 1);
    assert_eq!(
        next.decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [2]
    );
    assert!(!session.ledger().suspended);
}

#[test]
fn advancing_prefix_can_probe_a_surviving_intermediate_boundary() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(first.begin_attempt());
    first.observe_attempt(Some(&usage(0, 600)));
    first.finish(true, 0);
    let mut confirmed = 2;
    let mut advanced = false;
    for round in 1..=18 {
        let request = prepared(&session, round, 1);
        let [point] = request.decision.endpoints.as_slice() else {
            panic!("one confirmed endpoint or one isolated probe");
        };
        assert!(request.begin_attempt_at(round as u64));
        if point.end > confirmed {
            assert!(
                point.end < round + 2,
                "probe must have appeared on an earlier request"
            );
            assert!(point.end >= confirmed * 3 / 2);
            confirmed = point.end;
            request.observe_attempt(Some(&usage(0, 250)));
            advanced = true;
        } else {
            assert_eq!(point.end, confirmed);
            request.observe_attempt(Some(&usage(1000, 0)));
        }
        request.finish(true, round as u64);
    }
    assert!(advanced && confirmed > 2 && !session.ledger().suspended);
}

#[test]
fn local_pause_releases_only_its_unforwarded_slot() {
    let session = PromptCacheSession::default();
    let pending = prepared(&session, 0, 2);
    assert!(pending.begin_attempt_at(10));
    pending.rollback_unforwarded_attempt();
    assert!(pending.begin_attempt_at(11));
    pending.observe_attempt(None);
    pending.finish(false, 12);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        10_000 * 250_000
    );
    assert!(session.ledger().suspended);
}

#[test]
fn returned_profile_can_offer_its_exact_prefix_until_expiry() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(first.begin_attempt());
    first.observe_attempt(Some(&usage(0, 1000)));
    first.finish(true, 10);
    let mut narrow_view = view(0);
    narrow_view.stable_end = 1;
    let request = ModelRequest {
        cache_session: Some(session.clone()),
        cache_attempt_limit: 1,
        ..Default::default()
    };
    let short = PreparedPromptCache::new(
        json!({}),
        &request,
        narrow_view.profile,
        policy(),
        session.plan(&narrow_view, &policy(), 1, 10),
    );
    assert_eq!(
        short
            .decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [1]
    );
    assert!(short.begin_attempt_at(10));
    short.observe_attempt(Some(&usage(0, 100)));
    short.finish(true, 10);

    let select = |view: &CachePreparedView, now| {
        let request = ModelRequest {
            cache_session: Some(session.clone()),
            ..Default::default()
        };
        // No attempted send. Planning alone must not extend a candidate's lifetime.
        PreparedPromptCache::new(
            json!({}),
            &request,
            view.profile,
            policy(),
            session.plan(view, &policy(), 1, now),
        )
        .decision
        .endpoints
        .clone()
    };
    let mut original = view(0);
    original.growth_allowed = false;
    let mut different = original.clone();
    different.profile = ContentDigest::sha256_bytes(b"other profile");
    assert!(
        select(&different, 20).is_empty(),
        "equal bytes do not cross profiles"
    );
    let mut narrower = original.clone();
    narrower.stable_end = 1;
    assert_eq!(select(&narrower, 25), original.eligible[..1]);
    assert_eq!(select(&original, 30), original.eligible);
    assert!(select(&original, 1_800_010).is_empty());
}

#[test]
fn unforwarded_different_profile_cannot_erase_settled_prefix_survival() {
    let session = PromptCacheSession::default();
    for now in 0..6 {
        let first = prepared(&session, usize::from(now > 0), 1);
        assert!(first.begin_attempt());
        let read = if now == 0 || now == 2 { 0 } else { 1500 };
        first.observe_attempt(Some(&usage(read, 100)));
        first.finish(true, now);
    }
    assert_eq!(session.ledger().bootstrap_requests, 2);

    let mut discarded = view(0);
    discarded.profile =
        ContentDigest::sha256_bytes(b"local repack that never reached the provider");
    let request = ModelRequest {
        cache_session: Some(session.clone()),
        ..Default::default()
    };
    drop(PreparedPromptCache::new(
        json!({}),
        &request,
        discarded.profile,
        policy(),
        session.plan(&discarded, &policy(), 1, 7),
    ));

    let extended = prepared(&session, 2, 1);
    assert_eq!(
        extended
            .decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [3]
    );
    assert!(extended.begin_attempt_at(8));
    extended.observe_attempt(Some(&usage(1500, 0)));
    extended.finish(true, 8);
    let grown = session.plan(&view(2), &policy(), 1, 9);
    assert_eq!(
        grown.endpoints.iter().map(|p| p.end).collect::<Vec<_>>(),
        [4],
        "settled matching requests still justify a single growth probe"
    );
}

#[test]
fn settled_zero_read_and_write_do_not_make_a_reusable_anchor() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(!first.decision.endpoints.is_empty());
    assert!(first.begin_attempt());
    first.observe_attempt(Some(&usage(0, 0)));
    first.finish(true, 0);

    let mut no_new_writes = view(0);
    no_new_writes.growth_allowed = false;
    assert!(
        session
            .plan(&no_new_writes, &policy(), 1, 1)
            .endpoints
            .is_empty()
    );
}

#[test]
fn read_only_feedback_leaves_anchor_coverage_and_expiry_unchanged() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(first.begin_attempt_at(10));
    first.observe_attempt(Some(&usage(0, 500)));
    first.finish(true, 10);

    let reused = prepared(&session, 1, 1);
    assert_eq!(reused.decision.endpoints[0].end, 2);
    assert!(reused.begin_attempt_at(11));
    reused.observe_attempt(Some(&usage(1000, 0)));
    reused.finish(true, 12);

    let extended = view(1);
    let request = ModelRequest {
        cache_session: Some(session.clone()),
        ..Default::default()
    };
    let next = PreparedPromptCache::new(
        json!({}),
        &request,
        extended.profile,
        policy(),
        session.plan(&extended, &policy(), 1, 20),
    );
    assert_eq!(
        next.decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [3]
    );
    assert!(next.begin_attempt());
    next.observe_attempt(Some(&usage(1500, 0)));
    next.finish(true, 30);

    let anchors: Vec<_> = session
        .0
        .lock()
        .unwrap()
        .anchors
        .iter()
        .map(|anchor| (anchor.prefix.end, anchor.expires_ms))
        .collect();
    assert_eq!(anchors, [(2, 1_800_010)]);

    let mut no_new_writes = extended;
    no_new_writes.growth_allowed = false;
    assert!(
        session
            .plan(&no_new_writes, &policy(), 1, 1_800_010)
            .endpoints
            .is_empty()
    );
}

#[test]
fn mixed_aggregate_write_keeps_old_expiry_and_settles_its_cost() {
    let session = PromptCacheSession::default();
    let first = prepared(&session, 0, 1);
    assert!(first.begin_attempt_at(10));
    first.observe_attempt(Some(&usage(0, 500)));
    first.finish(true, 10);

    let reused = prepared(&session, 1, 1);
    assert_eq!(reused.decision.endpoints[0].end, 2);
    assert!(reused.begin_attempt_at(1_600_000));
    reused.observe_attempt(Some(&usage(1000, 0)));
    reused.finish(true, 1_600_000);
    let extended = prepared(&session, 1, 1);
    assert_eq!(
        extended
            .decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [3]
    );
    assert!(extended.begin_attempt_at(1_700_000));
    extended.observe_attempt(Some(&usage(1000, 100)));
    extended.finish(true, 1_700_000);
    let anchors: Vec<_> = session
        .0
        .lock()
        .unwrap()
        .anchors
        .iter()
        .map(|a| (a.prefix.end, a.expires_ms))
        .collect();
    assert_eq!(anchors, [(2, 1_800_010)]);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        600 * 250_000
    );

    let mut read_only = view(1);
    read_only.growth_allowed = false;
    let after_expiry = session.plan(&read_only, &policy(), 1, 1_800_011);
    assert!(after_expiry.endpoints.is_empty());
}

#[test]
fn write_only_feedback_without_an_endpoint_preserves_known_expiries() {
    let session = PromptCacheSession::default();
    for expected in [2, 1] {
        let mut current = view(0);
        current.stable_end = expected;
        let request = ModelRequest {
            cache_session: Some(session.clone()),
            cache_attempt_limit: 1,
            ..Default::default()
        };
        let write = PreparedPromptCache::new(
            json!({}),
            &request,
            current.profile,
            policy(),
            session.plan(&current, &policy(), 1, 10),
        );
        assert_eq!(
            write
                .decision
                .endpoints
                .iter()
                .map(|p| p.end)
                .collect::<Vec<_>>(),
            [expected]
        );
        assert!(write.begin_attempt_at(10));
        write.observe_attempt(Some(&usage(0, 100)));
        write.finish(true, 10);
    }
    let client = ModelRequest {
        cache_session: Some(session.clone()),
        cache_attempt_limit: 1,
        ..Default::default()
    };
    let policy = policy();
    let mut known = view(0);
    known.growth_allowed = false;
    let mut one = known.clone();
    one.stable_end = 1;
    let read = PreparedPromptCache::new(
        json!({}),
        &client,
        one.profile,
        policy.clone(),
        session.plan(&one, &policy, 1, 20),
    );
    assert!(read.begin_attempt_at(20));
    read.observe_attempt(Some(&usage(150, 0)));
    read.finish(true, 20);

    let written = PreparedPromptCache::new(
        json!({}),
        &client,
        known.profile,
        policy.clone(),
        session.plan(&known, &policy, 1, 1_700_000),
    );
    assert_eq!(
        written
            .decision
            .endpoints
            .iter()
            .map(|p| p.end)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(written.begin_attempt_at(1_700_000));
    written.observe_attempt(Some(&usage(0, 1)));
    written.finish(true, 1_700_000);
    let mut expiries: Vec<_> = session
        .0
        .lock()
        .unwrap()
        .anchors
        .iter()
        .map(|a| (a.prefix.end, a.expires_ms))
        .collect();
    expiries.sort_unstable();
    assert_eq!(expiries, [(1, 1_800_010), (2, 1_800_010)]);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        201 * 250_000
    );
    assert!(!session.ledger().suspended);
    assert!(
        session
            .plan(&known, &policy, 1, 1_800_011)
            .endpoints
            .is_empty()
    );
}

#[test]
fn cold_empty_ledger_keeps_explicit_writes_paused() {
    let session = PromptCacheSession::restored(PromptCacheLedger::default());
    let next = prepared(&session, 0, 1);
    assert_eq!(next.decision.reason, "writes_suspended");
    assert!(next.decision.endpoints.is_empty());
    assert_eq!(session.ledger().premium_committed_or_reserved, 0);
}

#[test]
fn missing_attempt_usage_preserves_started_retry_reservations_and_pauses() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 3);
    let reserved = session.ledger().premium_committed_or_reserved;
    assert_eq!(reserved, 7_500_000_000);
    assert!(call.begin_attempt());
    call.observe_attempt(None);
    assert!(call.begin_attempt());
    call.observe_attempt(Some(&usage(1000, 100)));
    call.finish(true, 10);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        reserved / 3 * 2
    );
    assert!(session.ledger().suspended);
    assert!(prepared(&session, 1, 1).decision.endpoints.is_empty());
}

#[test]
fn delayed_read_only_retry_does_not_restart_an_earlier_writes_ttl() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 2);
    assert!(call.begin_attempt_at(0));
    call.observe_attempt(Some(&usage(0, 500)));
    assert!(call.begin_attempt_at(1_800_000));
    call.observe_attempt(Some(&usage(100, 0)));
    // The first attempt wrote at the start of this logical request. A
    // later read-only retry finishes after its whole 30-minute lifetime.
    call.finish(true, 1_800_001);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        500 * 250_000
    );
    let mut read_only = view(0);
    read_only.growth_allowed = false;
    let next = session.plan(&read_only, &policy(), 1, 1_800_002);
    assert!(
        next.endpoints.is_empty(),
        "expired write offered as a reusable prefix: {:?}",
        next.endpoints
    );
}

#[test]
fn overlapping_attempts_use_the_earliest_possible_write_start() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 2);
    assert!(call.begin_attempt_at(10));
    assert!(call.begin_attempt_at(1_790_000));
    call.observe_attempt(Some(&usage(0, 500)));
    call.observe_attempt(Some(&usage(100, 0)));
    call.finish(true, 1_800_011);
    assert!(session.0.lock().unwrap().anchors.is_empty());
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        500 * 250_000
    );
}

#[test]
fn a_confirmed_later_retry_write_uses_its_own_dispatch_time() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 2);
    assert!(call.begin_attempt_at(10));
    call.observe_attempt(Some(&usage(0, 500)));
    assert!(call.begin_attempt_at(1_790_000));
    call.observe_attempt(Some(&usage(0, 100)));
    call.finish(true, 1_800_001);
    let state = session.0.lock().unwrap();
    assert_eq!(state.anchors.len(), 1);
    assert_eq!(state.anchors[0].expires_ms, 3_590_000);
    assert_eq!(state.ledger.premium_committed_or_reserved, 600 * 250_000);
}

#[test]
fn complete_attempt_buckets_settle_once_including_failed_attempts() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 3);
    for u in [usage(0, 500), usage(500, 100)] {
        assert!(call.begin_attempt());
        call.observe_attempt(Some(&u));
    }
    call.finish(true, 0);
    call.finish(true, 1);
    assert_eq!(
        session.ledger().premium_committed_or_reserved,
        600 * 250_000
    );
    assert!(!call.begin_attempt());
}

#[test]
fn aborted_future_never_refunds_unobserved_attempt() {
    let session = PromptCacheSession::default();
    let reserved = {
        let call = prepared(&session, 0, 1);
        assert!(call.begin_attempt());
        session.ledger().premium_committed_or_reserved
    };
    assert!(session.ledger().suspended);
    assert_eq!(session.ledger().premium_committed_or_reserved, reserved);
    assert!(!session.0.lock().unwrap().active);
}

#[test]
fn write_budget_excludes_markers_without_changing_request_content() {
    let session = PromptCacheSession::default();
    let mut p = policy();
    p.task_premium_budget_microunits = 1;
    let v = view(0);
    let before = format!("{v:?}");
    let d = session.plan(&v, &p, 1, 0);
    assert!(d.endpoints.is_empty());
    assert_eq!(d.reason, "write_budget_excluded");
    assert_eq!(before, format!("{v:?}"));
    assert_eq!(session.ledger().bootstrap_requests, 0);
}

#[test]
fn cold_restore_preserves_cost_and_cannot_rebootstrap() {
    let session = PromptCacheSession::default();
    let call = prepared(&session, 0, 1);
    assert!(call.begin_attempt());
    call.observe_attempt(Some(&usage(0, 700)));
    call.finish(true, 0);
    let encoded = serde_json::to_vec(&session.ledger()).unwrap();
    let restored = PromptCacheSession::restored(serde_json::from_slice(&encoded).unwrap());
    assert_eq!(
        restored.ledger().premium_committed_or_reserved,
        700 * 250_000
    );
    assert!(prepared(&restored, 1, 1).decision.endpoints.is_empty());
    assert!(restored.0.lock().unwrap().anchors.is_empty());
}

#[test]
fn live_restore_retains_cost_floor_across_late_settlement_and_request_drop() {
    for begun in [false, true] {
        let session = PromptCacheSession::default();
        let pending = prepared(&session, 0, 3);
        let reserved = session.ledger().premium_committed_or_reserved;
        if begun {
            assert!(pending.begin_attempt());
        }
        session.retain_ledger_after_restore(&PromptCacheLedger::default());
        if begun {
            pending.observe_attempt(Some(&usage(0, 700)));
            pending.finish(true, 1);
        }
        drop(pending);
        assert_eq!(session.ledger().premium_committed_or_reserved, reserved);
        assert_eq!(session.ledger().bootstrap_requests, 1);
        assert!(session.ledger().suspended);
        assert!(session.0.lock().unwrap().anchors.is_empty());
        assert!(prepared(&session, 1, 1).decision.endpoints.is_empty());
        let incoming = PromptCacheLedger {
            premium_committed_or_reserved: reserved + 100,
            bootstrap_requests: 2,
            ..session.ledger()
        };
        session.retain_ledger_after_restore(&incoming);
        assert_eq!(
            session.ledger().premium_committed_or_reserved,
            reserved + 100
        );
        session.retain_ledger_after_restore(&PromptCacheLedger::default());
        assert_eq!(
            session.ledger().premium_committed_or_reserved,
            reserved + 100
        );
        assert_eq!(session.ledger().bootstrap_requests, 2);
    }
}

#[test]
fn three_confirmed_write_misses_stop_optional_writes() {
    let session = PromptCacheSession::default();
    for round in 0..3 {
        let c = prepared(&session, round, 1);
        assert!(!c.decision.endpoints.is_empty());
        assert!(c.begin_attempt());
        c.observe_attempt(Some(&usage(0, 1000)));
        c.finish(true, round as u64);
    }
    assert!(session.ledger().suspended);
    assert!(prepared(&session, 3, 1).decision.endpoints.is_empty());
}

#[test]
fn invalid_ttl_or_conflicting_usage_cannot_train_or_refund() {
    for case in 0..5 {
        let session = PromptCacheSession::default();
        let c = prepared(&session, 0, 1);
        let reserved = session.ledger().premium_committed_or_reserved;
        let mut u = usage(1000, 300);
        match case {
            0 => u.cache_write_tokens_by_ttl.as_mut().unwrap().ttl_30m_tokens = None,
            1 => u.cache_write_tokens_by_ttl.as_mut().unwrap().ttl_12h_tokens = Some(1),
            2 => u.input_tokens = Some(100),
            3 => u.cache_accounting_invalid = true,
            _ => u.cache_read_conflict = crate::CacheReadConflict::from_aliases(Some(0), Some(80)),
        }
        assert!(c.begin_attempt());
        c.observe_attempt(Some(&u));
        c.finish(true, 0);
        assert!(session.ledger().suspended);
        assert_eq!(session.ledger().premium_committed_or_reserved, reserved);
        assert!(session.0.lock().unwrap().anchors.is_empty());
    }
}

#[test]
fn an_observed_zero_write_needs_no_ttl_split_to_settle_the_cache_budget() {
    for buckets in [
        None,
        Some(Box::new(crate::CacheWriteTokensByTtl::default())),
    ] {
        let session = PromptCacheSession::default();
        let call = prepared(&session, 0, 1);
        assert!(call.begin_attempt());
        let mut reported = usage(1500, 0);
        reported.cache_write_tokens_by_ttl = buckets;
        call.observe_attempt(Some(&reported));
        call.finish(true, 10);
        assert_eq!(session.ledger().premium_committed_or_reserved, 0);
        assert!(!session.ledger().suspended);
        assert!(!prepared(&session, 1, 1).decision.endpoints.is_empty());
    }
}

#[test]
fn missing_total_or_conflicting_zero_write_stays_unsettled() {
    for case in 0..3 {
        let session = PromptCacheSession::default();
        let call = prepared(&session, 0, 1);
        let reserve = session.ledger().premium_committed_or_reserved;
        let mut reported = usage(1500, 0);
        match case {
            0 => reported.cache_write_input_tokens = None,
            1 => {
                reported
                    .cache_write_tokens_by_ttl
                    .as_mut()
                    .unwrap()
                    .ttl_30m_tokens = Some(1)
            }
            _ => {
                reported
                    .cache_write_tokens_by_ttl
                    .as_mut()
                    .unwrap()
                    .ttl_12h_tokens = Some(1)
            }
        }
        assert!(call.begin_attempt());
        call.observe_attempt(Some(&reported));
        call.finish(true, 10);
        assert!(session.ledger().suspended);
        assert_eq!(session.ledger().premium_committed_or_reserved, reserve);
    }
}

#[test]
fn long_sequence_metadata_is_bounded_and_price_change_cannot_reset_budget() {
    let session = PromptCacheSession::default();
    for round in 0..100 {
        let c = prepared(&session, round, 1);
        assert!(c.begin_attempt());
        c.observe_attempt(Some(&usage(1000, 10)));
        c.finish(true, round as u64);
    }
    {
        let s = session.0.lock().unwrap();
        assert!(s.anchors.len() <= 8);
        assert!(s.history.survival.len() <= 32);
        assert!(s.costs.len() <= 8);
        assert!(s.ledger.bootstrap_requests <= 2);
    }
    let spent = session.ledger().premium_committed_or_reserved;
    let mut p = policy();
    p.task_premium_budget_microunits *= 2;
    assert!(session.plan(&view(100), &p, 1, 100).endpoints.is_empty());
    assert_eq!(session.ledger().premium_committed_or_reserved, spent);
    assert!(session.ledger().suspended);
}

fn input(layout: PromptLayout) -> ModelInput {
    ModelInput {
        layout,
        system_policy: vec![ModelMessage::system("standing policy")],
        turn_frame: TurnFrame::new("complete current instruction"),
        context_frame: vec![ModelMessage::user("external evidence")],
        turn_checkpoint: Some(TurnCheckpoint {
            compacted_exchanges: 4,
            receipts: vec!["exact receipt".into()],
        }),
        current_state_frame: vec![ModelMessage::user("current catalog")],
        focus_frame: Some("current progress".into()),
        tool_schemas: vec![ToolSpec {
            name: "fs.read".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn protocol_layout_moves_typed_layers_and_preserves_every_message() {
    let old = input(PromptLayout::CurrentStateLast);
    let new = input(PromptLayout::ProtocolBeforeContext);
    let multiset = |messages: Vec<ModelMessage>| {
        let mut v: Vec<_> = messages
            .iter()
            .map(|m| serde_json::to_string(m).unwrap())
            .collect();
        v.sort();
        v
    };
    assert_eq!(multiset(old.into_messages()), multiset(new.into_messages()));
    let request = new.into_request(json!({}), Default::default());
    assert_eq!(request.messages[1].content, "complete current instruction");
    assert!(request.messages[2].content.contains("exact receipt"));
    assert_eq!(request.messages.last().unwrap().content, "current progress");
    assert_eq!(request.protocol_reuse_boundary().unwrap().protocol_end(), 2);
    assert!(request.prompt_reuse_boundary().is_none());
}

#[test]
fn stale_protocol_proof_drops_without_losing_current_payload() {
    let request =
        input(PromptLayout::ProtocolBeforeContext).into_request(json!({}), Default::default());
    let mut suffix = request.clone();
    suffix.messages[3].content = "new evidence".into();
    assert_eq!(
        request.protocol_reuse_boundary(),
        suffix.protocol_reuse_boundary()
    );
    let mut changed = request.clone();
    changed.messages[1].content.push_str(" changed directive");
    assert!(changed.protocol_reuse_boundary().is_none());
    assert!(changed.messages[1].content.ends_with("changed directive"));
    let mut tools = request.clone();
    tools.tools[0].description = "changed".into();
    assert!(tools.protocol_reuse_boundary().is_none());
    let mut role = request;
    role.messages[1].role = crate::ModelRole::Assistant;
    assert!(role.protocol_reuse_boundary().is_none());
}

#[test]
fn incomplete_tool_group_cannot_be_declared_reusable_and_opaque_sets_fence() {
    let call = ToolCall {
        id: "a".into(),
        name: "fs.read".into(),
        arguments: json!({}),
    };
    let mut request = ModelRequest {
        messages: vec![
            ModelMessage::system("policy"),
            ModelMessage::user("goal"),
            ModelMessage::assistant_tool_calls(vec![call]),
            ModelMessage::tool_result("a", "fs.read", "exact data"),
        ],
        ..Default::default()
    };
    request.bind_protocol_reuse_boundary(1, 3);
    assert!(request.protocol_reuse_boundary().is_none());
    request.messages[2].response_state = Some(ModelResponseState {
        protocol: "fixture".into(),
        provider_key: "fixture".into(),
        items: vec![json!({"type":"reasoning","encrypted_content":"opaque"})],
        estimated_input_tokens: None,
        phase: None,
        omitted_reason: None,
    });
    request.bind_protocol_reuse_boundary(1, 4);
    assert_eq!(request.protocol_reuse_boundary().unwrap().stable_end(), 2);
}

#[test]
fn prepared_state_is_not_serialized_or_printed_and_mutations_invalidate_seal() {
    let session = PromptCacheSession::default();
    let c = Arc::new(prepared(&session, 0, 1));
    let mut request = ModelRequest {
        cache_session: Some(session),
        cache_attempt_limit: 1,
        prepared_cache: Some(c.clone()),
        ..Default::default()
    };
    assert!(c.matches(&request, view(0).profile));
    let json = serde_json::to_string(&request).unwrap();
    assert!(!json.contains("cache_session"));
    assert!(!json.contains("prepared_cache"));
    request.messages.push(ModelMessage::user("changed"));
    assert!(!c.matches(&request, view(0).profile));
    assert!(!format!("{c:?}").contains("payload"));
}
