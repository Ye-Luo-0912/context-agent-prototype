//! E2E `fs.read` motive: why the model needed to read this path.

use agent_contracts::{
    FS_READ_MOTIVE_KEY, FsReadMotive, FsRereadClass, ResourceFreshness, ToolOutput, TurnFrame,
    TurnFrameStep,
};

use super::state::{ResourceFact, ResourceProvenance};

/// Combine last-prompt exposure with the prior resource fact.
///
/// Priority answers "why this read":
/// 1. `changed` — digest actually moved (legitimate).
/// 2. `warm` / `stored` — matching history is outside the selected hot body.
/// 3. `protocol-checkpoint-body-missing` — exact prior complete protocol
///    exposure is proved, same digest, and current frame has only a descriptor.
/// 4. `needs-revalidation` — the resource fact needs a fresh version check.
/// 5. `body-visible-current` — file body was in the last prompt.
/// 6. `descriptor-only` — last prompt only had `path@rev`.
/// 7. `checked-fresh` — Runtime already knew `path@rev`.
/// 8. `first` — first exploration.
pub fn classify_fs_read_motive(
    residency: FsRereadClass,
    prior: Option<&ResourceFact>,
    new_digest: Option<&str>,
) -> FsReadMotive {
    // The legacy path/digest projection cannot prove that this exact range
    // was exposed before. Keep it conservative for callers without protocol
    // window evidence; neither a descriptor nor provenance=Read is enough.
    classify_fs_read_motive_with_protocol_exposure(residency, prior, new_digest, false)
}

pub(crate) fn classify_fs_read_motive_with_protocol_exposure(
    residency: FsRereadClass,
    prior: Option<&ResourceFact>,
    new_digest: Option<&str>,
    prior_protocol_exposure: bool,
) -> FsReadMotive {
    let new_digest = new_digest.filter(|digest| !digest.is_empty());
    if let Some(fact) = prior {
        let old = (!fact.digest.is_empty()).then_some(fact.digest.as_str());
        if let (Some(old), Some(new)) = (old, new_digest)
            && old != new
        {
            return FsReadMotive::Changed;
        }
    }
    match residency {
        FsRereadClass::Warm => return FsReadMotive::Warm,
        FsRereadClass::Stored => return FsReadMotive::Stored,
        FsRereadClass::FirstRead
        | FsRereadClass::PreviouslySelected
        | FsRereadClass::SelectedDescriptor
        | FsRereadClass::ExternalDescriptor
        | FsRereadClass::ResidentUnselected => {}
    }
    // 身份只剩描述符，而历史协议读取结果具备完整同版本范围证明。
    // 这不额外证明历史模型 ACK。只有描述符驻留算数：ResidentUnselected 说明引擎仍持有正
    // 文（是打包选择而非丢失），FirstRead 则从未物化过正文、无缓存可
    // 用——这两类都不归入本动机。
    if let Some(fact) = prior {
        let unchanged = (!fact.digest.is_empty())
            .then_some(fact.digest.as_str())
            .zip(new_digest)
            .is_some_and(|(old, new)| old == new);
        if unchanged
            && fact.provenance == ResourceProvenance::Read
            && prior_protocol_exposure
            && matches!(
                residency,
                FsRereadClass::SelectedDescriptor | FsRereadClass::ExternalDescriptor
            )
        {
            return FsReadMotive::ProtocolCheckpointBodyMissing;
        }
    }
    if let Some(fact) = prior {
        if fact.freshness == ResourceFreshness::NeedsRevalidation {
            return FsReadMotive::NeedsRevalidation;
        }
        if fact.freshness == ResourceFreshness::Fresh {
            return match residency {
                FsRereadClass::PreviouslySelected => FsReadMotive::BodyVisibleCurrent,
                FsRereadClass::SelectedDescriptor | FsRereadClass::ExternalDescriptor => {
                    FsReadMotive::DescriptorOnly
                }
                FsRereadClass::FirstRead
                | FsRereadClass::ResidentUnselected
                | FsRereadClass::Warm
                | FsRereadClass::Stored => FsReadMotive::CheckedFresh,
            };
        }
    }
    match residency {
        FsRereadClass::PreviouslySelected => FsReadMotive::BodyVisibleCurrent,
        FsRereadClass::SelectedDescriptor | FsRereadClass::ExternalDescriptor => {
            FsReadMotive::DescriptorOnly
        }
        FsRereadClass::ResidentUnselected | FsRereadClass::FirstRead => FsReadMotive::First,
        FsRereadClass::Warm => FsReadMotive::Warm,
        FsRereadClass::Stored => FsReadMotive::Stored,
    }
}

