//! Bounded cache advice and conservative cost bookkeeping. No task, evidence,
//! permission, scheduler, model-output cache, or remote KV authority lives here.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ContentDigest, ModelRequest, ModelUsage};

const SCALE: u64 = 1_000_000;
const ANCHORS: usize = 8;
const HISTORY: usize = 32;
const COST_WINDOW: usize = 8;

/// Explicit, confirmed pricing and bounds. No defaults inferred from a model
/// alias. Money can be converted by the host using its confirmed input price;
/// these units are millionths of an ordinary-input token's price.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCachePolicy {
    pub read_rate_ppm: u32,
    pub write_rate_ppm: u32,
    pub hit_probability_lower_ppm: u32,
    /// Full provider input ceiling: conservative even if only a short prefix
    /// is marked. This is not a byte-to-token guess or an expected hit discount.
    pub input_ceiling_tokens: u64,
    pub task_premium_budget_microunits: u64,
    pub max_prefix_bytes: usize,
    /// Local admission heuristic only, NOT a provider token threshold.
    pub min_prefix_bytes: usize,
}

impl PromptCachePolicy {
    pub fn validate(&self) -> Result<(), String> {
        if self.read_rate_ppm > SCALE as u32
            || self.write_rate_ppm < SCALE as u32
            || self.write_rate_ppm > 10 * SCALE as u32
            || self.hit_probability_lower_ppm > SCALE as u32
            || self.input_ceiling_tokens == 0
            || self.input_ceiling_tokens > 10_000_000
            || self.max_prefix_bytes == 0
            || self.max_prefix_bytes > 64 * 1024 * 1024
            || self.min_prefix_bytes > self.max_prefix_bytes
            || self.task_premium_budget_microunits == 0
        {
            return Err("invalid adaptive cache rates or bounds".into());
        }
        Ok(())
    }

    fn worthwhile(&self, probability: f64) -> bool {
        probability * f64::from(self.hit_probability_lower_ppm) / SCALE as f64
            * (1.0 - f64::from(self.read_rate_ppm) / SCALE as f64)
            > f64::from(self.write_rate_ppm) / SCALE as f64 - 1.0 + 0.10
    }
}

/// The only checkpointed part. Reservations include unknown attempts and
/// cannot be refunded by a later hit. Restores always start with writes paused:
/// a checkpoint cannot prove no later uncheckpointed request was charged.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptCacheLedger {
    pub premium_committed_or_reserved: u64,
    pub bootstrap_requests: u8,
    pub suspended: bool,
    pub profile: Option<ContentDigest>,
}

impl PromptCacheLedger {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachePrefix {
    /// End-exclusive wire item position, never a common-message index.
    pub end: usize,
    pub bytes: usize,
    pub seal: ContentDigest,
}

#[derive(Debug, Clone)]
pub struct CachePreparedView {
    pub profile: ContentDigest,
    pub eligible: Vec<CachePrefix>,
    pub static_end: usize,
    pub stable_end: usize,
    pub growth_allowed: bool,
}

#[derive(Debug, Clone)]
struct Anchor {
    profile: ContentDigest,
    prefix: CachePrefix,
    expires_ms: u64,
}

#[derive(Debug, Default)]
struct SessionState {
    ledger: PromptCacheLedger,
    retained_premium_floor: u64,
    anchors: VecDeque<Anchor>,
    history: PrefixHistory,
    costs: VecDeque<(u64, u64)>,
    write_misses: u8,
    active: bool,
    restored: bool,
}

#[derive(Debug, Clone, Default)]
struct PrefixHistory {
    survival: VecDeque<bool>,
    static_survival: VecDeque<bool>,
    previous: Option<CachePrefix>,
    previous_static: Option<CachePrefix>,
    growth_probes: VecDeque<CachePrefix>,
    growth_cooldown: u8,
    profile: Option<ContentDigest>,
}

/// Owned by one existing Runtime Task. Clones share the live controller;
/// checkpointing explicitly snapshots only the small ledger above.
#[derive(Debug, Clone, Default)]
pub struct PromptCacheSession(Arc<Mutex<SessionState>>);

#[derive(Debug, Clone)]
pub struct CacheDecision {
    pub endpoints: Vec<CachePrefix>,
    pub reserved_premium: u64,
    pub reason: &'static str,
    profile: ContentDigest,
    planned_at_ms: u64,
    active: bool,
    history: Option<PrefixHistory>,
}

fn push_bounded<T>(queue: &mut VecDeque<T>, value: T, cap: usize) {
    if queue.len() == cap {
        queue.pop_front();
    }
    queue.push_back(value);
}

fn wilson(history: &VecDeque<bool>) -> f64 {
    let n = history.len() as f64;
    if n == 0.0 {
        return 0.0;
    }
    let rate = history.iter().filter(|v| **v).count() as f64 / n;
    let z: f64 = 1.645;
    (rate + z * z / (2.0 * n) - z * (rate * (1.0 - rate) / n + z * z / (4.0 * n * n)).sqrt())
        / (1.0 + z * z / n)
}

impl PromptCacheSession {
    pub fn restored(mut ledger: PromptCacheLedger) -> Self {
        if !ledger.is_empty() {
            ledger.suspended = true;
        }
        ledger.bootstrap_requests = ledger.bootstrap_requests.min(2);
        Self(Arc::new(Mutex::new(SessionState {
            ledger,
            restored: true,
            ..Default::default()
        })))
    }

