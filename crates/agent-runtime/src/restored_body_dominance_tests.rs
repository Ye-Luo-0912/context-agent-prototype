//! Restored file windows must not spend slots/bytes twice on the same
//! immutable exposure. Original receipts remain in the full turn.
use super::*;
use agent_contracts::{ResourceKey, ToolCall, ToolExecutionFacts, ToolOutput};
use serde_json::json;

fn lines(count: u32, width: usize, fill: char) -> String {
    (1..=count)
        .map(|line| format!("{line:03}:{}\n", fill.to_string().repeat(width - 5)))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn read(
    turn: &mut TurnFrame,
    id: &str,
    path: &str,
    revision: &str,
    end: u32,
    body: &str,
    whole_file: bool,
    ok: bool,
    clipped: bool,
) {
    turn.push_tool_calls(vec![ToolCall {
        id: id.into(),
        name: "fs.read".into(),
        arguments: json!({"path":path,"start_line":1,"end_line":end}),
    }]);
    turn.push_tool_result(
        ToolOutput {
            call_id: id.into(),
            tool_name: "fs.read".into(),
            ok,
            summary: "observed file window".into(),
            model_content: body.into(),
            artifact_ref: None,
            metadata: json!({"path":path,"revision":revision,"start_line":1,
                "end_line":end,"covers_file":whole_file,"window_truncated":clipped}),
        },
        None,
        ToolExecutionFacts::from_resource_touches([(path, Some(revision.into()))])
            .with_mutation_bound(false)
            .with_verification(false),
    );
}

fn spill_reads(turn: &mut TurnFrame) {
    for index in 0..agent_contracts::TURN_FRAME_KEEP_EXCHANGES {
        let id = format!("status-{index}");
        turn.push_tool_calls(vec![ToolCall {
            id: id.clone(),
            name: "status.read".into(),
            arguments: json!({}),
        }]);
        turn.push_tool_result(
            ToolOutput {
                call_id: id,
                tool_name: "status.read".into(),
                ok: true,
                summary: "status checked".into(),
                model_content: "unchanged status".into(),
                artifact_ref: None,
                metadata: json!({}),
            },
            None,
            ToolExecutionFacts::empty().with_mutation_bound(false),
        );
    }
}

fn restore(turn: &TurnFrame, progress: &TaskProgressView) -> Vec<ProtocolBodyRow> {
    let before = serde_json::to_value(turn).unwrap();
    let (retained, compacted) = turn.checkpoint_tail(agent_contracts::TURN_FRAME_KEEP_EXCHANGES);
    assert!(compacted >= 3);
    let rows = rehydrated_protocol_bodies(turn, &retained, Some(progress), &[]);
    assert!(rows.len() <= agent_contracts::MAX_PROTOCOL_BODY_ROWS);
    assert!(
        rows.iter().map(|row| row.body.len()).sum::<usize>()
            <= crate::execution::body_cache::MAX_PROTOCOL_BODY_TOTAL_BYTES
    );
    assert!(
        rows.iter()
            .all(|row| row.body.len() <= crate::execution::body_cache::MAX_PROTOCOL_BODY_BYTES)
    );
    assert_eq!(serde_json::to_value(turn).unwrap(), before);
    rows
}

fn overlapping_turn() -> (TurnFrame, TaskProgressView, String, String) {
    let full = lines(200, 32, 'a');
    let partial = lines(100, 32, 'a');
    let revision = ContentDigest::sha256_bytes(full.as_bytes()).to_string();
    let mut turn = TurnFrame::new("continue the current release analysis");
    for id in ["a-head-1", "a-head-2"] {
        read(
            &mut turn, id, "a.txt", &revision, 100, &partial, false, true, false,
        );
    }
    read(
        &mut turn, "a-full", "a.txt", &revision, 200, &full, true, true, false,
    );
    let progress = TaskProgressView {
        checked_files: vec![format!("a.txt@{revision}")],
        ..Default::default()
    };
    (turn, progress, full, revision)
}

#[test]
fn wider_final_read_set_keeps_exact_windows_and_reports_compacted_read_revisits() {
    let mut turn = TurnFrame::new("integrate the inspected files");
    let mut progress = TaskProgressView::default();
    let files: Vec<_> = (0..10)
        .map(|index| {
            let path = format!("src/module-{index}.rs");
            let body = lines(12, 32, "abcdefghij".chars().nth(index).unwrap());
            let revision = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
            progress.checked_files.push(format!("{path}@{revision}"));
            (path, revision, body)
        })
        .collect();
    for pass in 0..2 {
        for (index, (path, revision, body)) in files.iter().enumerate() {
            read(
                &mut turn,
                &format!("read-{pass}-{index}"),
                path,
                revision,
                12,
                body,
                true,
                true,
                false,
            );
        }
    }
    let preview = retained_context_projections(&turn, 1);
    assert_eq!(
        preview.windows.len(),
        1,
        "optional bodies are not promised to Context"
    );
    let assembler = PromptAssembler::new("policy");
    let assemble = |progress: &TaskProgressView, limit| {
        assembler.assemble_with_protocol_body_limit(
            None,
            None,
            Some(progress),
            &MaterializedContext::default(),
            &turn,
            Vec::new(),
            &[],
            1,
            limit,
            None,
            None,
        )
    };
    let (input, stats) = assemble(&progress, agent_contracts::MAX_VISIBLE_BODY_WINDOWS);
    assert_eq!(stats.restored, 9);
    assert_eq!(stats.file_body_windows.len(), 10);
    assert!(input.context_frame.iter().any(|message| {
        message.role == agent_contracts::ModelRole::User
            && message
                .content
                .contains("consecutive_same_evidence_repeats")
            && message
                .content
                .contains("next authorized edit or verification")
    }));
    let (_, trimmed) = assemble(&progress, 2);
    assert_eq!(trimmed.restored, 2);
    assert_eq!(trimmed.file_body_windows.len(), 3);
    progress.checked_files.remove(0);
    let (_, changed) = assemble(&progress, agent_contracts::MAX_VISIBLE_BODY_WINDOWS);
    assert_eq!(changed.restored, 8);
    assert!(
        changed
            .file_body_windows
            .iter()
            .all(|window| window.path != files[0].0)
    );
}

#[test]
fn a_complete_superset_replaces_the_hot_partial_without_duplicate_input() {
    let (mut turn, progress, full, revision) = overlapping_turn();
    spill_reads(&mut turn);
    let rows = restore(&turn, &progress);
    assert_eq!(
        rows.len(),
        1,
        "one complete witness satisfies both observed windows"
    );
    assert_eq!(rows[0].body, full);
    assert_eq!(rows[0].identity, format!("a.txt@{revision}"));
    assert!(rows[0].window.as_ref().unwrap().covers_file);
    let (input, stats) = PromptAssembler::new("preserve required file evidence")
        .assemble_with_catalog_stats_keep(
            None,
            None,
            Some(&progress),
            &MaterializedContext::default(),
            &turn,
            vec![],
            &[],
            &[],
            agent_contracts::TURN_FRAME_KEEP_EXCHANGES,
        );
    let first_line = lines(1, 32, 'a');
    assert_eq!(
        input
            .into_messages()
            .iter()
            .map(|m| m.content.matches(&first_line).count())
            .sum::<usize>(),
        1
    );
    assert_eq!(stats.restored, 1);
}

#[test]
fn replacing_the_partial_returns_bytes_before_admitting_its_superset() {
    let (mut turn, mut progress, full, _) = overlapping_turn();
    for (id, fill) in [("d1.txt", 'b'), ("d2.txt", 'c')] {
        let body = lines(384, 32, fill);
        assert_eq!(body.len(), 12 * 1024);
        let revision = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
        read(&mut turn, id, id, &revision, 384, &body, true, true, false);
        progress.checked_files.push(format!("{id}@{revision}"));
        progress.related_sources.push(ResourceKey {
            path: id.into(),
            revision: Some(revision),
        });
    }
    spill_reads(&mut turn);
    let rows = restore(&turn, &progress);
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .any(|row| row.body == full && row.window.as_ref().unwrap().covers_file),
        "the complete window fits after releasing its duplicate partial"
    );
    assert!(rows.iter().any(|row| row.identity.starts_with("d1.txt@")));
    assert!(rows.iter().any(|row| row.identity.starts_with("d2.txt@")));
}

