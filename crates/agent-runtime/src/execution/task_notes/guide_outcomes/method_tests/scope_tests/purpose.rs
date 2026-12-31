use super::*;
use crate::execution::task_notes::guide_outcomes::methods::Fit;
use agent_contracts::GuideMethodPurpose as Purpose;

mod calibration;
mod shelf;

fn declared() -> GuideMethod {
    let mut claim = plan();
    claim.cases[0].purpose = Some(Purpose::Behavior);
    claim
}

fn decision(rows: &[Outcome], q: &str, search: bool, fit: Option<Fit>) -> Outcome {
    let mut r = used(rows, q, search);
    r.method_use.as_mut().unwrap().fit = fit;
    assert!(r.valid());
    r
}

fn declared_pairs() -> Vec<Outcome> {
    let mut rows = vec![edit(&original(), &declared()).unwrap()];
    for (q, search) in [("a", true), ("b", true), ("b", false), ("a", false)] {
        rows.push(decision(&rows, q, search, Some(Fit::Apply)));
    }
    rows
}

#[test]
fn guide_method_requires_explicit_fit_for_adoption_aging_and_savings() {
    let mut rows = declared_pairs();
    let initial = transfer(&rows, "new");
    assert_eq!(initial.value.both_worked, 2);
    assert_eq!(initial.judgments.applied, 4);
    for (i, fit) in [
        Some(Fit::Different),
        Some(Fit::TraceCallers),
        Some(Fit::CheckException),
        Some(Fit::Verify),
        Some(Fit::Unsure),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        let mut extra = decision(&rows, &i.to_string(), i == 1, fit);
        if i == 2 {
            extra.feedback = Some(correction());
        }
        rows.push(extra);
    }
    let now = transfer(&rows, "try");
    assert_eq!(initial.value.related.stats(), now.value.related.stats());
    assert_eq!(initial.outcomes, now.outcomes);
    let judged = now.judgments;
    assert_eq!(
        [
            judged.different,
            judged.callers,
            judged.exception,
            judged.verify,
            judged.unsure,
            judged.silent
        ],
        [1; 6]
    );
    for q in ["c", "d"] {
        let offer = transfer(&rows, q).value.related.offer.unwrap();
        assert_eq!(offer.stage, Stage::Candidate);
        rows.push(decision(&rows, q, false, Some(Fit::Apply)));
    }
    assert_eq!(
        transfer(&rows, "other").value.related.offer.unwrap().stage,
        Stage::Supported
    );
    rows.last_mut().unwrap().feedback = Some(correction());
    let contrary = transfer(&rows, "other");
    assert!(contrary.value.related.offer.is_none());
    assert!(contrary.value.related.has_correction());
}

#[test]
fn guide_method_decline_cannot_form_a_control_or_manufacture_consensus() {
    let mut rows = vec![edit(&original(), &declared()).unwrap()];
    rows.push(decision(&rows, "same", true, Some(Fit::Apply)));
    rows.push(decision(&rows, "same", false, Some(Fit::Different)));
    rows.push(decision(&rows, "same", false, None));
    let review = transfer(&rows, "same");
    assert_eq!(review.value.both_worked, 0);
    assert!(review.value.read_first.is_none());
    assert_eq!(review.outcomes.unused, 0);
    assert_eq!(review.judgments.different, 1);
    rows[3].owner = rows[2].owner;
    let now = transfer(&rows, "same");
    assert_eq!(now.judgments.mixed, 1);
    assert_eq!(now.judgments.silent + now.judgments.different, 0);
}

#[test]
fn guide_method_alternate_focus_has_separate_evidence_and_history() {
    let mut claim = declared();
    let mut alt = claim.cases[0].clone();
    alt.alternate_focus = Some("backup".into());
    claim.cases.push(alt);
    assert!(claim.validate().is_ok());
    let mut rows = declared_pairs();
    // Only one original contained backup. It cannot support trace_uses.
    assert!(edit(&rows[0], &claim).is_none());
    rows[0]
        .grounding
        .as_mut()
        .unwrap()
        .terms
        .last_mut()
        .unwrap()
        .occurrences_in_files = 2;
    rows[0] = edit(&rows[0], &claim).unwrap();
    assert_eq!(transfer(&rows, "next").value.both_worked, 2);
    assert!(view(&rows, "next", &["lane", "backup", "alert"]).is_none());
    let alternate = view(&rows, "next", &["backup", "alert"]).unwrap();
    assert_eq!(alternate.value.both_worked, 0);
    let seen = alternate.exposure().unwrap();
    assert_eq!(seen.focus, token("backup"));
    assert_eq!(seen.purpose, Some(Purpose::Behavior));
    assert!(seen.related.is_none());
    assert!(view(&rows, "next", &["alert", "absent"]).is_none());
    claim.cases[2].purpose = Some(Purpose::Exception);
    assert!(claim.validate().is_err());
    claim.cases[0].purpose = Some(Purpose::Exception);
    rows[0] = edit(&rows[0], &claim).unwrap();
    assert_eq!(transfer(&rows, "next").judgments.applied, 0);
    assert_eq!(transfer(&rows, "next").value.both_worked, 0);
}