    pub fn ledger(&self) -> PromptCacheLedger {
        self.0
            .lock()
            .map(|s| s.ledger.clone())
            .unwrap_or(PromptCacheLedger {
                suspended: true,
                premium_committed_or_reserved: u64::MAX,
                ..Default::default()
            })
    }

    /// Reconcile an explicit Runtime restore with the same live Task owner.
    /// Pending retry clones keep this session, so late settlement also sees
    /// the conservative floor. Restore cannot establish remote residency.
    pub fn retain_ledger_after_restore(&self, checkpoint: &PromptCacheLedger) {
        let Ok(mut state) = self.0.lock() else { return };
        state.ledger.premium_committed_or_reserved = state
            .ledger
            .premium_committed_or_reserved
            .max(checkpoint.premium_committed_or_reserved);
        state.retained_premium_floor = state.ledger.premium_committed_or_reserved;
        state.ledger.bootstrap_requests = state
            .ledger
            .bootstrap_requests
            .max(checkpoint.bootstrap_requests)
            .min(2);
        state.ledger.profile = state.ledger.profile.or(checkpoint.profile);
        state.ledger.suspended = true;
        state.restored = true;
        state.anchors.clear();
    }

    pub fn plan(
        &self,
        view: &CachePreparedView,
        policy: &PromptCachePolicy,
        attempts: u32,
        now_ms: u64,
    ) -> CacheDecision {
        let empty = |reason| CacheDecision {
            endpoints: vec![],
            reserved_premium: 0,
            reason,
            profile: view.profile,
            planned_at_ms: now_ms,
            active: false,
            history: None,
        };
        let Ok(mut state) = self.0.lock() else {
            return empty("state_unavailable");
        };
        if policy.validate().is_err() {
            return empty("invalid_profile");
        }
        if state.restored {
            state.ledger.suspended = true;
        }
        if state.ledger.suspended {
            return empty("writes_suspended");
        }
        if state.active {
            return empty("request_in_flight");
        }
        // The price policy cannot reset a task's budget. Rendering/profile
        // churn is tracked separately and simply invalidates prefix seals.
        let policy_id =
            ContentDigest::sha256_bytes(&serde_json::to_vec(policy).expect("fixed policy"));
        if state.ledger.profile.is_some_and(|old| old != policy_id) {
            state.ledger.suspended = true;
            return empty("price_profile_changed");
        }
        state.ledger.profile = Some(policy_id);
        let within_byte_limits = |p: &CachePrefix| {
            (policy.min_prefix_bytes..=policy.max_prefix_bytes).contains(&p.bytes)
        };
        let matches = |p: &CachePrefix| {
            p.end <= view.stable_end && within_byte_limits(p) && view.eligible.contains(p)
        };
        // A tool or rendering profile can change for one round and then
        // return. Keep the bounded candidates until expiry and only offer
        // them when both the profile and the exact prefix match this wire.
        state.anchors.retain(|a| a.expires_ms > now_ms);
        let matches_anchor = |a: &Anchor| a.profile == view.profile && matches(&a.prefix);
        // Plan against the settled history and the proposed transition.
        // A candidate rejected during local admission must not become part
        // of the provider prefix history or erase the last confirmed shape.
        let mut history = if state.history.profile == Some(view.profile) {
            state.history.clone()
        } else {
            PrefixHistory::default()
        };
        if let Some(old) = &history.previous {
            push_bounded(&mut history.survival, matches(old), HISTORY);
        }
        if let Some(old) = &history.previous_static {
            push_bounded(&mut history.static_survival, matches(old), HISTORY);
        }
        let static_prefix = view
            .eligible
            .iter()
            .rev()
            .find(|p| p.end <= view.static_end.min(view.stable_end) && within_byte_limits(p))
            .cloned();
        let new_prefix = view
            .eligible
            .iter()
            .rev()
            .find(|p| p.end <= view.stable_end && within_byte_limits(p))
            .cloned();
        let old = state
            .anchors
            .iter()
            .filter(|a| matches_anchor(a))
            .max_by_key(|a| a.prefix.end)
            .map(|a| a.prefix.clone());
        let bootstrap =
            state.ledger.bootstrap_requests < 2 && view.growth_allowed && policy.worthwhile(1.0);
        let read_worthwhile = u64::from(policy.hit_probability_lower_ppm)
            * u64::from(policy.write_rate_ppm - policy.read_rate_ppm)
            > u64::from(policy.write_rate_ppm - SCALE as u32) * SCALE;
        let mut points = Vec::new();
        let mut add = |point: Option<CachePrefix>| {
            if let Some(p) = point
                && !points.contains(&p)
            {
                points.push(p);
            }
        };
        let static_known = static_prefix.as_ref().is_some_and(|p| {
            state
                .anchors
                .iter()
                .any(|a| matches_anchor(a) && &a.prefix == p)
        });
        if static_known && read_worthwhile
            || bootstrap
            || view.growth_allowed && policy.worthwhile(wilson(&history.static_survival))
        {
            add(static_prefix.clone());
        }
        if read_worthwhile {
            add(old);
        }
        if bootstrap || view.growth_allowed && policy.worthwhile(wilson(&history.survival)) {
            add(new_prefix.clone());
        }
        points.sort_by_key(|p| p.end);
        // Reuse a confirmed prefix while the intended new point is moving.
        // Some backends only look up the points offered on this request.
        // Once the frontier settles, try a new point in isolation so an
        // aggregate pure write can confirm precisely that point.
        let confirmed = |point: &CachePrefix| {
            state
                .anchors
                .iter()
                .any(|anchor| matches_anchor(anchor) && &anchor.prefix == point)
        };
        history.growth_cooldown = history.growth_cooldown.saturating_sub(1);
        let mut tried_growth = None;
        if points.last().is_some_and(|point| !confirmed(point)) {
            let deepest = points.pop().expect("one unconfirmed point");
            points.retain(confirmed);
            if let Some(anchor) = points.last() {
                let previously_sent = history.previous.as_ref();
                let settled_growth = previously_sent == Some(&deepest);
                // During steady append, try the previous complete boundary
                // once its exact bytes have survived continued growth and
                // it materially deepens the current anchor. The probe uses
                // one marker, so even mixed feedback cannot renew two points.
                let long_growth = history.growth_cooldown == 0
                    && history
                        .survival
                        .iter()
                        .rev()
                        .take(5)
                        .filter(|same| **same)
                        .count()
                        == 5;
                let probe = previously_sent.filter(|candidate| {
                    candidate.end > anchor.end
                        && matches(candidate)
                        && !history.growth_probes.contains(candidate)
                        && (settled_growth
                            || long_growth
                                && candidate.bytes >= anchor.bytes.saturating_add(anchor.bytes / 2))
                });
                if let Some(probe) = probe {
                    tried_growth = Some(probe.clone());
                    points.clear();
                    points.push(probe.clone());
                }
            } else {
                points.push(deepest);
            }
        } else {
            points.retain(confirmed);
        }
        let reserve = if points.is_empty() {
            Some(0)
        } else {
            policy
                .input_ceiling_tokens
                .checked_mul(u64::from(policy.write_rate_ppm) - SCALE)
                .and_then(|p| p.checked_mul(u64::from(attempts.max(1))))
        };
        let mut reason = "rolling_prefix";
        let reserve = match reserve {
            Some(r)
                if state
                    .ledger
                    .premium_committed_or_reserved
                    .checked_add(r)
                    .is_some_and(|total| total <= policy.task_premium_budget_microunits) =>
            {
                r
            }
            _ => {
                points.clear();
                reason = "write_budget_excluded";
                0
            }
        };
        if bootstrap
            && points.iter().any(|p| {
                !state
                    .anchors
                    .iter()
                    .any(|a| matches_anchor(a) && &a.prefix == p)
            })
        {
            state.ledger.bootstrap_requests += 1;
            reason = "bounded_bootstrap";
        }
        if let Some(probe) = tried_growth.filter(|probe| points.contains(probe)) {
            push_bounded(&mut history.growth_probes, probe, ANCHORS);
            history.growth_cooldown = 5;
        }
        state.ledger.premium_committed_or_reserved += reserve;
        state.active = true;
        history.previous = new_prefix;
        history.previous_static = static_prefix;
        history.profile = Some(view.profile);
        CacheDecision {
            endpoints: points,
            reserved_premium: reserve,
            reason,
            profile: view.profile,
            planned_at_ms: now_ms,
            active: true,
            history: Some(history),
        }
    }