/// Evidence of the requested interval, not a path-level memory guess. The
/// live TurnFrame retains original result metadata when its model-facing
/// tail is checkpointed. No cache slot, old checkpoint or Context storage
/// is read here. Exclude the current action batch: its earlier sibling
/// results have not reached the model's next consumption ACK yet.
/// This proves old result-range provenance, not an independent historical
/// model-consumption ACK; current body visibility is checked separately.
pub(crate) fn prior_protocol_exposure_covers(frame: &TurnFrame, output: &ToolOutput) -> bool {
    if !output.ok || output.tool_name != "fs.read" {
        return false;
    }
    let Some(touch) = output.resource_touches().into_iter().next() else {
        return false;
    };
    let Some(requested) = crate::prompt::file_read_window_from_output(output, &touch)
        .filter(|window| window.complete)
    else {
        return false;
    };
    let Some(boundary) = frame
        .steps
        .iter()
        .rposition(|step| matches!(step, TurnFrameStep::AssistantToolCalls { .. }))
    else {
        return false;
    };
    let mut windows = Vec::new();
    for step in frame.steps[..boundary].iter().rev() {
        let TurnFrameStep::ToolResult {
            output: previous,
            facts,
            ..
        } = step
        else {
            continue;
        };
        if !previous.ok || previous.tool_name != "fs.read" || previous.model_content.is_empty() {
            continue;
        }
        let Some(touch) = facts
            .as_deref()
            .and_then(|facts| facts.resource_touches().first().cloned())
            .or_else(|| previous.resource_touches().into_iter().next())
        else {
            continue;
        };
        let Some(window) =
            crate::prompt::file_read_window_from_output(previous, &touch).filter(|window| {
                window.complete
                    && window.path == requested.path
                    && window.revision == requested.revision
            })
        else {
            continue;
        };
        if windows.contains(&window) {
            continue;
        }
        windows.push(window);
        if agent_contracts::visible_body_windows_cover(
            &windows,
            &requested.path,
            requested.revision.as_deref(),
            requested.start_line,
            requested.end_line,
        ) {
            return true;
        }
        // Bounded diagnostic proof. Insufficient retained proof is unknown,
        // never permission to guess that GC/protocol lost the requested body.
        if windows.len() == agent_contracts::MAX_VISIBLE_BODY_WINDOWS {
            break;
        }
    }
    false
}

