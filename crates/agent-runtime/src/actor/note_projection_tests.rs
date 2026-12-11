//! Historical note provenance follows the message admitted to the actual request.
use super::*;
use crate::prompt::{ProjectedNoteRevision, ProtocolBodyAssemblyStats};

fn optional_note(
    prefix: &str,
    id: &str,
    revision: u64,
    matched: bool,
    status_shown: bool,
) -> FinalPackView {
    let mut message = ModelMessage::user(format!("Historical claim from {id} revision {revision}"));
    message.name = Some("task_notes".into());
    let input = ModelInput {
        context_frame: vec![ModelMessage::user(prefix), message],
        ..Default::default()
    };
    let mut stats = ProtocolBodyAssemblyStats::default();
    stats.task_notes_context_index = Some(1);
    stats.projected_note_revisions.push(ProjectedNoteRevision {
        id: id.into(),
        revision,
        matched,
        status_shown,
    });
    FinalPackView::new(input, stats)
}

#[test]
fn restored_history_uses_the_actual_claim_and_its_exact_revision_in_both_views() {
    let mut pack = FinalPackInputs {
        actual: optional_note("original", "dispatch", 2, true, false),
        counterfactual: Some(optional_note("diagnostic", "billing", 3, false, true)),
    };
    let actual_message = pack.actual.input.context_frame[1].clone();

    let deferred = pack.take_task_notes().expect("optional note");
    for view in pack.views_mut() {
        assert_eq!(view.input.context_frame.len(), 1);
        assert!(view.body_cache_stats.projected_note_revisions.is_empty());
        assert_eq!(view.total, assembled_input_total(&view.input));
    }
    assert_eq!(
        pack.restore_task_notes(deferred, 10_000),
        Some(actual_message.clone())
    );
    for view in pack.views_mut() {
        assert_eq!(view.input.context_frame.last(), Some(&actual_message));
        let refs = &view.body_cache_stats.projected_note_revisions;
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].id, "dispatch");
        assert_eq!(refs[0].revision, 2);
        assert!(refs[0].matched);
        assert!(!refs[0].status_shown);
        assert_eq!(view.total, assembled_input_total(&view.input));
    }
}

#[test]
fn a_diagnostic_only_note_cannot_supply_an_actual_deferred_claim() {
    let mut external = ModelMessage::user("Historical claim from billing revision 3");
    external.name = Some("task_notes".into());
    let input = ModelInput {
        context_frame: vec![external.clone()],
        ..Default::default()
    };
    let mut pack = FinalPackInputs {
        actual: FinalPackView::new(input, Default::default()),
        counterfactual: Some(optional_note("diagnostic", "billing", 3, true, true)),
    };
    assert!(pack.take_task_notes().is_none());
    assert_eq!(pack.actual.input.context_frame, [external]);
    assert!(
        pack.actual
            .body_cache_stats
            .projected_note_revisions
            .is_empty()
    );
}

#[test]
fn a_deferred_history_comparison_restores_once_in_current_state_if_it_fits() {
    let mut actual = optional_note("base", "route", 2, true, true);
    let message = actual.input.context_frame.pop().unwrap();
    actual.input.current_state_frame.push(message.clone());
    actual.body_cache_stats.task_notes_context_index = None;
    actual.body_cache_stats.optional_task_notes_state_index = Some(0);
    actual.total = assembled_input_total(&actual.input);
    let mut pack = FinalPackInputs {
        actual,
        counterfactual: None,
    };
    let limit = pack.actual.total;
    let notes = pack.take_task_notes().unwrap();
    assert!(pack.actual.input.current_state_frame.is_empty());
    assert!(
        pack.actual
            .body_cache_stats
            .projected_note_revisions
            .is_empty()
    );
    // Restored state is already included in the mirrored late-state suffix.
    assert!(pack.restore_task_notes(notes, limit).is_none());
    assert_eq!(pack.actual.input.current_state_frame, [message]);
    assert_eq!(
        pack.actual.body_cache_stats.projected_note_revisions[0].revision,
        2
    );
    let notes = pack.take_task_notes().unwrap();
    pack.restore_task_notes(notes, 0);
    assert!(
        pack.actual
            .body_cache_stats
            .projected_note_revisions
            .is_empty()
    );
    assert!(pack.actual.input.current_state_frame.is_empty());
}

