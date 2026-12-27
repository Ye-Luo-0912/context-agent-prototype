use super::*;
use crate::execution::{ExecutionState, ResourceFact, ResourceFactKind};
use agent_contracts::{
    EvidenceValidity, ExecutionEvidence, ResourceFreshness, TaskNote, TaskNoteKind,
    TaskNoteValidity, TaskNoteView,
};

fn read(path: &str, body: &str) -> ProtocolBodyRow {
    let digest = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
    ProtocolBodyRow {
        identity: format!("{path}@{digest}"),
        body: body.into(),
        carried: true,
        view_focus: false,
        window: Some(FileBodyWindow {
            path: path.into(),
            revision: Some(digest),
            complete: true,
            covers_file: true,
            start_line: Some(1),
            end_line: Some(2),
        }),
    }
}

fn record(state: &mut ExecutionState, row: &ProtocolBodyRow) {
    let window = row.window.as_ref().unwrap().clone();
    let digest = window.revision.clone().unwrap();
    let path = window.path.clone();
    state.checked_files.push(ResourceFact {
        path: path.clone(),
        digest: digest.clone(),
        turn: 1,
        freshness: ResourceFreshness::Fresh,
        kind: ResourceFactKind::FileBody,
        provenance: Default::default(),
    });
    state.evidence.push(ExecutionEvidence {
        key: format!("fs.read:{path}"),
        outcome: "read lines 1-2".into(),
        observed_world_revision: 0,
        validity: EvidenceValidity::Resource { path, digest },
        argument_digest: String::new(),
        outcome_digest: String::new(),
        repeated_observations: 0,
        current: true,
        turn: 1,
        evidence_ref: None,
        coverage: vec![window],
    });
}

fn note(id: &str, path: Option<&str>) -> TaskNoteView {
    TaskNoteView {
        note: TaskNote {
            task_id: TaskId::new(),
            id: id.into(),
            revision: 1,
            kind: TaskNoteKind::Finding,
            text: "Original decision".into(),
            directive_revision: 1,
            evidence: vec![],
            basis: None,
        },
        validity: if path.is_some() {
            TaskNoteValidity::SourceChanged
        } else {
            TaskNoteValidity::SourcesUnchanged
        },
        changed_resources: path.into_iter().map(str::to_owned).collect(),
        coverage: Default::default(),
        applicability: Default::default(),
    }
}

#[test]
fn exact_restored_bytes_collapse_both_lists_only_for_the_current_pack() {
    let mut state = ExecutionState::default();
    let source = read("rules@site.txt", "one\ntwo\n");
    record(&mut state, &source);
    let before = state.view();
    let turn = TurnFrame::new("verify rules@site.txt");
    let assemble = |limit| {
        PromptAssembler::new("policy")
            .with_verified_file_context(true)
            .assemble_with_protocol_body_limit(
                None,
                None,
                Some(&before),
                &MaterializedContext::default(),
                &turn,
                vec![],
                std::slice::from_ref(&source),
                0,
                limit,
                None,
                Some(&state),
            )
            .0
    };
    let included = assemble(1);
    assert!(
        included
            .focus_frame
            .as_ref()
            .unwrap()
            .contains("current full text @ world=0")
    );
    assert!(!included.focus_frame.unwrap().contains(&source.identity));
    assert!(
        included
            .current_state_frame
            .iter()
            .chain(&included.context_frame)
            .any(|m| m.content.contains("one\ntwo")
                && m.content.contains("rules@site.txt")
                && m.content
                    .contains(source.window.as_ref().unwrap().revision.as_deref().unwrap()))
    );
    let removed = assemble(0);
    assert!(
        !removed
            .current_state_frame
            .iter()
            .chain(&removed.context_frame)
            .any(|m| m.content.contains("one\ntwo"))
    );
    let focus = removed.focus_frame.unwrap();
    assert!(focus.contains(&source.identity));
    assert!(!focus.contains("current full text"));
    assert_eq!(state.view(), before);
}

#[test]
fn partial_tampered_other_version_or_unconfirmed_bytes_never_shorten_a_full_read() {
    let source = read("a", "one\ntwo\n");
    for mode in [
        "partial",
        "tampered",
        "other-version",
        "stale",
        "missing",
        "metadata",
        "no-window",
        "wrong-path",
        "scope",
    ] {
        let mut state = ExecutionState::default();
        record(&mut state, &source);
        let mut rendered = source.clone();
        let mut stats = ProtocolBodyAssemblyStats::default();
        match mode {
            "partial" => rendered.window.as_mut().unwrap().covers_file = false,
            "tampered" => rendered.body = "one\nxxx\n".into(),
            "other-version" => stats
                .file_body_windows
                .push(read("a", "old\nrev\n").window.unwrap()),
            "stale" => state.checked_files[0].freshness = ResourceFreshness::NeedsRevalidation,
            "missing" => state.checked_files[0].freshness = ResourceFreshness::Missing,
            "metadata" => state.checked_files[0].kind = ResourceFactKind::Metadata,
            "wrong-path" => rendered.window.as_mut().unwrap().path = "other/a".into(),
            "scope" => state.evidence[0].coverage[0].end_line = Some(1),
            _ => {}
        }
        if mode != "no-window" {
            stats
                .file_body_windows
                .push(rendered.window.clone().unwrap());
        }
        let progress = state.view();
        let plan = RequestEvidence::project(
            &state,
            &progress,
            &TurnFrame::new("inspect"),
            &[rendered],
            &stats,
        );
        let text = render_progress_rows(&progress, plan.as_ref(), ClosingAdvice::Standard, false);
        assert!(
            !text.contains("fs.read:a: current full text"),
            "{mode}: {text}"
        );
        if progress.operational_evidence.len() == 1 {
            assert!(text.contains(&source.identity), "{mode}");
        }
    }
}

