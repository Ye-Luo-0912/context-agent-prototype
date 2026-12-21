//! Final-pack misses describe evidence absent from this exact assembled request.
use super::*;

use crate::prompt::ProtocolBodyAssemblyStats;
use agent_contracts::{
    AttentionState, ContextItemId, ContextKind, ContextScope, FileBodyWindow, RenderedFileBody,
    SemanticState, ToolExecutionFacts,
};

const PATH: &str = "src/packed.txt";
const BODY: &str = "first line\nsecond line\nthird line\n";

fn file_observation(revision: &str) -> MaterializedItem {
    MaterializedItem {
        item_id: ContextItemId::new(),
        kind: ContextKind::FileObservation,
        scope: ContextScope::Task,
        attention: AttentionState::Active,
        semantic: SemanticState::Live,
        retention: ContextRetention::Working,
        content: BODY.into(),
        source: Some("tool:fs.read".into()),
        file_path: Some(PATH.into()),
        file_revision: Some(revision.into()),
        file_start_line: None,
        file_end_line: None,
        partial_body: false,
    }
}

fn complete_edit_turn() -> (TurnFrame, String) {
    let revision = ContentDigest::sha256_bytes(BODY.as_bytes()).to_string();
    let prefix = "committed edit receipt\nfull_text_utf8=";
    let content = format!("{prefix}{}", serde_json::to_string(BODY).unwrap());
    let facts = ToolExecutionFacts::from_resource_touches([(PATH, Some(revision.clone()))])
        .with_mutation_bound(true)
        .with_observed_file_bodies(vec![RenderedFileBody {
            path: PATH.into(),
            revision: revision.clone(),
            json_start: prefix.len() as u32,
            json_end: content.len() as u32,
        }]);
    let mut turn = TurnFrame::new("review the committed file");
    push_exchange(
        &mut turn,
        ToolOutput {
            call_id: "edit-committed".into(),
            tool_name: "edit.patch".into(),
            ok: true,
            summary: "committed".into(),
            model_content: content,
            artifact_ref: None,
            metadata: serde_json::json!({}),
        },
        facts,
    );
    (turn, revision)
}

fn push_exchange(turn: &mut TurnFrame, output: ToolOutput, facts: ToolExecutionFacts) {
    turn.push_tool_calls(vec![ToolCall {
        id: output.call_id.clone(),
        name: output.tool_name.clone(),
        arguments: serde_json::json!({}),
    }]);
    turn.push_tool_result(output, None, facts);
}

#[test]
fn relay_previews_prefer_checks_with_readbacks_and_protect_the_last_exchange() {
    let (mut frame, _) = complete_edit_turn();
    for (i, name) in (0..7)
        .map(|_| "fs.write")
        .chain(["verify.run", "verify.run", "fs.read"])
        .enumerate()
    {
        push_exchange(
            &mut frame,
            ToolOutput {
                call_id: format!("group-{i}"),
                tool_name: name.into(),
                ok: true,
                summary: "ok".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: serde_json::json!({}),
            },
            ToolExecutionFacts::default(),
        );
    }
    for autonomous in [false, true] {
        assert_eq!(next_wire_repack_keep(&frame, 11, 0, autonomous), Some(10));
        assert_eq!(next_wire_repack_keep(&frame, 10, 1, autonomous), Some(3));
        assert_eq!(next_wire_repack_keep(&frame, 3, 2, autonomous), Some(1));
        assert_eq!(next_wire_repack_keep(&frame, 1, 3, autonomous), None);
    }
    frame.steps.pop();
    assert_eq!(next_wire_repack_keep(&frame, 6, 1, false), None);
}