    fn finish(
        &self,
        decision: &CacheDecision,
        attempt_limit: u32,
        feedback: &AttemptFeedback,
        success: bool,
        now_ms: u64,
    ) {
        if !decision.active {
            return;
        }
        let Ok(mut state) = self.0.lock() else { return };
        state.active = false;
        let written = !decision.endpoints.is_empty();
        let limit = u64::from(attempt_limit.max(1));
        // Only the local terminal hook knows which retry slots never began.
        // Releasing those is not a refund for an uncertain remote attempt.
        if u64::from(feedback.attempts) > limit
            || feedback.observed > feedback.attempts
            || !decision.reserved_premium.is_multiple_of(limit)
        {
            state.ledger.suspended = true;
            return;
        }
        let retained = (decision.reserved_premium / limit) * u64::from(feedback.attempts);
        let unused = decision.reserved_premium - retained;
        let Some(balance) = state
            .ledger
            .premium_committed_or_reserved
            .checked_sub(unused)
        else {
            state.ledger.suspended = true;
            return;
        };
        state.ledger.premium_committed_or_reserved = balance.max(state.retained_premium_floor);
        if feedback.attempts == 0 {
            if decision.reason == "bounded_bootstrap" && !state.restored {
                state.ledger.bootstrap_requests = state.ledger.bootstrap_requests.saturating_sub(1);
            }
            return;
        }
        if !feedback.complete || feedback.observed != feedback.attempts {
            if written {
                state.ledger.suspended = true;
            }
            return; // every started, uncertain attempt retains its reservation
        }
        if !written && (feedback.read > 0 || feedback.write > 0) {
            state.ledger.suspended = true;
            state.ledger.premium_committed_or_reserved = state
                .ledger
                .premium_committed_or_reserved
                .saturating_add(feedback.premium);
            return; // reported behavior contradicts the confirmed zero-point mode
        }
        if written {
            if feedback.premium > retained {
                state.ledger.suspended = true;
                state.ledger.premium_committed_or_reserved = state
                    .ledger
                    .premium_committed_or_reserved
                    .saturating_add(feedback.premium - retained);
                return;
            }
            state.ledger.premium_committed_or_reserved =
                (state.ledger.premium_committed_or_reserved - (retained - feedback.premium))
                    .max(state.retained_premium_floor);
        }
        push_bounded(
            &mut state.costs,
            (feedback.input, feedback.weighted),
            COST_WINDOW,
        );
        if feedback.read > 0 {
            state.write_misses = 0;
        } else if feedback.write > 0 {
            state.write_misses = state.write_misses.saturating_add(1);
        }
        let input: u128 = state.costs.iter().map(|x| u128::from(x.0)).sum();
        let cost: u128 = state.costs.iter().map(|x| u128::from(x.1)).sum();
        if state.write_misses >= 3
            || state.costs.len() == COST_WINDOW && cost * 100 > input * u128::from(SCALE) * 102
        {
            state.ledger.suspended = true;
        }
        if !success || state.ledger.suspended {
            return;
        }
        if let Some(history) = &decision.history {
            state.history.clone_from(history);
        }
        // Only a pure write on one explicit breakpoint identifies the written
        // prefix and its expiry. Mixed aggregate feedback leaves earlier
        // anchors untouched without inferring confirmation of a new point.
        let ([point], Some(started_at)) = (
            decision.endpoints.as_slice(),
            feedback.last_write_only_started_ms,
        ) else {
            return;
        };
        let expires_ms = started_at.saturating_add(1_800_000);
        if started_at > now_ms || expires_ms <= now_ms {
            return;
        }
        state
            .anchors
            .retain(|a| a.profile != decision.profile || a.prefix != *point);
        push_bounded(
            &mut state.anchors,
            Anchor {
                profile: decision.profile,
                prefix: point.clone(),
                expires_ms,
            },
            ANCHORS,
        );
    }
}

#[derive(Debug)]
struct AttemptFeedback {
    attempts: u32,
    observed: u32,
    outstanding_since_ms: u64,
    last_write_only_started_ms: Option<u64>,
    complete: bool,
    input: u64,
    read: u64,
    write: u64,
    weighted: u64,
    premium: u64,
    finished: bool,
}
impl Default for AttemptFeedback {
    fn default() -> Self {
        Self {
            attempts: 0,
            observed: 0,
            outstanding_since_ms: 0,
            last_write_only_started_ms: None,
            complete: true,
            input: 0,
            read: 0,
            write: 0,
            weighted: 0,
            premium: 0,
            finished: false,
        }
    }
}

/// One immutable prepared payload per logical request, shared by retry clones.
/// Debug and serde never reveal its body; it is discarded with the call.
pub struct PreparedPromptCache {
    payload: Value,
    request_seal: ContentDigest,
    provider_seal: ContentDigest,
    session: Option<PromptCacheSession>,
    policy: PromptCachePolicy,
    decision: CacheDecision,
    attempt_limit: u32,
    feedback: Mutex<AttemptFeedback>,
}
impl std::fmt::Debug for PreparedPromptCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedPromptCache")
            .field("decision", &self.decision.reason)
            .field("breakpoints", &self.decision.endpoints.len())
            .finish_non_exhaustive()
    }
}
impl PreparedPromptCache {
    pub fn new(
        payload: Value,
        request: &ModelRequest,
        provider_seal: ContentDigest,
        policy: PromptCachePolicy,
        decision: CacheDecision,
    ) -> Self {
        Self {
            payload,
            request_seal: request.cache_binding_digest(),
            provider_seal,
            session: request.cache_session.clone(),
            policy,
            decision,
            attempt_limit: request.cache_attempt_limit.max(1),
            feedback: Mutex::new(AttemptFeedback::default()),
        }
    }
    pub fn payload(&self) -> &Value {
        &self.payload
    }
    pub fn matches_session(&self, request: &ModelRequest) -> bool {
        match (&self.session, &request.cache_session) {
            (Some(prepared), Some(current)) => Arc::ptr_eq(&prepared.0, &current.0),
            (None, None) => true,
            _ => false,
        }
    }
    pub fn matches(&self, request: &ModelRequest, provider_seal: ContentDigest) -> bool {
        self.provider_seal == provider_seal
            && self.matches_session(request)
            && self.request_seal == request.cache_binding_digest()
    }
    pub fn begin_attempt(&self) -> bool {
        self.begin_attempt_at(self.decision.planned_at_ms)
    }