#[test]
fn guide_method_fit_restore_requires_a_real_scoped_batch() {
    let mut row = decision(&declared_pairs(), "next", false, Some(Fit::Apply));
    let current = serde_json::to_value(&row).unwrap();
    let round_trip: Outcome = serde_json::from_value(current.clone()).unwrap();
    assert!(round_trip.valid());
    let mut invalid = current;
    invalid["method_use"]["fit"] = serde_json::json!("worked");
    assert!(serde_json::from_value::<Outcome>(invalid).is_err());
    let mut claim = serde_json::to_value(declared()).unwrap();
    claim["cases"][0]["purpose"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<GuideMethod>(claim).is_err());
    row.method_use.as_mut().unwrap().purpose = None;
    assert!(!row.valid());
    row = round_trip;
    row.grounding.as_mut().unwrap().terms.pop();
    assert!(!row.valid());
    row.grounding.as_mut().unwrap().terms.push(term("alert"));
    row.grounding.as_mut().unwrap().together = false;
    assert!(!row.valid());
}

#[test]
fn guide_method_revised_fit_is_only_a_downgrade_after_a_verified_search() {
    let mut rows = declared_pairs();
    let mut sample = decision(&rows, "revisited", true, Some(Fit::Apply));
    sample.method_use.as_mut().unwrap().after_read = Some(Fit::CheckException);
    assert!(sample.valid());
    rows.push(sample.clone());
    let review = transfer(&rows, "other");
    assert_eq!(review.judgments.changed_after_read, 1);
    assert_eq!(review.judgments.exception, 1);
    assert_eq!(review.judgments.applied, 4);
    assert_eq!(review.value.related.stats().unwrap().searched, 0);
    for changed in [Fit::Apply, Fit::Unsure, Fit::Verify, Fit::Different] {
        let mut invalid = sample.clone();
        invalid.method_use.as_mut().unwrap().after_read = Some(changed);
        assert!(!invalid.valid());
    }
    sample.method_use.as_mut().unwrap().fit = Some(Fit::Different);
    assert!(!sample.valid());
    sample.method_use.as_mut().unwrap().fit = Some(Fit::Apply);
    sample.grounding.as_mut().unwrap().terms[0].traced = false;
    assert!(!sample.valid());
}

#[test]
fn guide_method_alternate_needs_one_active_shared_contribution_and_an_exact_field_set() {
    let candidate = || {
        let mut src = original();
        src.grounding
            .as_mut()
            .unwrap()
            .terms
            .last_mut()
            .unwrap()
            .occurrences_in_files = 2;
        let mut claim = declared();
        let mut extra = claim.cases[0].clone();
        extra.alternate_focus = Some("backup".into());
        claim.cases.push(extra);
        let r = edit(&src, &claim).unwrap();
        (
            r.owner,
            TaskNotes {
                guide_outcomes: History(VecDeque::from([r])),
                ..Default::default()
            },
        )
    };
    let current = TaskNotes::default();
    let reader = TaskId::new();
    let (a, mut x) = candidate();
    let (b, y) = candidate();
    let key = x.samples(a)[0].key;
    let name = token("backup");
    let scope = methods::signature([name, token("alert")]);
    let lookup = |tasks: Vec<(TaskId, &TaskNotes)>| {
        Study::alternate_key(reader, &current, tasks.into_iter(), name, scope)
    };
    assert_eq!(lookup(vec![(a, &x)]), Some(key));
    assert!(lookup(vec![(a, &x), (b, &y)]).is_none());
    assert!(
        Study::alternate_key(
            reader,
            &current,
            std::iter::once((a, &x)),
            name,
            methods::signature([name])
        )
        .is_none()
    );
    let menu = x.guide_outcomes.menu(a, key, false).unwrap();
    x.prepare_method_control(x.samples(a)[0], menu, OperationId::new(), Status::Paused)
        .unwrap()
        .install(&mut x);
    assert!(lookup(vec![(a, &x)]).is_none());
    assert_eq!(lookup(vec![(a, &x), (b, &y)]), Some(y.samples(b)[0].key));
    assert!(lookup(std::iter::repeat_n((a, &x), 32).chain([(b, &y)]).collect()).is_none());
}