#[test]
fn closeout_references_exact_retained_receipts_and_inlines_missing_copies() {
    let reference = "artifact://current-receipt";
    let short = "cases_checked=27\nselected_items=2\nbooked_minutes=8";
    for body in [short.replace('\n', "\r\n"), "verified output\n".repeat(60)] {
        let mut turn = TurnFrame::new("Report the verified counts.");
        push_exchange(
            &mut turn,
            ToolOutput {
                call_id: "current-pass".into(),
                tool_name: "verify.run".into(),
                ok: true,
                summary: "passed".into(),
                model_content: body.replace("\r\n", "\n"),
                artifact_ref: Some(reference.into()),
                metadata: serde_json::json!({}),
            },
            ToolExecutionFacts::default(),
        );
        let receipt = VerifiedCloseoutReceipt {
            reference: reference.into(),
            body: Some(body),
            recipe_id: "queue.acceptance".into(),
            revision: "frozen".into(),
            workspace_revision: 1,
            source_digest: ContentDigest::sha256_bytes(b"source"),
            source_scope: agent_contracts::VerificationSourceScope::Project,
            current_call: Some("current-pass".into()),
            suite_counts: None,
            reported: None,
        };
        let note = receipt.message(Some(&turn), false);
        let body = receipt.body.as_deref().unwrap();
        assert_eq!(note.role, agent_contracts::ModelRole::User);
        assert!(note.content.contains("already in tool result"));
        assert!(note.content.contains("execution_disposition object"));
        let TurnFrameStep::ToolResult { output, .. } = &turn.steps[1] else {
            panic!("expected the original verification result");
        };
        assert!(output.model_content.lines().eq(body.lines()));
        let separate = receipt.message(Some(&TurnFrame::new("No retained exchange.")), false);
        assert!(separate.content.contains(body.trim_end()));
    }
}

#[test]
fn closeout_keeps_a_reference_when_the_capture_is_not_inlined() {
    let reference = "artifact://already-verified-capture";
    let receipt = VerifiedCloseoutReceipt {
        reference: reference.into(),
        body: None,
        recipe_id: "release.acceptance".into(),
        revision: "v1".into(),
        workspace_revision: 3,
        source_digest: ContentDigest::sha256_bytes(b"source"),
        source_scope: agent_contracts::VerificationSourceScope::Project,
        current_call: None,
        suite_counts: None,
        reported: Some(agent_contracts::ReportedValidation {
            reports: 1,
            passed: 7,
            ..Default::default()
        }),
    };
    let terminal = receipt.message(None, true);
    assert!(terminal.content.contains("Runner-reported counts passed=7"));
    assert!(!terminal.content.contains("task.manage"));
    assert!(!terminal.content.contains("artifact.read"));
    let note = receipt.message(
        Some(&TurnFrame::new("Report on the current release.")),
        false,
    );
    assert!(note.content.contains(reference));
    assert!(note.content.contains("revision 3"));
    assert!(note.content.contains("exit code 0"));
    assert!(note.content.contains("artifact.read"));
    assert!(note.content.contains("Runner-reported counts passed=7"));
    assert!(
        !note
            .content
            .contains("Observed read-only verification output:")
    );
}

#[test]
fn closeout_reports_actual_suite_counts_without_advancing_incomplete_coverage() {
    use agent_contracts::SuiteCounts;

    for (counts, direct) in [
        (
            Some(SuiteCounts {
                collected: 6,
                executed: 6,
                skipped: 0,
                ..Default::default()
            }),
            true,
        ),
        (
            Some(SuiteCounts {
                collected: 6,
                executed: 4,
                skipped: 1,
                ..Default::default()
            }),
            false,
        ),
        (
            Some(SuiteCounts {
                collected: 6,
                executed: 5,
                skipped: 1,
                ..Default::default()
            }),
            false,
        ),
        (
            Some(SuiteCounts {
                collected: 0,
                executed: 0,
                skipped: 0,
                ..Default::default()
            }),
            false,
        ),
        (None, false),
    ] {
        let receipt = VerifiedCloseoutReceipt {
            reference: "artifact://suite".into(),
            body: Some("verified output".repeat(100)),
            recipe_id: "python.unittest".into(),
            revision: "python-unittest-v2".into(),
            workspace_revision: 3,
            source_digest: ContentDigest::sha256_bytes(b"source"),
            source_scope: agent_contracts::VerificationSourceScope::Project,
            current_call: Some("test-suite".into()),
            suite_counts: counts,
            reported: None,
        };
        let note = receipt.message(None, false);
        assert_eq!(receipt.supports_direct_delivery(), direct);
        assert_eq!(
            note.content
                .contains("Report the observed values and units"),
            direct
        );
        assert!(note.content.contains("artifact://suite"));
        assert!(!note.content.contains("verified outputverified output"));
        if let Some(counts) = counts {
            assert!(note.content.contains(&format!(
                "collected={} executed={} skipped={}",
                counts.collected, counts.executed, counts.skipped
            )));
        }
    }
}