    /// Record dispatch in the planner's clock domain. Callers without an
    /// attempt clock use the earlier preparation time via `begin_attempt`.
    pub fn begin_attempt_at(&self, now_ms: u64) -> bool {
        let Ok(mut f) = self.feedback.lock() else {
            return false;
        };
        if f.finished || f.attempts >= self.attempt_limit {
            return false;
        }
        // Retry transports ordinarily settle each attempt before the next.
        // Unpaired callbacks share the earliest possible start of the group.
        f.outstanding_since_ms = if f.attempts == f.observed {
            now_ms
        } else {
            f.outstanding_since_ms.min(now_ms)
        };
        f.attempts += 1;
        true
    }
    /// Release an attempt slot that was confirmed never forwarded upstream
    /// (for example, a trusted local relay quota-wait pause). Must never be
    /// used for any attempt whose upstream dispatch or billing is uncertain.
    pub fn rollback_unforwarded_attempt(&self) {
        let Ok(mut f) = self.feedback.lock() else {
            return;
        };
        if f.finished || f.attempts <= f.observed {
            return;
        }
        f.attempts -= 1;
    }

    pub fn observe_attempt(&self, usage: Option<&ModelUsage>) {
        let Ok(mut f) = self.feedback.lock() else {
            return;
        };
        if f.finished {
            return;
        }
        f.observed = f.observed.saturating_add(1);
        if f.observed > f.attempts {
            f.complete = false;
            return;
        }
        let Some((input, read, write, weighted, premium)) =
            usage.and_then(|u| comparable_usage(u, &self.policy))
        else {
            f.complete = false;
            return;
        };
        let sums = (
            f.input.checked_add(input),
            f.read.checked_add(read),
            f.write.checked_add(write),
            f.weighted.checked_add(weighted),
            f.premium.checked_add(premium),
        );
        if let (Some(i), Some(r), Some(w), Some(c), Some(p)) = sums {
            f.input = i;
            f.read = r;
            f.write = w;
            f.weighted = c;
            f.premium = p;
            if write > 0 && read == 0 {
                f.last_write_only_started_ms = Some(f.outstanding_since_ms);
            }
        } else {
            f.complete = false;
        }
    }
    pub fn finish(&self, success: bool, now_ms: u64) {
        let Ok(mut f) = self.feedback.lock() else {
            return;
        };
        if f.finished {
            return;
        }
        f.finished = true;
        if let Some(session) = &self.session {
            session.finish(&self.decision, self.attempt_limit, &f, success, now_ms);
        }
    }
}

