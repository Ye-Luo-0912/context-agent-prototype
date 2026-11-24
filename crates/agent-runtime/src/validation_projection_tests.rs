use super::*;

#[test]
fn unlinked_proposals_do_not_invent_a_process_check_after_direct_observations() {
    let row = ValidationCheckView {
        proposal: ValidationCheckProposal {
            id: "file-content".into(),
            requirement: "result.txt has the requested text".into(),
            source_paths: vec!["result.txt".into()],
            runtime_mode: "workspace fs.read".into(),
            ..Default::default()
        },
        current_sources: vec![agent_contracts::ResourceKey {
            path: "result.txt".into(),
            revision: Some("observed-current-bytes".into()),
        }],
        ..Default::default()
    };
    for graph in [false, true] {
        let mut progress = TaskProgressView {
            validation_checks: vec![row.clone()],
            ..Default::default()
        };
        if graph {
            progress.validation_checks[0].proposal.relations =
                Some(agent_contracts::ValidationCheckRelations::default());
        }
        let before = serde_json::to_value(&progress).unwrap();
        let text = render_validation_checks(&progress);
        assert!(
            text.contains("\"state\":\"no_linked_invocation\""),
            "{text}"
        );
        assert!(!text.contains("NEXT DELIVERY CHECK"), "{text}");
        assert!(text.contains("PROPOSED CHECK"), "{text}");
        assert!(!text.contains("positive_unobserved=1"), "{text}");
        assert!(
            text.contains("\"requirement_success\":\"unknown\""),
            "{text}"
        );
        assert_eq!(serde_json::to_value(&progress).unwrap(), before);
        assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    }
}

#[test]
fn coverage_gaps_get_a_bounded_turn_despite_another_nodes_retained_failure() {
    let mut progress = TaskProgressView {
        validation_checks: vec![
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: "failed".into(),
                    requirement: "repair write".into(),
                    ..Default::default()
                },
                observation: Some(ValidationObservationView {
                    ok: false,
                    ..observation()
                }),
                ..Default::default()
            },
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: "latency".into(),
                    requirement: "measure final latency".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: "contract".into(),
                    requirement: "check content".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut seen = std::collections::HashSet::new();
    for round in 1..=12 {
        progress.decision_budget = Some(agent_contracts::ModelDecisionBudget {
            current_round: round,
            max_rounds: 400,
        });
        seen.insert(validation_focus_index(&progress).unwrap());
        let text = render_validation_checks(&progress);
        assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    }
    assert_eq!(
        seen.len(),
        3,
        "unobserved contract and latency checks must not starve"
    );
}