#[test]
fn compact_receipt_fits_budget_when_raw_output_does_not() {
    let receipt = VerifiedCloseoutReceipt {
        reference: "artifact://suite".into(),
        body: Some("verified output ".repeat(100)),
        recipe_id: "python.unittest".into(),
        revision: "python-unittest-v2".into(),
        workspace_revision: 3,
        source_digest: ContentDigest::sha256_bytes(b"source"),
        source_scope: agent_contracts::VerificationSourceScope::Project,
        current_call: None,
        suite_counts: Some(agent_contracts::SuiteCounts {
            collected: 6,
            executed: 6,
            skipped: 0,
            ..Default::default()
        }),
        reported: None,
    };
    let turn = TurnFrame::new("Report the observed counts.");
    let (input, stats) = assemble(&turn, None, &MaterializedContext::default(), 1);
    let mut views = FinalPackInputs {
        actual: FinalPackView::new(input, stats),
        counterfactual: None,
    };
    let compact = receipt.message(None, false);
    let budget =
        views.packed_total() + crate::budget::model_message_tokens(std::slice::from_ref(&compact));
    assert!(
        !views.append_message_if_fits(&receipt.message(Some(&turn), false), budget, |input| {
            &mut input.current_state_frame
        })
    );
    assert!(
        views.append_message_if_fits(&compact, budget, |input| { &mut input.current_state_frame })
    );
    assert!(views.actual.input.current_state_frame.contains(&compact));
}

#[test]
fn closeout_mentions_a_real_recent_refusal_across_reads_and_expires_on_write() {
    use agent_contracts::{
        ApprovalRefusalKind, ApprovalRefusalObservation, RuntimeDiagnosis, ToolFailureClass,
    };

    let mut turn = TurnFrame::new("Report the checks.");
    let denied = ToolOutput {
        call_id: "refusal".into(),
        tool_name: "fs.write".into(),
        ok: false,
        summary: "refused".into(),
        model_content: "approval denied".into(),
        artifact_ref: None,
        metadata: serde_json::json!({"approval_refusal": true}),
    };
    let read_only = ToolExecutionFacts::empty().with_mutation_bound(false);
    push_exchange(&mut turn, denied.clone(), read_only.clone());
    assert!(closeout_refusal(&turn, None, 1).is_none());
    push_exchange(
        &mut turn,
        denied,
        read_only
            .clone()
            .with_failure(RuntimeDiagnosis {
                class: ToolFailureClass::ApprovalDenied,
                hint: String::new(),
            })
            .with_approval_refusal(ApprovalRefusalObservation {
                kind: ApprovalRefusalKind::PolicyDenied,
                write_target: Some("tests/report.py".into()),
                write_batch: None,
            }),
    );
    for name in ["capability.manage", "fs.read", "verify.run"] {
        push_exchange(
            &mut turn,
            ToolOutput {
                call_id: name.into(),
                tool_name: name.into(),
                ok: true,
                summary: "observed".into(),
                model_content: String::new(),
                artifact_ref: None,
                metadata: serde_json::json!({}),
            },
            read_only.clone(),
        );
    }
    let refusal = closeout_refusal(&turn, None, 1).unwrap();
    assert!(refusal.contains("\"fs.write\" for \"tests/report.py\" was refused before dispatch"));
    assert!(refusal.contains("requires fresh authorization"));
    assert!(refusal.contains("use an authorized observation"));

    let (mut changed, _) = complete_edit_turn();
    turn.steps.append(&mut changed.steps);
    assert!(closeout_refusal(&turn, None, 1).is_none());
}

#[test]
fn closeout_uses_the_last_retained_typed_refusal_at_the_same_world() {
    use agent_contracts::{DecisionResultView, ToolFailureClass};

    let turn = TurnFrame::new("Report the current test result.");
    let mut prior = DecisionResultView {
        call_id: "earlier".into(),
        tool: "fs.write".into(),
        failure: Some(ToolFailureClass::ApprovalDenied),
        observed_world: 4,
        targets: vec!["tests/unknown_scope.py".into()],
        ..Default::default()
    };
    let note = closeout_refusal(&turn, Some(&prior), 4).unwrap();
    assert!(note.contains("received an approval refusal"));
    assert!(!note.contains("unknown_scope.py"));
    assert!(closeout_refusal(&turn, Some(&prior), 5).is_none());
    prior.failure = Some(ToolFailureClass::ProcessExit);
    assert!(closeout_refusal(&turn, Some(&prior), 4).is_none());
}