#[test]
fn full_slots_still_consider_a_later_dominating_window() {
    let (mut turn, mut progress, full, _) = overlapping_turn();
    for (path, fill) in [("d1.txt", 'b'), ("d2.txt", 'c'), ("d3.txt", 'd')] {
        let body = lines(10, 32, fill);
        let revision = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
        read(
            &mut turn, path, path, &revision, 10, &body, true, true, false,
        );
        progress.checked_files.push(format!("{path}@{revision}"));
        progress.related_sources.push(ResourceKey {
            path: path.into(),
            revision: Some(revision),
        });
    }
    spill_reads(&mut turn);
    let rows = restore(&turn, &progress);
    assert_eq!(rows.len(), agent_contracts::MAX_PROTOCOL_BODY_ROWS);
    assert!(
        rows.iter().any(|row| row.body == full),
        "a full slot set must allow a coverage-preserving replacement"
    );
    for path in ["d1.txt", "d2.txt", "d3.txt"] {
        assert!(
            rows.iter()
                .any(|row| row.identity.starts_with(&format!("{path}@")))
        );
    }
}

#[test]
fn different_failed_clipped_and_oversize_sources_do_not_erase_the_valid_partial() {
    let partial = lines(100, 32, 'a');
    let full = lines(200, 32, 'a');
    for case in 0..5 {
        let mut turn = TurnFrame::new("work");
        for id in ["head-1", "head-2"] {
            read(
                &mut turn, id, "a.txt", "rev-1", 100, &partial, false, true, false,
            );
        }
        let revision = if case == 0 { "rev-2" } else { "rev-1" };
        let body = if case == 3 {
            lines(600, 32, 'a')
        } else {
            full.clone()
        };
        read(
            &mut turn,
            "candidate",
            "a.txt",
            revision,
            200,
            &body,
            true,
            case != 1,
            case == 2,
        );
        let mut progress = TaskProgressView {
            checked_files: vec!["a.txt@rev-1".into()],
            ..Default::default()
        };
        if case == 0 {
            progress.checked_files.push("a.txt@rev-2".into());
        }
        if case == 4 {
            progress.checked_files.clear();
        }
        spill_reads(&mut turn);
        let rows = restore(&turn, &progress);
        if case == 4 {
            assert!(rows.is_empty());
            continue;
        }
        assert!(
            rows.iter()
                .any(|row| row.identity == "a.txt@rev-1" && row.body == partial),
            "case {case}: no eligible same-version complete superset may replace this window"
        );
    }
}