impl Drop for PreparedPromptCache {
    fn drop(&mut self) {
        // Aborted futures may never reach the normal completion hook.
        // Missing attempt feedback keeps its reservation and pauses writes.
        self.finish(false, 0);
    }
}

fn comparable_usage(
    u: &ModelUsage,
    policy: &PromptCachePolicy,
) -> Option<(u64, u64, u64, u64, u64)> {
    if u.cache_accounting_invalid || u.cache_read_conflict.is_some() {
        return None;
    }
    let (input, read, write) = (
        u.input_tokens?,
        u.cached_input_tokens?,
        u.cache_write_input_tokens?,
    );
    let buckets = u.cache_write_tokens_by_ttl.as_deref();
    let (short, long) = if write == 0 {
        // An observed zero has zero premium at every TTL. Missing empty
        // detail buckets cannot turn a fully observed read into unknown cost.
        (
            buckets.and_then(|b| b.ttl_30m_tokens).unwrap_or(0),
            buckets.and_then(|b| b.ttl_12h_tokens).unwrap_or(0),
        )
    } else {
        let buckets = buckets?;
        (buckets.ttl_30m_tokens?, buckets.ttl_12h_tokens?)
    };
    if input > policy.input_ceiling_tokens || long != 0 || short != write {
        return None;
    }
    let ordinary = input.checked_sub(read.checked_add(write)?)?;
    let weighted = ordinary
        .checked_mul(SCALE)?
        .checked_add(read.checked_mul(u64::from(policy.read_rate_ppm))?)?
        .checked_add(write.checked_mul(u64::from(policy.write_rate_ppm))?)?;
    Some((
        input,
        read,
        write,
        weighted,
        write.checked_mul(u64::from(policy.write_rate_ppm) - SCALE)?,
    ))
}

#[cfg(test)]
mod tests;

impl ModelRequest {
    pub fn cache_binding_digest(&self) -> ContentDigest {
        crate::model_cache::serialized_digest(&(self, self.cache_attempt_limit))
            .expect("fixed request")
    }
    pub fn finish_cache_request(&self, success: bool) {
        if let Some(prepared) = &self.prepared_cache {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
            prepared.finish(success, now);
        }
    }
}