fn assemble(
    turn: &TurnFrame,
    progress: Option<&TaskProgressView>,
    history: &MaterializedContext,
    keep: usize,
) -> (ModelInput, ProtocolBodyAssemblyStats) {
    PromptAssembler::new("policy").assemble_with_catalog_stats_keep(
        None,
        None,
        progress,
        history,
        turn,
        vec![],
        &[],
        &[],
        keep,
    )
}

#[test]
fn optional_state_message_uses_remaining_budget_in_both_views() {
    let turn = TurnFrame::new("consult project memory");
    let history = MaterializedContext::default();
    let make_view = |progress| {
        let (input, stats) = assemble(&turn, progress, &history, 1);
        FinalPackView::new(input, stats)
    };
    let progress = TaskProgressView {
        checked_files: vec![format!("{PATH}@{}", "a".repeat(64))],
        ..Default::default()
    };
    let mut views = FinalPackInputs {
        actual: make_view(None),
        counterfactual: Some(make_view(Some(&progress))),
    };
    let before = views.packed_total();
    let message = agent_contracts::ModelMessage::user("discover project memory");
    assert!(
        !views.append_message_if_fits(&message, before, |input| { &mut input.current_state_frame })
    );
    assert_eq!(views.packed_total(), before);
    for view in views.views_mut() {
        assert!(!view.input.current_state_frame.contains(&message));
        assert_eq!(view.total, assembled_input_total(&view.input));
    }
    assert!(
        views.append_message_if_fits(&message, before + 100, |input| {
            &mut input.current_state_frame
        })
    );
    for view in views.views_mut() {
        assert_eq!(view.input.current_state_frame.last(), Some(&message));
        assert_eq!(view.total, assembled_input_total(&view.input));
    }
}

#[test]
fn trimming_optional_projections_matches_fresh_packing_for_both_views() {
    let mut turn = TurnFrame::new("continue reviewing the evidence");
    push_exchange(
        &mut turn,
        ToolOutput {
            call_id: "read".into(),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "read".into(),
            model_content: BODY.into(),
            artifact_ref: None,
            metadata: serde_json::json!({
                "path": PATH,
                "revision": "a".repeat(64),
                "start_line": 1,
                "end_line": 3,
                "fs_read_motive": "body-visible-current"
            }),
        },
        ToolExecutionFacts::empty(),
    );
    push_exchange(
        &mut turn,
        ToolOutput {
            call_id: "unknown-process".into(),
            tool_name: "process.session".into(),
            ok: true,
            summary: "process result".into(),
            model_content: "workspace changes unknown".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        },
        ToolExecutionFacts::empty(),
    );
    let entries = (0..3)
        .map(|index| {
            let id = ContextItemId::new();
            serde_json::from_value(serde_json::json!({
                "item_id":id, "kind":ContextKind::Note, "scope":ContextScope::Task,
                "retention":ContextRetention::Working, "attention":AttentionState::Archived,
                "semantic":SemanticState::Live, "externalized_at_tick":0, "last_access_tick":0,
                "residency":agent_contracts::ContextResidency::Cold,
                "context_ref":{"uri":format!("context://run/{id}"),"item_id":id,
                    "kind":ContextKind::Note,"scope":ContextScope::Task,
                    "summary":format!("冷引用 {index}"),"created_tick":0}
            }))
            .unwrap()
        })
        .collect();
    let history = MaterializedContext {
        external: agent_contracts::ContextMapView::new(entries),
        ..Default::default()
    };
    let fresh = TaskProgressView {
        checked_files: vec![format!("{PATH}@{}", "a".repeat(64))],
        ..Default::default()
    };
    let build = |progress: Option<&TaskProgressView>| {
        let (input, stats) = assemble(&turn, progress, &history, 6);
        FinalPackView::new(input, stats)
    };
    let mut views = FinalPackInputs {
        actual: build(None),
        counterfactual: Some(build(Some(&fresh))),
    };
    assert!(
        views
            .actual
            .body_cache_stats
            .read_feedback_context_index
            .is_none()
    );
    assert!(
        views
            .counterfactual
            .as_ref()
            .unwrap()
            .body_cache_stats
            .read_feedback_context_index
            .is_some()
    );
    views.limit_external_refs(history.external.as_slice(), 1);
    views.omit_read_feedback();

    for (view, progress) in [
        (&views.actual, None),
        (views.counterfactual.as_ref().unwrap(), Some(&fresh)),
    ] {
        let (mut expected, mut stats) = assemble(&turn, progress, &history, 6);
        stats.omit_read_feedback(&mut expected);
        stats.limit_external_refs(&mut expected, history.external.as_slice(), 1);
        assert_eq!(view.input.into_messages(), expected.into_messages());
        assert_eq!(view.total, assembled_input_total(&expected));
        assert_eq!(view.body_cache_stats, stats);
    }
}