#[test]
fn a_superset_that_still_exceeds_the_byte_budget_keeps_the_partial() {
    let (mut turn, mut progress, full, revision) = overlapping_turn();
    for (path, fill) in [("d1.txt", 'b'), ("d2.txt", 'c')] {
        let body = lines(448, 32, fill);
        assert_eq!(body.len(), 14 * 1024);
        let version = ContentDigest::sha256_bytes(body.as_bytes()).to_string();
        read(
            &mut turn, path, path, &version, 448, &body, true, true, false,
        );
        progress.checked_files.push(format!("{path}@{version}"));
        progress.related_sources.push(ResourceKey {
            path: path.into(),
            revision: Some(version),
        });
    }
    spill_reads(&mut turn);
    let rows = restore(&turn, &progress);
    assert!(
        rows.iter()
            .any(|row| row.identity == format!("a.txt@{revision}")
                && row.body == lines(100, 32, 'a'))
    );
    assert!(!rows.iter().any(|row| row.body == full));
    assert_eq!(rows.len(), 3);
}

#[test]
fn overlapping_incomparable_windows_remain_distinct() {
    let full = lines(150, 32, 'a');
    let revision = ContentDigest::sha256_bytes(full.as_bytes()).to_string();
    let mut turn = TurnFrame::new("work");
    let head = lines(100, 32, 'a');
    for id in ["head-1", "head-2"] {
        read(
            &mut turn, id, "a.txt", &revision, 100, &head, false, true, false,
        );
    }
    let second = &full[50 * 32..];
    read(
        &mut turn, "middle", "a.txt", &revision, 150, second, false, true, false,
    );
    let Some(TurnFrameStep::ToolResult { output, .. }) = turn.steps.last_mut() else {
        panic!("read result");
    };
    output.metadata["start_line"] = 51.into();
    spill_reads(&mut turn);
    let progress = TaskProgressView {
        checked_files: vec![format!("a.txt@{revision}")],
        ..Default::default()
    };
    let rows = restore(&turn, &progress);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|row| row.body == head));
    assert!(rows.iter().any(|row| row.body == second));
}