#[test]
fn named_change_beats_recent_noise_but_never_revives_an_old_version() {
    let current = read("rule", "new\nrule\n");
    let stale = read("rule", "old\nrule\n");
    let noise = read("noise", "other\ntext\n");
    let mut state = ExecutionState::default();
    for i in 0..7 {
        record(&mut state, &read(&format!("noise{i}"), "other\ntext\n"));
    }
    record(&mut state, &current);
    let mut progress = state.view();
    progress.checked_files.push(noise.identity.clone());
    progress.task_notes.push(note("decision", Some("rule")));
    let carried = [noise.clone(), stale, current.clone()];
    let restore = |progress: &TaskProgressView, query: &str| {
        rehydrated_protocol_bodies_from_sources(&[], &[], progress, &carried, 1, Some(query))
    };
    assert_eq!(
        restore(&progress, "revisit decision").as_slice(),
        std::slice::from_ref(&current)
    );
    assert_eq!(
        restore(&progress, "inspect unrelated data").as_slice(),
        std::slice::from_ref(&noise)
    );
    let projected = RequestEvidence::project(
        &state,
        &progress,
        &TurnFrame::new("revisit decision"),
        &[],
        &Default::default(),
    )
    .unwrap();
    assert_eq!(projected.changed.len() + projected.operational.len(), 6);
    assert!(projected.changed[0].contains(&current.identity));
    progress.checked_files.retain(|f| f != &current.identity);
    assert_eq!(restore(&progress, "revisit decision"), [noise]);
    state.checked_files.last_mut().unwrap().freshness = ResourceFreshness::Missing;
    let mut missing = state.view();
    missing.task_notes = progress.task_notes;
    missing.task_notes[0].validity = TaskNoteValidity::SourceMissing;
    let projected = RequestEvidence::project(
        &state,
        &missing,
        &TurnFrame::new("revisit decision"),
        &[],
        &Default::default(),
    )
    .unwrap();
    assert_eq!(projected.missing, ["rule"]);
    assert!(projected.changed.is_empty());
}

#[test]
fn known_change_survives_competing_named_claims_in_the_four_note_window() {
    let mut progress = TaskProgressView::default();
    for id in ["one", "two", "three", "four"] {
        progress.task_notes.push(note(id, None));
    }
    progress.task_notes.push(note("pivotal", Some("rule")));
    let message = task_notes_message(
        Some(&progress),
        "one two three four pivotal",
        None,
        &[],
        None,
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&message.message.content).unwrap();
    assert_eq!(value["task_notes"][0]["id"], "pivotal");
    assert_eq!(value["task_notes"][0]["source_validity"], "source_changed");
    assert_eq!(value["task_notes"][0]["changed_resources"][0], "rule");
}

#[test]
fn only_a_current_finding_for_the_changed_claim_can_take_an_overflow_slot() {
    use agent_contracts::{
        ResourceKey, RunId, TaskNoteBasis, TaskNoteEvidence, TaskNoteScope, TurnId,
    };
    let mut progress = TaskProgressView::default();
    for id in ["one", "two", "three", "four"] {
        progress.task_notes.push(note(id, None));
    }
    progress.task_notes.push(note("pivotal", Some("rule")));
    let mut witness = note("audit", None);
    witness.note.text = "Counterexample for pivotal".into();
    witness.note.basis = Some(TaskNoteBasis {
        scope: TaskNoteScope::Sources,
        plan: None,
        directive_id: None,
        directive_digest: None,
    });
    witness.note.evidence.push(TaskNoteEvidence {
        run_id: RunId::new(),
        turn_id: TurnId::new(),
        call_id: "read".into(),
        tool: "fs.read".into(),
        ok: true,
        failure: None,
        summary: "Audit result".into(),
        output_digest: ContentDigest::sha256_bytes(b"result"),
        artifact_ref: None,
        resources: vec![ResourceKey {
            path: "audit.txt".into(),
            revision: Some("one".into()),
        }],
        absent_path: None,
        observed_body: None,
        verification: None,
    });
    progress.task_notes.push(witness);
    let visible = |view: &TaskProgressView, query: &str| {
        let packet = task_notes_message(Some(view), query, None, &[], None).unwrap();
        assert!(packet.message.content.len() <= 4096);
        let data: serde_json::Value = serde_json::from_str(&packet.message.content).unwrap();
        assert_eq!(data["task_notes"].as_array().unwrap().len(), 4);
        assert_eq!(data["task_notes"][0]["id"], "pivotal");
        data["task_notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["id"] == "audit")
    };
    let query = "one two three four pivotal";
    assert!(visible(&progress, query));
    assert!(!visible(&progress, "one two three pivotal"));
    progress.task_notes.last_mut().unwrap().validity = TaskNoteValidity::NeedsRevalidation;
    assert!(!visible(&progress, query));
    let witness = progress.task_notes.last_mut().unwrap();
    witness.validity = TaskNoteValidity::SourcesUnchanged;
    witness.note.text = "Finding for one".into();
    assert!(!visible(&progress, query));
}