fn record_required_drop(dropped: &MaterializedItem, windows: &[FileBodyWindow]) -> bool {
    // The Context row has already been removed by final packing. Its id was
    // classified as required before mutation, as in the production caller.
    let mut history = MaterializedContext {
        required_item_ids: vec![dropped.item_id],
        ..Default::default()
    };
    let missed = record_final_pack_drop(&mut history, dropped, true, 9, windows);
    assert_eq!(history.required_misses.total(), u32::from(missed));
    assert!(history.optional_misses.is_empty());
    if missed {
        let miss = &history.required_misses.as_slice()[0];
        assert_eq!(miss.identity.item_id, Some(dropped.item_id));
        assert_eq!(miss.identity.anchor_revision, 9);
        assert_eq!(
            miss.reason,
            ContextMaterializationMissReason::BudgetExcluded
        );
    }
    missed
}

#[test]
fn retained_complete_edit_body_survives_removal_of_its_required_context_descriptor() {
    let (turn, revision) = complete_edit_turn();
    let dropped = file_observation(&revision);
    let history = MaterializedContext {
        items: vec![dropped.clone()],
        required_item_ids: vec![dropped.item_id],
        ..Default::default()
    };
    let (before, before_stats) = assemble(&turn, None, &history, 1);
    let selected = before
        .context_frame
        .iter()
        .find(|message| message.content.contains("SELECTED WORKING CONTEXT"))
        .expect("the selected file retains its identity descriptor");
    assert!(selected.content.contains(&dropped.item_id.to_string()));
    assert!(
        !selected.content.contains(BODY),
        "the redundant Context body was omitted"
    );
    let (sent, stats) = assemble(&turn, None, &MaterializedContext::default(), 1);
    assert_eq!(stats.restored, 0);
    assert_eq!(stats.file_body_windows, before_stats.file_body_windows);
    assert_eq!(stats.file_body_windows.len(), 1);
    assert_eq!(
        sent.into_messages()
            .iter()
            .map(|message| message.content.matches("full_text_utf8=").count())
            .sum::<usize>(),
        1,
        "the complete body remains in the actual retained tool protocol"
    );
    assert!(!record_required_drop(&dropped, &stats.file_body_windows));
}

#[test]
fn checkpoint_restoration_covers_required_body_only_while_fresh_in_the_sent_request() {
    let (mut turn, revision) = complete_edit_turn();
    let dropped = file_observation(&revision);
    push_exchange(
        &mut turn,
        ToolOutput {
            call_id: "later-list".into(),
            tool_name: "fs.list".into(),
            ok: true,
            summary: "listed".into(),
            model_content: "later directory listing".into(),
            artifact_ref: None,
            metadata: serde_json::json!({}),
        },
        ToolExecutionFacts::empty().with_mutation_bound(false),
    );
    let fresh = TaskProgressView {
        checked_files: vec![format!("{PATH}@{revision}")],
        ..Default::default()
    };
    let history = MaterializedContext::default();
    let (restored, stats) = assemble(&turn, Some(&fresh), &history, 1);
    assert_eq!(stats.restored, 1);
    assert!(restored.context_frame.iter().any(|message| {
        message.content.contains("RESTORED TURN BODIES")
            && message.content.contains("full_text_utf8=")
    }));
    assert!(!record_required_drop(&dropped, &stats.file_body_windows));

    for progress in [None, Some(TaskProgressView::default())] {
        let (sent, current_stats) = assemble(&turn, progress.as_ref(), &history, 1);
        assert_eq!(current_stats.restored, 0);
        assert!(current_stats.file_body_windows.is_empty());
        assert!(
            !sent
                .into_messages()
                .iter()
                .any(|message| { message.content.contains("full_text_utf8=") })
        );
        assert!(
            record_required_drop(&dropped, &current_stats.file_body_windows),
            "an earlier assembly's restored proof must not survive a new tail without Fresh"
        );
    }
}