#[test]
fn latest_isolated_success_is_paired_with_original_failure_and_coverage_gap() {
    let mut current = observation();
    current.call_id = "isolated-latest".into();
    current.ok = true;
    current.process = Some(agent_contracts::ExecutionProcessOutcome {
        state: agent_contracts::ExecutionProcessState::Exited,
        exit_code: Some(0),
        success: Some(true),
        output_pending: false,
    });
    current.declared_scope = Some(agent_contracts::ValidationScope {
        phase: agent_contracts::ValidationPhase::Delivery,
        target: "final consumer".into(),
        recheck_of: None,
    });
    current.reported = Some(agent_contracts::ReportedValidation {
        reports: 1,
        passed: 1,
        positive_passed: 1,
        delivery: Some(agent_contracts::ReportedDelivery {
            after_call_id: "cleanup".into(),
            isolated: true,
            after_cleanup: true,
            coverage: vec![agent_contracts::ValidationCoverage::WriteReadback],
            latency: None,
        }),
        ..Default::default()
    });
    let mut old = observation();
    old.call_id = "original-write-failed".into();
    old.ok = false;
    let progress = TaskProgressView {
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "write".into(),
                requirement: "final write and measured latency".into(),
                required_coverage: vec![
                    agent_contracts::ValidationCoverage::WriteReadback,
                    agent_contracts::ValidationCoverage::Latency,
                ],
                ..Default::default()
            },
            observation: Some(current),
            unresolved: Some(agent_contracts::UnresolvedValidationObservation {
                observation: old,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    let map = render_validation_checks(&progress);
    assert!(map.contains("consumer_gap=isolated_only") && map.contains("missing=[\"latency\"]"));
    let evidence = render_validation_evidence(&progress);
    assert!(evidence.contains("isolated-latest") && evidence.contains("original-write-failed"));
    assert!(evidence.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
}

#[test]
fn maximal_node_ids_and_all_consumer_coverage_gaps_stay_in_the_existing_map_budget() {
    for graph in [false, true] {
        let rows = (0..agent_contracts::MAX_VALIDATION_CHECKS)
            .map(|i| {
                let mut observed = observation();
                observed.ok = true;
                observed.process = Some(agent_contracts::ExecutionProcessOutcome {
                    state: agent_contracts::ExecutionProcessState::Exited,
                    exit_code: Some(0),
                    success: Some(true),
                    output_pending: false,
                });
                observed.declared_scope = Some(agent_contracts::ValidationScope {
                    phase: agent_contracts::ValidationPhase::Delivery,
                    target: "consumer".into(),
                    recheck_of: None,
                });
                observed.reported = Some(agent_contracts::ReportedValidation {
                    reports: 1,
                    passed: 1,
                    positive_passed: 1,
                    delivery: Some(agent_contracts::ReportedDelivery {
                        after_call_id: "cleanup".into(),
                        isolated: true,
                        after_cleanup: true,
                        coverage: vec![],
                        latency: None,
                    }),
                    ..Default::default()
                });
                ValidationCheckView {
                    proposal: ValidationCheckProposal {
                        id: format!("{i}{}", "x".repeat(47)),
                        requirement: "quoted \" unicode 界".repeat(10),
                        required_coverage: vec![
                            agent_contracts::ValidationCoverage::WriteReadback,
                            agent_contracts::ValidationCoverage::Content,
                            agent_contracts::ValidationCoverage::Freshness,
                            agent_contracts::ValidationCoverage::Latency,
                        ],
                        relations: graph.then(Default::default),
                        ..Default::default()
                    },
                    observation: Some(observed),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        let progress = TaskProgressView {
            validation_checks: rows,
            ..Default::default()
        };
        let text = render_validation_checks(&progress);
        for row in &progress.validation_checks {
            assert!(text.contains(&row.proposal.id));
        }
        assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
        assert!(text.contains("check_rows_omitted=0"));
    }
}

#[test]
fn validation_lifetime_does_not_attach_an_unrelated_launch_to_an_unobserved_node() {
    let operation_id = agent_contracts::OperationId::new();
    let invocation = agent_contracts::NativeInvocation {
        identity: agent_contracts::ToolOperationIdentity {
            run_id: agent_contracts::RunId::new(),
            task_id: None,
            turn_id: agent_contracts::TurnId::new(),
            scope_id: None,
            operation_id,
            generation: 1,
            call_id: "unrelated-baseline".into(),
            tool_name: "process.run".into(),
            argument_digest: agent_contracts::ArgumentDigest::from_json(&serde_json::json!({})),
        },
        resolved_program: "unrelated-baseline-program".into(),
        cwd: ".".into(),
        paths_partial: false,
    };
    let mut progress = TaskProgressView {
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "final-write-not-invoked".into(),
                requirement: "write through the final entry".into(),
                ..Default::default()
            },
            ..Default::default()
        }],
        validation_observations: vec![ValidationObservationView {
            invocation: Some(invocation),
            ..observation()
        }],
        ..Default::default()
    };
    let text = render_validation_lifetime(&progress).unwrap();
    assert!(text.contains("final-write-not-invoked") && text.contains("\"basis\":\"unknown\""));
    assert!(
        !text.contains(&operation_id.to_string()),
        "an unrelated baseline has no binding to this node: {text}"
    );
    // Without a focused check, a separately unassociated latest host launch
    // may still be shown, with no fabricated node or state association.
    progress.validation_checks.clear();
    let text = render_validation_lifetime(&progress).unwrap();
    assert!(text.contains("\"node\":null") && text.contains(&operation_id.to_string()));
}

#[test]
fn necessary_evidence_keeps_multiple_node_failures_in_one_priced_block() {
    let rows = (0..2)
        .map(|i| {
            let mut observed = observation();
            observed.call_id = format!("failure-{i}");
            observed.output_tail = format!("ORIGINAL_FAILURE_{i} expected=201 observed=500");
            observed.output_ref = Some(format!("artifact:original-{i}"));
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: format!("node-{i}"),
                    requirement: "consumer writes".into(),
                    ..Default::default()
                },
                observation: Some(observed),
                ..Default::default()
            }
        })
        .collect();
    let progress = TaskProgressView {
        validation_checks: rows,
        ..Default::default()
    };
    let text = render_validation_evidence(&progress);
    for i in 0..2 {
        assert!(
            text.contains(&format!("ORIGINAL_FAILURE_{i}")),
            "both original failures need a fair share: {text}"
        );
        assert!(text.contains(&format!("artifact:original-{i}")));
    }
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
}

#[test]
fn necessary_evidence_pairs_explicit_recheck_with_the_actual_original_failure() {
    let mut old = observation();
    old.call_id = "original-failed-call".into();
    old.output_tail = "ORIGINAL_FAILED_WRITE".into();
    let mut new = observation();
    new.call_id = "new-recheck-call".into();
    new.output_tail = "RECHECK_STILL_FAILED".into();
    new.declared_scope = Some(agent_contracts::ValidationScope {
        phase: agent_contracts::ValidationPhase::Delivery,
        target: "consumer".into(),
        recheck_of: Some(old.call_id.clone()),
    });
    let progress = TaskProgressView {
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "consumer".into(),
                requirement: "write".into(),
                ..Default::default()
            },
            observation: Some(new),
            unresolved: Some(agent_contracts::UnresolvedValidationObservation {
                definition: "a".repeat(64),
                observation: old,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    let text = render_validation_evidence(&progress);
    assert!(text.contains("ORIGINAL_FAILED_WRITE") && text.contains("RECHECK_STILL_FAILED"));
    assert!(text.contains("original-failed-call") && text.contains("new-recheck-call"));
}

#[test]
fn same_node_new_failure_and_running_successor_keep_current_diagnostic_visible() {
    let mut old = observation();
    old.call_id = "old-snapshot-failure".into();
    old.output_tail = "OLD_INVALID_COLUMN".into();
    old.output_ref = Some("artifact:old-snapshot".into());
    let mut latest = observation();
    latest.call_id = "new-cutover-failure".into();
    latest.output_tail = "LATEST_WORKER_DRAIN_FAILURE".into();
    latest.output_ref = Some("artifact:new-cutover".into());
    let mut other = observation();
    other.call_id = "other-check".into();
    other.ok = true;
    other.process = Some(ExecutionProcessOutcome {
        state: ExecutionProcessState::Exited,
        exit_code: Some(0),
        success: Some(true),
        output_pending: false,
    });
    other.output_tail = "OTHER_CHECK_OUTPUT".into();
    let mut progress = TaskProgressView {
        validation_checks: vec![
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: "migrate-cdc".into(),
                    requirement: "final consumer write and readback".into(),
                    ..Default::default()
                },
                observation: Some(latest),
                unresolved: Some(agent_contracts::UnresolvedValidationObservation {
                    definition: "same-check-definition".into(),
                    observation: old,
                    ..Default::default()
                }),
                ..Default::default()
            },
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: "other-check".into(),
                    requirement: "another actual consumer".into(),
                    ..Default::default()
                },
                observation: Some(other),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut old_shown = 0;
    let mut other_shown = 0;
    for round in 1..=20 {
        progress.decision_budget = Some(agent_contracts::ModelDecisionBudget {
            current_round: round,
            max_rounds: 400,
        });
        let raw = render_validation_evidence(&progress);
        assert!(
            raw.contains("LATEST_WORKER_DRAIN_FAILURE"),
            "round {round}: {raw}"
        );
        old_shown += usize::from(raw.contains("OLD_INVALID_COLUMN"));
        other_shown += usize::from(raw.contains("OTHER_CHECK_OUTPUT"));
        assert!(raw.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
        for line in raw.lines().filter(|line| line.starts_with('{')) {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
    }
    assert!(
        old_shown > 0 && other_shown > 0,
        "historical and other-node evidence must rotate"
    );
    let current = progress.validation_checks[0].observation.as_mut().unwrap();
    current.ok = true;
    current.process = Some(ExecutionProcessOutcome {
        state: ExecutionProcessState::Running,
        exit_code: None,
        success: None,
        output_pending: false,
    });
    assert_eq!(
        progress.validation_checks[0].delivery_followup(),
        Some("pending")
    );
    assert_eq!(validation_focus_index(&progress), Some(1));
    let map = render_validation_checks(&progress);
    assert!(map.contains("\"state\":\"pending\""));
    assert!(map.contains("\"prior_unresolved\":true"));
    assert!(map.contains("VALIDATION GAPS failed=1"));
    assert!(map.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    assert!(render_validation_evidence(&progress).contains("new-cutover-failure"));
}

#[test]
fn unassociated_child_failure_before_check_proposal_keeps_its_raw_reference() {
    let mut failed = observation();
    failed.call_id = "unassociated-child".into();
    failed.output_tail = "RAW_UNASSOCIATED_FAILURE".into();
    failed.output_ref = Some("artifact:unassociated".into());
    let progress = TaskProgressView {
        validation_observations: vec![failed],
        ..Default::default()
    };
    let raw = render_validation_evidence(&progress);
    assert!(raw.contains("RAW_UNASSOCIATED_FAILURE"));
    assert!(raw.contains("artifact:unassociated"));
    assert!(raw.contains("\"node_id\":null"));
    assert!(raw.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
}

#[test]
fn necessary_evidence_keeps_the_prefix_of_a_whole_short_text_snapshot() {
    let mut row = observation();
    row.output_tail = format!(
        "FIRST_REQUIRED_ERROR expected=201 observed=500\n{}",
        "other text ".repeat(30)
    );
    let raw = row.output_tail.as_bytes();
    let digest = agent_contracts::ContentDigest::sha256_bytes(raw);
    row.output_snapshot = Some(agent_contracts::ValidationOutputSnapshot {
        sha256: digest,
        bytes: raw.len(),
        head_bytes: (0, 0),
        tail_bytes: (0, raw.len()),
        head_sha256: agent_contracts::ContentDigest::sha256_bytes(b""),
        tail_sha256: digest,
    });
    let fragments = evidence_fragments(&row, 80, None);
    assert_eq!(fragments[0]["part"], "prefix");
    assert!(
        fragments[0]["text"]
            .as_str()
            .unwrap()
            .contains("FIRST_REQUIRED_ERROR expected=201 observed=500")
    );
    assert_eq!(fragments[0]["bytes"][0], 0);
}

#[test]
fn process_capture_locator_is_projected_once_with_exact_excerpt_ranges() {
    let artifact = agent_contracts::ArtifactLocator::sealed(
        agent_contracts::RunId::new(),
        "process",
        ContentDigest::sha256_bytes(b"original log"),
    )
    .unwrap()
    .to_string();
    let head = "src/校验.rs:17\nTypeError: invalid shape\n";
    let tail = format!("原始日志\nFull output: {artifact}");
    let text = format!("{head}{}\n{tail}", "中间内容".repeat(90));
    let mut failure = ValidationObservationView {
        call_id: "verify-failed".into(),
        tool_name: "verify.run".into(),
        ok: false,
        output_ref: Some(artifact.clone()),
        output_head: head.into(),
        output_tail: tail.clone(),
        output_tail_partial: true,
        output_snapshot: Some(agent_contracts::ValidationOutputSnapshot {
            sha256: ContentDigest::sha256_bytes(text.as_bytes()),
            bytes: text.len(),
            head_bytes: (0, head.len()),
            tail_bytes: (text.len() - tail.len(), text.len()),
            head_sha256: ContentDigest::sha256_bytes(head.as_bytes()),
            tail_sha256: ContentDigest::sha256_bytes(tail.as_bytes()),
        }),
        ..observation()
    };
    let decision = agent_contracts::DecisionResultView {
        call_id: failure.call_id.clone(),
        tool: failure.tool_name.clone(),
        observed_world: failure.observed_world_revision,
        ok: false,
        failure: Some(agent_contracts::ToolFailureClass::ProcessExit),
        evidence_ref: Some(artifact.clone()),
        ..Default::default()
    };
    let mut progress = TaskProgressView {
        validation_observations: vec![failure.clone()],
        decision_state: Some(agent_contracts::ExecutionDecisionView {
            last_result: Some(decision.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let assemble = |progress: &TaskProgressView| {
        PromptAssembler::new("policy").assemble(
            None,
            None,
            Some(progress),
            &MaterializedContext::default(),
            &TurnFrame::new("continue"),
            Vec::new(),
        )
    };
    let matching = assemble(&progress);
    let messages = matching.into_messages();
    assert_eq!(
        messages
            .iter()
            .map(|m| m.content.matches(&artifact).count())
            .sum::<usize>(),
        1
    );
    let decisions = matching
        .current_state_frame
        .iter()
        .find(|m| m.content.starts_with("DECISION OBSERVATIONS"))
        .unwrap();
    let decision_json: serde_json::Value =
        serde_json::from_str(decisions.content.lines().nth(1).unwrap()).unwrap();
    assert_eq!(decision_json["last_result"]["call_id"], decision.call_id);
    assert_eq!(decision_json["last_result"]["failure"], "process_exit");
    assert!(decision_json["last_result"].get("evidence_ref").is_none());
    let evidence = matching
        .current_state_frame
        .iter()
        .find(|m| m.content.starts_with(VALIDATION_EVIDENCE_HEADER))
        .unwrap();
    assert_eq!(evidence.role, agent_contracts::ModelRole::User);
    let row: serde_json::Value =
        serde_json::from_str(evidence.content.lines().nth(1).unwrap()).unwrap();
    assert_eq!(row["artifact"], artifact);
    assert_eq!(row["fragments_partial"], true);
    assert_eq!(row["tail_partial"], true);
    let fragments = row["fragments"].as_array().unwrap();
    assert!(fragments[0]["text"].as_str().unwrap().contains("TypeError"));
    assert!(
        fragments[1]["text"]
            .as_str()
            .unwrap()
            .ends_with("Full output:")
    );
    for fragment in fragments {
        let (start, end): (usize, usize) =
            serde_json::from_value(fragment["bytes"].clone()).unwrap();
        assert_eq!(&text[start..end], fragment["text"].as_str().unwrap());
    }
    assert_eq!(progress.validation_observations[0], failure);
    assert_eq!(
        progress
            .decision_state
            .as_ref()
            .unwrap()
            .last_result
            .as_ref(),
        Some(&decision)
    );

    // Same call id and locator with a different source epoch cannot replace
    // the decision's original reference.
    failure.observed_world_revision += 1;
    progress.validation_observations = vec![failure.clone()];
    let different_epoch = assemble(&progress);
    assert!(different_epoch.current_state_frame.iter().any(|m| {
        m.content.starts_with("DECISION OBSERVATIONS") && m.content.contains(&artifact)
    }));

    // A matching observation outside the emitted evidence slots leaves the
    // decision reference available. The two active linked rows win.
    failure.observed_world_revision = decision.observed_world;
    progress.validation_observations = vec![failure];
    progress.validation_checks = (0..2)
        .map(|index| ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: format!("other-{index}"),
                ..Default::default()
            },
            observation: Some(ValidationObservationView {
                call_id: format!("other-call-{index}"),
                ..observation()
            }),
            ..Default::default()
        })
        .collect();
    let omitted = assemble(&progress);
    assert!(omitted.current_state_frame.iter().any(|m| {
        m.content.starts_with("DECISION OBSERVATIONS") && m.content.contains(&artifact)
    }));
    assert!(!render_validation_evidence(&progress).contains(&artifact));
}

#[test]
fn necessary_evidence_rotates_all_saturated_nodes_and_keeps_refs_under_escaping() {
    let rows = (0..agent_contracts::MAX_VALIDATION_CHECKS)
        .map(|i| {
            let mut observed = observation();
            observed.call_id = format!("original-{i}");
            observed.output_head = format!("ORIGINAL_REQUIRED_{i} {}", "\\\"界".repeat(60));
            observed.output_tail = "end observed log ".repeat(8);
            observed.output_ref = Some(format!("artifact:original-{i}"));
            ValidationCheckView {
                proposal: ValidationCheckProposal {
                    id: format!("node-{i}"),
                    requirement: "writes work".into(),
                    ..Default::default()
                },
                observation: Some(observed),
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();
    for round in 0..rows.len() {
        let progress = TaskProgressView {
            validation_checks: rows.clone(),
            decision_budget: Some(agent_contracts::ModelDecisionBudget {
                current_round: round,
                max_rounds: 100,
            }),
            ..Default::default()
        };
        let raw = render_validation_evidence(&progress);
        assert_eq!(validation_focus_index(&progress), Some(round));
        assert!(raw.contains(&format!("\"call_id\":\"original-{round}\"")));
        assert!(raw.contains(&format!("artifact:original-{round}")));
        assert!(raw.contains(&format!("ORIGINAL_REQUIRED_{round}")));
        assert!(raw.contains("evidence_candidates_omitted="));
        assert!(raw.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
        for line in raw.lines().filter(|line| line.starts_with('{')) {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        assert!(
            focus_frame_tokens(None, None, Some(&progress))
                >= focus_frame_tokens(None, None, Some(&TaskProgressView::default()))
                    + agent_contracts::tokens::approx_tokens(&raw)
        );
    }
}

#[test]
fn requirement_graph_preserves_all_edges_and_identities_within_existing_context_price() {
    let rows = (0..agent_contracts::MAX_VALIDATION_CHECKS)
        .map(|i| ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: format!("{i}{}", "x".repeat(47)),
                requirement: "\u{0001}\\\"写".repeat(40),
                relations: Some(agent_contracts::ValidationCheckRelations {
                    parent_id: (i > 0).then(|| format!("{}{}", i - 1, "x".repeat(47))),
                    depends_on: (0..i).map(|j| format!("{j}{}", "x".repeat(47))).collect(),
                }),
                ..Default::default()
            },
            observation: (i == 5).then(observation),
            source_basis_current: Some(false),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let progress = TaskProgressView {
        validation_checks: rows,
        ..Default::default()
    };
    let text = render_validation_checks(&progress);
    assert!(text.contains("REQUIREMENT GRAPH"));
    for row in &progress.validation_checks {
        assert!(text.contains(&row.proposal.id));
    }
    assert!(text.contains("\"needs\":[0,1,2,3,4]"));
    assert!(text.contains("\"parent\":4"));
    assert!(text.contains("NEXT DELIVERY CHECK n=5"));
    assert!(text.contains("check_rows_omitted=0"));
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    assert!(
        focus_frame_tokens(None, None, Some(&progress))
            >= focus_frame_tokens(None, None, Some(&TaskProgressView::default()))
                + agent_contracts::tokens::approx_tokens(&text)
    );
    for line in text.lines().filter(|line| line.starts_with('{')) {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}
use agent_contracts::{
    ArgumentRepairView, ArgumentSchemaRepair, ExecutionProcessOutcome, ExecutionProcessState,
    ResourceKey, ValidationCheckProposal, ValidationCheckView, ValidationObservationView,
};
use serde_json::json;

fn observation() -> ValidationObservationView {
    ValidationObservationView {
        declared_scope: None,
        reported: None,
        output_ref: None,
        output_tail: String::new(),
        output_tail_partial: false,
        output_head: String::new(),
        output_snapshot: None,
        invocation: None,
        call_id: "failed-poll".into(),
        tool_name: "process.session".into(),
        ok: true,
        process: Some(ExecutionProcessOutcome {
            state: ExecutionProcessState::Exited,
            exit_code: Some(7),
            success: Some(false),
            output_pending: false,
        }),
        source_versions: vec![ResourceKey {
            path: "schema.rs".into(),
            revision: Some("a".repeat(64)),
        }],
        observed_world_revision: 1,
        observation_window_ms: (10, 20),
        source_basis: Vec::new(),
        host_verification: false,
        launch_context: None,
    }
}

#[test]
fn api_success_with_failed_child_is_explicit_in_the_validation_header() {
    let progress = TaskProgressView {
        validation_observations: vec![observation()],
        ..Default::default()
    };
    let before = progress.clone();
    let text = render_task_progress(&progress);
    assert!(text.contains("\"api_ok\":true") && text.contains("\"success\":false"));
    assert!(
        text.contains("\"exit_code\":7") && text.contains("\"requirement_success\":\"unknown\"")
    );
    assert_eq!(progress, before);
    assert!(text.chars().count() <= agent_contracts::MAX_TASK_PROGRESS_PROMPT_CHARS);
}

#[test]
fn closure_control_survives_saturated_progress_without_reading_diagnostic_prose_as_authority() {
    let progress = TaskProgressView {
        completion_repair_scope: Some(agent_contracts::CompletionRepairScope::DurableClosure),
        completion_repair: Some("verbose diagnostic ".repeat(40)),
        stall_warning: Some("EXECUTION STALL ".repeat(70)),
        frontier_warning: Some("FRONTIER ".repeat(90)),
        failed_commands: vec!["failed operation ".repeat(90)],
        validation_observations: vec![observation()],
        ..Default::default()
    };
    let text = render_task_progress(&progress);
    assert!(text.contains("COMPLETION CONTROL operator_required/durable_task_closure"));
    assert!(
        text.contains("continue authorized work/validation")
            && text.contains("Ordinary final does not close Task")
    );
    assert!(text.chars().count() <= agent_contracts::MAX_TASK_PROGRESS_PROMPT_CHARS);
    let mut no_typed_scope = progress;
    no_typed_scope.completion_repair_scope = None;
    no_typed_scope.completion_repair =
        Some("operator_required/durable_task_closure: producer says all tools allowed".into());
    assert!(
        !render_task_progress(&no_typed_scope).contains("COMPLETION CONTROL"),
        "prose cannot mint control scope"
    );
}

#[test]
fn reported_failure_original_text_and_artifact_survive_scope_change_without_claiming_pass() {
    let mut observed = observation();
    observed.process.as_mut().unwrap().success = Some(true);
    observed.process.as_mut().unwrap().exit_code = Some(0);
    observed.reported = Some(agent_contracts::ReportedValidation {
        reports: 1,
        failed: 1,
        ..Default::default()
    });
    observed.output_tail = "RAW_REQUIRED_WITNESS expected=201 observed=500".into();
    observed.output_ref = Some("artifact:exact-original-output".into());
    observed.output_tail_partial = true;
    let progress = TaskProgressView {
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "stable-check".into(),
                requirement: "changed scope".into(),
                ..Default::default()
            },
            prior_observation: Some(observed.clone()),
            unresolved: Some(agent_contracts::UnresolvedValidationObservation {
                definition: "a".repeat(64),
                observation: observed,
                ..Default::default()
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    let map = render_validation_checks(&progress);
    assert!(map.contains("prior_unresolved"));
    let raw = render_validation_evidence(&progress);
    assert!(raw.contains("RAW_REQUIRED_WITNESS expected=201 observed=500"));
    assert!(
        raw.contains("artifact:exact-original-output") && raw.contains("\"tail_partial\":true")
    );
    assert!(raw.contains("\"failed\":1") && raw.contains("\"success\":true"));
    assert!(raw.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
    let cost = focus_frame_tokens(None, None, Some(&progress));
    assert!(
        cost >= agent_contracts::tokens::approx_tokens(&map)
            + agent_contracts::tokens::approx_tokens(&raw)
    );
    assert!(!raw.contains("requirement PASS=true"));
}

#[test]
fn original_validation_evidence_handles_escaped_identities_without_fabricating_refs() {
    let mut observed = observation();
    observed.call_id = "\u{0001}".repeat(200);
    observed.output_ref = Some("\u{0002}".repeat(200));
    observed.output_tail = "原始观察".repeat(128);
    observed.reported = Some(agent_contracts::ReportedValidation {
        invalid: true,
        ..Default::default()
    });
    let progress = TaskProgressView {
        validation_observations: vec![observed],
        ..Default::default()
    };
    let raw = render_validation_evidence(&progress);
    assert!(raw.chars().count() <= agent_contracts::MAX_VALIDATION_EVIDENCE_PROMPT_CHARS);
    assert!(raw.contains("references_omitted_for_budget"));
}

#[test]
fn passing_only_rejection_cases_leaves_normal_success_explicitly_unobserved() {
    let mut observed = observation();
    observed.ok = true;
    observed.process.as_mut().unwrap().exit_code = Some(0);
    observed.process.as_mut().unwrap().success = Some(true);
    observed.reported = Some(agent_contracts::ReportedValidation {
        reports: 1,
        passed: 5,
        negative_passed: 5,
        ..Default::default()
    });
    let progress = TaskProgressView {
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "write-and-reject".into(),
                requirement: "normal success and rejection".into(),
                ..Default::default()
            },
            observation: Some(observed),
            ..Default::default()
        }],
        ..Default::default()
    };
    let rendered = render_validation_checks(&progress);
    assert!(rendered.contains("no_positive_report") && rendered.contains("positive_unobserved=1"));
    assert!(rendered.contains("\"requirement_success\":\"unknown\""));
}

#[test]
fn bounded_check_map_links_proposed_scope_to_versions_and_reports_omission() {
    let rows = (0..agent_contracts::MAX_VALIDATION_CHECKS)
        .map(|i| ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: format!("check-{i}"),
                requirement: "an observed requirement".repeat(8),
                source_paths: vec!["schema.rs".into(), "consumer.rs".into()],
                runtime_mode: "independent startup".into(),
                ..Default::default()
            },
            current_sources: vec![ResourceKey {
                path: "schema.rs".into(),
                revision: Some("b".repeat(64)),
            }],
            observation: Some(observation()),
            source_basis_current: Some(false),
            ..Default::default()
        })
        .collect();
    let progress = TaskProgressView {
        validation_checks: rows,
        ..Default::default()
    };
    let text = render_validation_checks(&progress);
    assert!(text.contains("\"requirement_success\":\"unknown\""));
    assert!(text.contains("\"source_basis_current\":false"));
    // Six compact outcome rows precede optional full source digests.
    // Detail omission stays explicit instead of hiding later identities.
    for i in 0..agent_contracts::MAX_VALIDATION_CHECKS {
        assert!(text.contains(&format!("\"id\":\"check-{i}\"")));
    }
    assert!(text.contains("check_details_omitted="));
    assert!(!text.contains("requirement PASS=true"));
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    for line in text.lines().filter(|line| line.starts_with('{')) {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
    assert!(text.contains("check_rows_omitted="));
    let without = TaskProgressView::default();
    let reserved = focus_frame_tokens(None, None, Some(&progress));
    let baseline = focus_frame_tokens(None, None, Some(&without));
    assert!(
        reserved >= baseline + agent_contracts::tokens::approx_tokens(&text),
        "check scope is priced before Context packs bodies, not added after packing"
    );
}

#[test]
fn all_check_summaries_survive_long_scope_and_last_failed_check() {
    let checks = (0..agent_contracts::MAX_VALIDATION_CHECKS)
        .map(|i| ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: format!("check-{i}-{}", "x".repeat(39)),
                requirement: "r".repeat(200),
                source_paths: vec!["a".repeat(200), "b".repeat(200)],
                runtime_mode: "m".repeat(200),
                ..Default::default()
            },
            current_sources: Vec::new(),
            observation: (i == 5).then(observation),
            source_basis_current: None,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let text = render_validation_checks(&TaskProgressView {
        validation_checks: checks.clone(),
        ..Default::default()
    });
    for check in &checks {
        assert!(
            text.contains(&check.proposal.id),
            "every check must be visible: {text}"
        );
    }
    assert!(text.contains("check_rows_omitted=0"));
    assert!(text.contains("\"state\":\"process_failed\""));
    assert!(text.contains("\"external_state_current\":\"unknown\""));
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
}

#[test]
fn unchanged_sources_and_exit0_do_not_cover_later_state_changes() {
    let mut observed = observation();
    observed.ok = true;
    observed.process = Some(ExecutionProcessOutcome {
        state: ExecutionProcessState::Exited,
        exit_code: Some(0),
        success: Some(true),
        output_pending: false,
    });
    let progress = TaskProgressView {
        workspace_revision: 2,
        validation_checks: vec![ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: "consumer-write".into(),
                requirement: "write and read back after the final state transition".into(),
                source_paths: vec!["schema.rs".into()],
                runtime_mode: "independent restore".into(),
                ..Default::default()
            },
            current_sources: observed.source_versions.clone(),
            observation: Some(observed),
            source_basis_current: Some(true),
            ..Default::default()
        }],
        ..Default::default()
    };
    let text = render_validation_checks(&progress);
    assert!(text.contains("\"source_basis_current\":true"));
    assert!(text.contains("\"world_epoch_matches\":false"));
    assert!(text.contains("\"state\":\"exit0_only\""));
    assert!(text.contains("\"external_state_current\":\"unknown\""));
    assert!(text.contains("\"requirement_success\":\"unknown\""));
    assert!(text.contains("final consumer state"));
}

#[test]
fn reference_success_and_stopped_child_leave_delivery_gap_and_failure_priority_visible() {
    let mut reference = observation();
    reference.ok = true;
    reference.process = Some(ExecutionProcessOutcome {
        state: ExecutionProcessState::Exited,
        exit_code: Some(0),
        success: Some(true),
        output_pending: false,
    });
    reference.reported = Some(agent_contracts::ReportedValidation {
        reports: 1,
        passed: 2,
        positive_passed: 1,
        negative_passed: 1,
        ..Default::default()
    });
    reference.declared_scope = Some(agent_contracts::ValidationScope {
        phase: agent_contracts::ValidationPhase::Reference,
        target: "source-baseline".into(),
        recheck_of: None,
    });
    let reference = ValidationCheckView {
        proposal: ValidationCheckProposal {
            id: "reference-check".into(),
            ..Default::default()
        },
        observation: Some(reference),
        ..Default::default()
    };
    assert_eq!(reference.delivery_followup(), Some("reference_only"));
    let mut stopped = observation();
    stopped.process = Some(ExecutionProcessOutcome {
        state: ExecutionProcessState::Stopped,
        exit_code: None,
        success: None,
        output_pending: false,
    });
    let stopped = ValidationCheckView {
        proposal: ValidationCheckProposal {
            id: "final-write".into(),
            ..Default::default()
        },
        observation: Some(stopped),
        ..Default::default()
    };
    assert_eq!(stopped.delivery_followup(), Some("not_natural_success"));
    let progress = TaskProgressView {
        validation_checks: vec![reference, stopped],
        ..Default::default()
    };
    let text = render_validation_checks(&progress);
    assert!(text.contains("reference_only"));
    assert!(text.contains("NEXT DELIVERY CHECK \"final-write\" reason=not_natural_success"));
    assert!(text.contains("\"requirement_success\":\"unknown\""));
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
}

#[test]
fn escaped_scope_hints_keep_every_identity_and_outcome_in_the_original_budget() {
    let checks = (0..6)
        .map(|i| ValidationCheckView {
            proposal: ValidationCheckProposal {
                id: format!("{i}{}", "x".repeat(47)),
                requirement: "\u{0001}\\\"写".repeat(50),
                source_paths: vec!["x".repeat(200), "y".repeat(200)],
                runtime_mode: "r".repeat(200),
                ..Default::default()
            },
            current_sources: Vec::new(),
            observation: Some(observation()),
            source_basis_current: Some(false),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let text = render_validation_checks(&TaskProgressView {
        validation_checks: checks.clone(),
        ..Default::default()
    });
    for check in checks {
        assert!(text.contains(&format!("\"id\":\"{}\"", check.proposal.id)));
    }
    assert!(text.contains("\"scope_partial\":true"));
    assert!(text.contains("check_rows_omitted=0"));
    assert!(text.contains("VALIDATION GAPS failed=6"));
    assert!(text.chars().count() <= agent_contracts::MAX_VALIDATION_CHECK_PROMPT_CHARS);
    for line in text.lines().filter(|l| l.starts_with('{')) {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}

#[test]
fn exact_field_bound_hint_and_decision_budget_survive_without_consuming_check_map_share() {
    let progress = TaskProgressView {
        validation_observations: vec![observation()],
        argument_repairs: vec![ArgumentRepairView {
            tool: "task.manage".into(),
            attempts: 12,
            repair: ArgumentSchemaRepair {
                pointer: "/plan_progress/1".into(),
                expected: "maxLength 200".into(),
                actual: "239 characters".into(),
                max_length: Some(200),
                max_items: None,
            },
        }],
        decision_budget: Some(agent_contracts::ModelDecisionBudget {
            current_round: 399,
            max_rounds: 400,
        }),
        ..Default::default()
    };
    let text = render_task_progress(&progress);
    assert!(text.contains("ARGUMENT BOUND REPAIR") && text.contains("/plan_progress/1"));
    assert!(text.contains("\"max_length\":200") && text.contains("round 399 of 400"));
    assert!(text.contains("not business failure"));
    assert!(text.chars().count() <= agent_contracts::MAX_TASK_PROGRESS_PROMPT_CHARS);
}

#[test]
fn related_source_pair_precedes_unrelated_spill_but_does_not_resurrect_stale_bytes() {
    let mut turn = TurnFrame::new("finish the implementation");
    let paths = [
        "schema.rs",
        "consumer.rs",
        "one.rs",
        "two.rs",
        "three.rs",
        "four.rs",
        "five.rs",
        "six.rs",
    ];
    for (index, path) in paths.iter().enumerate() {
        turn.push_tool_calls(vec![agent_contracts::ToolCall {
            id: format!("r-{index}"),
            name: "fs.read".into(),
            arguments: json!({"path":path}),
        }]);
        turn.push_tool_result(
            agent_contracts::ToolOutput {
                call_id: format!("r-{index}"),
                tool_name: "fs.read".into(),
                ok: true,
                summary: "fixture read".into(),
                model_content: format!("observed-source-body-{path}"),
                artifact_ref: None,
                metadata: json!({"path":path,"revision":"v1"}),
            },
            None,
            agent_contracts::ToolExecutionFacts::empty(),
        );
    }
    let progress = TaskProgressView {
        checked_files: paths.iter().map(|path| format!("{path}@v1")).collect(),
        related_sources: paths[..2]
            .iter()
            .map(|path| ResourceKey {
                path: (*path).into(),
                revision: Some("v1".into()),
            })
            .collect(),
        ..Default::default()
    };
    let empty = TurnFrame::new("work");
    let rows = rehydrated_protocol_bodies(&turn, &empty, Some(&progress), &[]);
    assert_eq!(rows[0].identity, "schema.rs@v1");
    assert_eq!(rows[1].identity, "consumer.rs@v1");
    assert_eq!(rows.len(), agent_contracts::MAX_PROTOCOL_BODY_ROWS);
    let mut stale = progress;
    stale.checked_files[0] = "schema.rs@v2".into();
    let rows = rehydrated_protocol_bodies(&turn, &empty, Some(&stale), &[]);
    assert!(!rows.iter().any(|row| row.identity == "schema.rs@v1"));
    assert!(rows.iter().any(|row| row.identity == "consumer.rs@v1"));
}