pub fn stamp_fs_read_motive(output: &mut ToolOutput, motive: FsReadMotive) {
    if !output.metadata.is_object() {
        output.metadata = serde_json::json!({});
    }
    if let Some(object) = output.metadata.as_object_mut() {
        object.insert(
            FS_READ_MOTIVE_KEY.to_string(),
            serde_json::Value::String(motive.as_str().to_string()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::ResourceFactKind;
    use crate::execution::ResourceProvenance;
    use agent_contracts::ResourceFreshness;

    fn fact(digest: &str, freshness: ResourceFreshness) -> ResourceFact {
        ResourceFact {
            path: "src/util.py".into(),
            digest: digest.into(),
            freshness,
            turn: 1,
            provenance: ResourceProvenance::Read,
            kind: ResourceFactKind::FileBody,
        }
    }

    fn read_window(path: &str, revision: &str, start: u32, end: u32) -> ToolOutput {
        ToolOutput {
            call_id: format!("read-{start}-{end}"),
            tool_name: "fs.read".into(),
            ok: true,
            summary: "bounded source window".into(),
            model_content: "complete source body".into(),
            artifact_ref: None,
            metadata: serde_json::json!({"path":path,"revision":revision,"start_line":start,"end_line":end}),
        }
    }

    fn append_read(frame: &mut TurnFrame, output: ToolOutput) {
        frame.push_tool_calls(vec![agent_contracts::ToolCall {
            id: output.call_id.clone(),
            name: "fs.read".into(),
            arguments: serde_json::json!({}),
        }]);
        frame.push_tool_result(output, None, agent_contracts::ToolExecutionFacts::empty());
    }

    fn begin_current_batch(frame: &mut TurnFrame) {
        frame.push_tool_calls(vec![agent_contracts::ToolCall {
            id: "current".into(),
            name: "fs.read".into(),
            arguments: serde_json::json!({}),
        }]);
    }

    #[test]
    fn descriptor_with_only_path_fact_does_not_prove_missing_protocol_range() {
        for residency in [
            FsRereadClass::SelectedDescriptor,
            FsRereadClass::ExternalDescriptor,
        ] {
            assert_eq!(
                classify_fs_read_motive(
                    residency,
                    Some(&fact("revB", ResourceFreshness::Fresh)),
                    Some("revB")
                ),
                FsReadMotive::DescriptorOnly
            );
        }
    }

    #[test]
    fn protocol_proof_unions_complete_same_version_windows_and_excludes_current_batch() {
        let wanted = read_window("src/util.py", "revB", 5, 15);
        let mut frame = TurnFrame::new("inspect");
        append_read(&mut frame, read_window("src/util.py", "revB", 1, 10));
        append_read(&mut frame, read_window("src/util.py", "revB", 11, 20));
        begin_current_batch(&mut frame);
        assert!(prior_protocol_exposure_covers(&frame, &wanted));
        // An output committed within this current batch was not part of the
        // preceding successful model consumption ACK.
        let mut frame = TurnFrame::new("inspect");
        append_read(&mut frame, read_window("src/util.py", "revB", 1, 10));
        begin_current_batch(&mut frame);
        frame.push_tool_result(
            read_window("src/util.py", "revB", 5, 20),
            None,
            agent_contracts::ToolExecutionFacts::empty(),
        );
        assert!(!prior_protocol_exposure_covers(&frame, &wanted));
    }

    #[test]
    fn protocol_proof_refuses_revision_range_and_clipping_gaps() {
        let wanted = read_window("src/util.py", "revB", 5, 15);
        for (revision, start, end, clipped) in [
            ("revA", 1, 20, false),
            ("revB", 1, 10, false),
            ("revB", 1, 20, true),
        ] {
            let mut old = read_window("src/util.py", revision, start, end);
            if clipped {
                old.metadata["truncated"] = serde_json::json!(true);
            }
            let mut frame = TurnFrame::new("inspect");
            append_read(&mut frame, old);
            begin_current_batch(&mut frame);
            assert!(!prior_protocol_exposure_covers(&frame, &wanted));
        }
    }

    #[test]
    fn protocol_proof_survives_model_tail_checkpointing_and_legacy_facts() {
        let wanted = read_window("src/util.py", "revB", 1, 10);
        let mut frame = TurnFrame::new("inspect");
        append_read(&mut frame, wanted.clone());
        // Legacy serialized frames did not carry dispatcher-lane facts;
        // retain their complete native fs.read metadata without inventing it.
        if let TurnFrameStep::ToolResult { facts, .. } = &mut frame.steps[1] {
            *facts = None;
        }
        for n in 0..10 {
            append_read(
                &mut frame,
                read_window(&format!("other-{n}.rs"), "revB", 1, 2),
            );
        }
        begin_current_batch(&mut frame);
        let (tail, _) = frame.checkpoint_tail(0);
        assert!(!prior_protocol_exposure_covers(&tail, &wanted));
        assert!(prior_protocol_exposure_covers(&frame, &wanted));
    }

    #[test]
    fn same_hash_after_unknown_is_checked_fresh_not_first() {
        // Engine has not ingested this turn's body yet, so residency is
        // first-read; Runtime still holds util.py@B.
        let motive = classify_fs_read_motive(
            FsRereadClass::FirstRead,
            Some(&fact("revB", ResourceFreshness::Fresh)),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::CheckedFresh);
    }

    #[test]
    fn body_in_last_prompt_is_body_visible_current() {
        let motive = classify_fs_read_motive(
            FsRereadClass::PreviouslySelected,
            Some(&fact("revB", ResourceFreshness::Fresh)),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::BodyVisibleCurrent);
    }

    #[test]
    fn selected_descriptor_without_a_body_read_stays_descriptor_only() {
        // 变更戳来源：运行时只知道 path@rev，正文从未被消费，缓存没有
        // 可服务的东西。
        let mut never_read = fact("revB", ResourceFreshness::Fresh);
        never_read.provenance = ResourceProvenance::MutationResult;
        let motive = classify_fs_read_motive(
            FsRereadClass::SelectedDescriptor,
            Some(&never_read),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::DescriptorOnly);
    }

    #[test]
    fn descriptor_exposure_of_a_consumed_body_is_protocol_checkpoint_missing() {
        // 模型此前读过这份正文，当前帧只剩身份：两类描述符驻留都算。
        for residency in [
            FsRereadClass::SelectedDescriptor,
            FsRereadClass::ExternalDescriptor,
        ] {
            let motive = classify_fs_read_motive_with_protocol_exposure(
                residency,
                Some(&fact("revB", ResourceFreshness::Fresh)),
                Some("revB"),
                true,
            );
            assert_eq!(motive, FsReadMotive::ProtocolCheckpointBodyMissing);
        }
    }

    #[test]
    fn pending_revalidation_descriptor_of_a_consumed_body_is_protocol_checkpoint_missing() {
        // 未知足迹边界把事实翻成 needs-revalidation；但摘要未变且来源
        // 为读取时，帧里丢的仍是缓存本可服务的正文。
        let motive = classify_fs_read_motive_with_protocol_exposure(
            FsRereadClass::SelectedDescriptor,
            Some(&fact("revB", ResourceFreshness::NeedsRevalidation)),
            Some("revB"),
            true,
        );
        assert_eq!(motive, FsReadMotive::ProtocolCheckpointBodyMissing);
    }

    #[test]
    fn external_descriptor_is_descriptor_only() {
        let motive = classify_fs_read_motive(FsRereadClass::ExternalDescriptor, None, Some("revB"));
        assert_eq!(motive, FsReadMotive::DescriptorOnly);
    }

    #[test]
    fn gc_warm_wins_over_fresh_identity() {
        let motive = classify_fs_read_motive(
            FsRereadClass::Warm,
            Some(&fact("revB", ResourceFreshness::Fresh)),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::Warm);
    }

    #[test]
    fn digest_change_is_changed() {
        let motive = classify_fs_read_motive(
            FsRereadClass::PreviouslySelected,
            Some(&fact("revA", ResourceFreshness::Fresh)),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::Changed);
    }

    #[test]
    fn pending_revalidation_without_gc_is_needs_revalidation() {
        let motive = classify_fs_read_motive(
            FsRereadClass::ResidentUnselected,
            Some(&fact("revB", ResourceFreshness::NeedsRevalidation)),
            Some("revB"),
        );
        assert_eq!(motive, FsReadMotive::NeedsRevalidation);
    }

    #[test]
    fn no_fact_first_read_is_first() {
        let motive = classify_fs_read_motive(FsRereadClass::FirstRead, None, Some("revA"));
        assert_eq!(motive, FsReadMotive::First);
    }

    #[test]
    fn old_selected_current_wire_name_still_parses() {
        assert_eq!(
            FsReadMotive::parse("selected-current"),
            Some(FsReadMotive::BodyVisibleCurrent)
        );
        assert_eq!(
            FsReadMotive::parse("body-visible-current"),
            Some(FsReadMotive::BodyVisibleCurrent)
        );
    }
}