fn paged_reads(second_start: u32, second_revision: &str, second_clipped: bool) -> TurnFrame {
    let mut turn = TurnFrame::new("review both observed pages");
    for (id, start, end, revision, clipped) in [
        ("first-page", 1, 2, "rev-1", false),
        (
            "second-page",
            second_start,
            4,
            second_revision,
            second_clipped,
        ),
    ] {
        push_exchange(
            &mut turn,
            ToolOutput {
                call_id: id.into(),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "read page".into(),
                model_content: format!("visible lines {start} through {end}"),
                artifact_ref: None,
                metadata: serde_json::json!({
                    "path": PATH,
                    "revision": revision,
                    "start_line": start,
                    "end_line": end,
                    "covers_file": false,
                    "window_truncated": clipped,
                }),
            },
            ToolExecutionFacts::from_resource_touches([(PATH, Some(revision.to_string()))])
                .with_mutation_bound(false),
        );
    }
    turn
}

#[test]
fn assembled_window_union_requires_every_page_of_the_same_complete_revision() {
    let mut dropped = file_observation("rev-1");
    dropped.file_start_line = Some(1);
    dropped.file_end_line = Some(4);
    for (case, start, revision, clipped, expect_miss) in [
        ("adjacent pages", 3, "rev-1", false, false),
        ("missing line", 4, "rev-1", false, true),
        ("different revision", 3, "rev-2", false, true),
        ("clipped second page", 3, "rev-1", true, true),
    ] {
        let turn = paged_reads(start, revision, clipped);
        let (_, stats) = assemble(&turn, None, &MaterializedContext::default(), 2);
        assert_eq!(stats.file_body_windows.len(), 2, "{case}");
        assert_eq!(
            record_required_drop(&dropped, &stats.file_body_windows),
            expect_miss,
            "{case}"
        );
    }
}

#[test]
fn file_windows_preserve_error_partial_and_edit_receipt_semantics() {
    let (turn, revision) = complete_edit_turn();
    let mut error = file_observation(&revision);
    error.kind = ContextKind::Error;
    error.content = "read failed: operator must inspect the denied path".into();
    let mut partial = file_observation(&revision);
    partial.partial_body = true;
    partial.content = "partial result: unread bytes remain unverified".into();
    let mut edit = file_observation(&revision);
    edit.kind = ContextKind::ToolObservation;
    edit.source = Some("tool:edit.patch".into());
    edit.content = "edit receipt: two hunks applied; separate formatter warning".into();

    for dropped in [error, partial, edit] {
        let history = MaterializedContext {
            items: vec![dropped.clone()],
            required_item_ids: vec![dropped.item_id],
            ..Default::default()
        };
        let (before, _) = assemble(&turn, None, &history, 1);
        assert!(
            before
                .context_frame
                .iter()
                .any(|message| { message.content.contains(&dropped.content) }),
            "the evidence's extra semantics must remain rendered"
        );
        let (_, stats) = assemble(&turn, None, &MaterializedContext::default(), 1);
        assert!(record_required_drop(&dropped, &stats.file_body_windows));

        // A distinct surviving Context file body is equally unable to
        // discharge error/partial/edit-receipt obligations by file identity.
        let mut remaining = MaterializedContext {
            items: vec![file_observation(&revision)],
            ..Default::default()
        };
        assert!(record_final_pack_drop(
            &mut remaining,
            &dropped,
            true,
            9,
            &[]
        ));
        assert_eq!(remaining.required_misses.total(), 1);
    }
}