#[test]
fn lack_of_room_in_either_view_drops_both_history_text_and_provenance() {
    let mut pack = FinalPackInputs {
        actual: optional_note("short", "dispatch", 2, true, false),
        counterfactual: Some(optional_note(
            &"longer ".repeat(100),
            "billing",
            1,
            true,
            true,
        )),
    };
    let actual_budget = pack.actual.total;
    let deferred = pack.take_task_notes().expect("optional note");
    assert!(pack.restore_task_notes(deferred, actual_budget).is_none());
    for view in pack.views_mut() {
        assert_eq!(view.input.context_frame.len(), 1);
        assert!(view.body_cache_stats.projected_note_revisions.is_empty());
        assert_eq!(view.total, assembled_input_total(&view.input));
    }
}

#[test]
fn a_retained_earlier_claim_keeps_its_identity_when_its_source_status_cannot_fit() {
    use crate::execution::task_notes::{EarlierTaskNote, TaskNotes};
    use crate::prompt::task_notes_message;
    use agent_contracts::{TaskNote, TaskNoteKind};

    let task_id = TaskId::new();
    let query = "dispatch north south east";
    let earlier = EarlierTaskNote {
        id: "dispatch".into(),
        revision: 2,
        directive_revision: 1,
        claim: "Earlier printed policy for a stopped region.".into(),
    };
    let mut notes = TaskNotes::default();
    for (id, revision, claim) in [
        ("dispatch", 1, "Discarded policy."),
        ("dispatch", 2, earlier.claim.as_str()),
        ("dispatch", 3, "Active guidance."),
        ("north", 1, "x"),
        ("south", 1, "x"),
        ("east", 1, "x"),
    ] {
        notes.install(TaskNote {
            task_id,
            id: id.into(),
            revision,
            kind: TaskNoteKind::Hypothesis,
            text: claim.into(),
            directive_revision: 1,
            evidence: vec![],
            basis: None,
        });
    }
    let progress = |notes: &TaskNotes| TaskProgressView {
        task_notes: notes.views(1),
        ..Default::default()
    };
    let base = task_notes_message(Some(&progress(&notes)), query, None, &[&earlier], None).unwrap();
    let mut room = 4096 - base.message.content.len();
    // Use whole UTF-8 characters within the per-note character limit.
    let filler = '𠀀';
    for note in notes
        .entries
        .iter_mut()
        .filter(|note| note.id != earlier.id)
    {
        let count = (room / filler.len_utf8()).min(399);
        note.text.extend(std::iter::repeat_n(filler, count));
        room -= count * filler.len_utf8();
    }
    assert!(room < filler.len_utf8());
    let progress = progress(&notes);
    let packet =
        task_notes_message(Some(&progress), query, None, &[&earlier], Some((&notes, 1))).unwrap();
    let rendered: serde_json::Value = serde_json::from_str(&packet.message.content).unwrap();
    let rows = rendered["task_notes"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let dispatch = rows.iter().find(|row| row["id"] == "dispatch").unwrap();
    assert_eq!(dispatch["earlier_version"]["revision"], 2);
    assert_eq!(dispatch["earlier_version"]["claim"], earlier.claim);
    assert!(dispatch.get("earlier_version_sources").is_none());
    assert!(dispatch.get("superseded_versions").is_none());
    let (_, stats) = PromptAssembler::new("policy").assemble_with_protocol_body_limit(
        None,
        None,
        Some(&progress),
        &MaterializedContext::default(),
        &TurnFrame::new(query),
        vec![],
        &[],
        4,
        0,
        Some(packet),
    );
    let refs = stats.projected_note_revisions;
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].id, "dispatch");
    assert_eq!(refs[0].revision, 2);
    assert!(!refs[0].status_shown);
}