#[test]
fn admitted_adapter_copy_cannot_hide_a_dropped_error_after_body_omission() {
    // The replaceable ContextEngine contract permits one identity in each
    // partition with different rendering metadata. SimpleContext normally
    // builds both projections from the same item; this guards the adapter
    // boundary without claiming that its default path emits this shape.
    let (turn, revision) = complete_edit_turn();
    let mut error = file_observation(&revision);
    error.kind = ContextKind::Error;
    error.source = Some("tool:edit.patch".into());
    error.content = "post-edit verification failed: inspect the formatter warning".into();
    let mut survivor = error.clone();
    survivor.kind = ContextKind::FileObservation;
    survivor.scope = ContextScope::Session;
    survivor.source = Some("tool:fs.read".into());
    let mut history = MaterializedContext {
        items: vec![error.clone()],
        foreground: vec![survivor],
        required_item_ids: vec![error.item_id],
        ..Default::default()
    };
    history
        .validate_materialization()
        .expect("the replacement adapter's frame is valid");
    let (before, stats) = assemble(&turn, None, &history, 1);
    assert!(before.context_frame.iter().any(|message| {
        message.content.contains("SELECTED WORKING CONTEXT")
            && message.content.contains(&error.content)
    }));
    assert!(before.context_frame.iter().any(|message| {
        message.content.contains("CURRENT FOREGROUND EVIDENCE")
            && !message.content.contains(&error.content)
    }));

    let dropped = history.items.remove(0);
    history.required_item_ids.clear();
    let (sent, final_stats) = assemble(&turn, None, &history, 1);
    assert_eq!(stats.file_body_windows, final_stats.file_body_windows);
    assert!(
        !sent
            .into_messages()
            .iter()
            .any(|message| message.content.contains(&error.content)),
        "neither the Error body nor its semantics survive the final request"
    );
    assert!(record_final_pack_drop(
        &mut history,
        &dropped,
        true,
        9,
        &final_stats.file_body_windows
    ));
    assert_eq!(history.required_misses.total(), 1);
    assert_eq!(
        history.required_misses.as_slice()[0].identity.item_id,
        Some(error.item_id)
    );
}

#[test]
fn exact_copy_requires_matching_kind_scope_source_and_semantic_state() {
    let mut dropped = file_observation("rev-1");
    dropped.kind = ContextKind::Error;
    dropped.content = "this failure remains unresolved".into();
    let mut cases = Vec::new();
    let mut candidate = dropped.clone();
    candidate.kind = ContextKind::Note;
    cases.push(("kind", candidate));
    let mut candidate = dropped.clone();
    candidate.scope = ContextScope::Session;
    cases.push(("scope", candidate));
    let mut candidate = dropped.clone();
    candidate.source = Some("tool:edit.patch".into());
    cases.push(("source", candidate));
    let mut candidate = dropped.clone();
    candidate.semantic = SemanticState::VerifiedFixed { by: None };
    cases.push(("semantic", candidate));

    for (field, candidate) in cases {
        // A terminal item without a scored selection can also be returned
        // by an adapter. Its header cannot replace a live foreground error.
        let mut history = MaterializedContext {
            items: vec![candidate],
            foreground: vec![dropped.clone()],
            required_item_ids: vec![dropped.item_id],
            ..Default::default()
        };
        history.validate_materialization().unwrap();
        history.foreground.clear();
        history.required_item_ids.clear();
        assert!(
            record_final_pack_drop(&mut history, &dropped, true, 9, &[]),
            "different {field} cannot certify an exact rendered copy"
        );
        assert_eq!(history.required_misses.total(), 1, "{field}");
    }
}

#[test]
fn genuine_exact_copy_and_independent_file_window_remain_coverage_proofs() {
    let mut dropped = file_observation("rev-1");
    dropped.kind = ContextKind::Error;
    dropped.content = "this failure remains unresolved".into();
    let mut history = MaterializedContext {
        items: vec![dropped.clone()],
        foreground: vec![dropped.clone()],
        required_item_ids: vec![dropped.item_id],
        ..Default::default()
    };
    history.validate_materialization().unwrap();
    history.items.clear();
    history.required_item_ids.clear();
    assert!(!record_final_pack_drop(
        &mut history,
        &dropped,
        true,
        9,
        &[]
    ));
    assert!(history.required_misses.is_empty());

    let dropped = file_observation("rev-1");
    let mut covering = dropped.clone();
    covering.item_id = ContextItemId::new();
    covering.kind = ContextKind::ToolObservation;
    covering.scope = ContextScope::Session;
    let mut history = MaterializedContext {
        foreground: vec![covering],
        ..Default::default()
    };
    assert!(!record_final_pack_drop(
        &mut history,
        &dropped,
        true,
        9,
        &[]
    ));
    assert!(history.required_misses.is_empty());
}
