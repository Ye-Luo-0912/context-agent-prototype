use super::*;
mod cold;
use agent_contracts::{
    ArgumentDigest, CancellationToken, EffectDurability, EffectId, EffectReceipt, EffectReconciler,
    EffectReconciliation, OperationEffectContext, OperationId, PROJECT_MEMORY_TOOL,
    ProjectMemoryWrite, ProjectMemoryWriteKind, RunId, TaskId, TaskNoteEvidence, TaskNoteKind,
    ToolOperationIdentity, TurnId,
};
use std::{io::Write, path::Path};

async fn session(root: &Path, store: &Path, name: &str) -> Workspace {
    std::fs::create_dir_all(root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let key = ContentDigest::sha256_bytes(root.as_os_str().as_encoded_bytes());
    let state = store.join(key.to_string()).join(name);
    std::fs::create_dir_all(&state).unwrap();
    Workspace::open_with_state_dir(root, state)
        .await
        .unwrap()
        .with_named_project_memory(name)
        .unwrap()
}

fn note() -> TaskNote {
    TaskNote {
        task_id: TaskId::new(),
        id: "finding".into(),
        revision: 1,
        kind: TaskNoteKind::Finding,
        text: "One shared finding".into(),
        directive_revision: 0,
        basis: None,
        evidence: vec![TaskNoteEvidence {
            run_id: RunId::new(),
            turn_id: TurnId::new(),
            call_id: "read".into(),
            tool: "fs.read".into(),
            ok: true,
            failure: None,
            summary: "source".into(),
            output_digest: ContentDigest::sha256_bytes(b"source"),
            artifact_ref: None,
            resources: Vec::new(),
            absent_path: None,
            observed_body: None,
            verification: None,
        }],
    }
}

#[tokio::test]
async fn exact_guide_discovery_is_directive_only_and_never_selects_between_namesakes() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let writer = session(&project, &home, "writer").await;
    let reader = session(&project, &home, "reader").await;
    let question = "Inspect `ParcelCode`.".to_owned();
    let mut guide = note();
    guide.text = "Selected references to `ParcelCode`.".into();
    let mut ranges = vec![];
    let example = guide.evidence.remove(0);
    for path in ["a.rs", "b.rs"] {
        let mut evidence = example.clone();
        evidence.call_id = path.into();
        let revision = Some(ContentDigest::sha256_bytes(path.as_bytes()).to_string());
        evidence.resources = vec![agent_contracts::ResourceKey {
            path: path.into(),
            revision: revision.clone(),
        }];
        evidence.observed_body = Some(agent_contracts::FileBodyWindow {
            path: path.into(),
            revision,
            start_line: Some(1),
            end_line: Some(2),
            complete: true,
            covers_file: true,
        });
        guide.evidence.push(evidence);
        ranges.push(agent_contracts::GuideRange {
            path: path.into(),
            start_line: 1,
            end_line: 1,
        });
    }
    guide.basis = Some(agent_contracts::TaskNoteBasis {
        scope: agent_contracts::TaskNoteScope::Sources,
        plan: Some(Box::new(agent_contracts::TaskNotePlan::Guide { ranges })),
        directive_id: None,
        directive_digest: None,
    });
    let id = writer.publish_project_note(guide.clone()).await.unwrap();
    let found = reader
        .discover_project_directive(question.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.record.memory_id, id);
    assert_eq!(found.record.matching_observation_terms, ["ParcelCode"]);
    assert_eq!(found.guide_files, Some(2));
    assert!(found.guide_revision.is_some());
    assert!(
        reader
            .discover_project_match(vec![question.clone()])
            .await
            .unwrap()
            .is_none()
    );
    for unrelated in [
        "Inspect ParcelCode.",
        "`parcelcode`",
        "`ParcelCode` or `Anything`",
        "`ParcelCode.rs`",
    ] {
        assert!(
            reader
                .discover_project_directive(unrelated.into())
                .await
                .unwrap()
                .is_none()
        );
    }
    guide.id = "alternate".into();
    writer.publish_project_note(guide).await.unwrap();
    assert!(
        reader
            .discover_project_directive(question)
            .await
            .unwrap()
            .is_none()
    );
    let mut ordinary = note();
    ordinary.text = "A comment about `SomeName`.".into();
    writer.publish_project_note(ordinary).await.unwrap();
    assert!(
        reader
            .discover_project_directive("Inspect `SomeName`.".into())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn revision_binds_approved_content_and_compares_the_full_base_under_lock() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let owner = session(&project, &home, "owner")
        .await
        .with_project_revision_history(true)
        .with_project_revision(true);
    let reader = session(&project, &home, "reader").await;
    let first = note();
    let id = owner.publish_project_note(first.clone()).await.unwrap();
    let mut next = first.clone();
    next.revision = 2;
    next.text = "A revision".into();
    next.basis = Some(agent_contracts::TaskNoteBasis {
        scope: agent_contracts::TaskNoteScope::Sources,
        plan: None,
        directive_id: None,
        directive_digest: None,
    });
    let mut context = write_context(&next);
    context.identity.argument_digest = ArgumentDigest::from_json(&serde_json::json!({
        "op":"revise","id":first.id,"expected_revision":1,"text":next.text,"evidence_paths":["rule.txt"]
    }));
    let ev = &mut next.evidence[0];
    ev.run_id = context.identity.run_id;
    ev.turn_id = context.identity.turn_id;
    let revision = Some(ContentDigest::sha256_bytes(b"rule").to_string());
    ev.resources.push(agent_contracts::ResourceKey {
        path: "rule.txt".into(),
        revision: revision.clone(),
    });
    ev.observed_body = Some(agent_contracts::FileBodyWindow {
        path: "rule.txt".into(),
        revision,
        start_line: None,
        end_line: None,
        covers_file: true,
        complete: true,
    });
    let prepare = |base, successor| {
        owner.prepare_project_revision(
            context.clone(),
            write_target(&owner, &next, ProjectMemoryWriteKind::Revise),
            base,
            successor,
            CancellationToken::new(),
        )
    };
    let mut altered = first.clone();
    altered.evidence[0].summary = "different input".into();
    assert!(prepare(altered, next.clone()).await.is_err());
    let mut unapproved = next.clone();
    unapproved.text = "different claim".into();
    assert!(prepare(first.clone(), unapproved).await.is_err());
    let mut partial = next.clone();
    partial.evidence[0].observed_body.as_mut().unwrap().complete = false;
    assert!(prepare(first.clone(), partial).await.is_err());
    let (_, pending) = prepare(first.clone(), next.clone()).await.unwrap();
    assert!(prepare(first.clone(), next.clone()).await.is_err());
    pending.rollback("cancel revision").await.unwrap();
    assert_eq!(
        reader
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        first
    );
    assert!(
        owner
            .committed_project_revisions(first.task_id)
            .await
            .unwrap()
            .is_empty()
    );
    let (same_id, approved) = prepare(first.clone(), next.clone()).await.unwrap();
    assert_eq!(id, same_id);
    assert!(matches!(
        approved.commit().await,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    ));
    assert!(prepare(first.clone(), next.clone()).await.is_err());
    assert_eq!(
        reader
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        next
    );
    assert_eq!(
        owner
            .committed_project_revisions(first.task_id)
            .await
            .unwrap(),
        vec![(context, first, next)]
    );
}

#[tokio::test]
async fn busy_or_interrupted_publication_preserves_the_last_readable_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let first = session(&project, &home, "first").await;
    let second = session(&project, &home, "second").await;
    let original = note();
    let original_id = first.publish_project_note(original.clone()).await.unwrap();
    let scope = first.project_memory_scope().unwrap();
    let directory = scope.directory.open_child_dir(OsStr::new(DIR)).unwrap();
    let lock = directory
        .open_or_create_regular_file(OsStr::new(LOCK))
        .unwrap();
    lock.try_lock().unwrap();
    let mut abandoned = directory.create_new_file(OsStr::new(STAGE)).unwrap();
    abandoned.write_all(b"partial catalog").unwrap();
    drop(abandoned);
    let second_note = note();
    assert!(
        second
            .publish_project_note(second_note.clone())
            .await
            .is_err()
    );
    let old = second
        .search_project_notes("shared finding".into(), 4)
        .await
        .unwrap();
    assert_eq!(old.matching, 1);
    assert_eq!(old.matches[0].memory_id, original_id);
    drop(lock);

    second.publish_project_note(second_note).await.unwrap();
    assert_eq!(
        first
            .search_project_notes("shared finding".into(), 4)
            .await
            .unwrap()
            .matching,
        2
    );
    let mut update = original.clone();
    update.revision = 2;
    update.text = "Revised shared finding".into();
    assert_eq!(
        first.publish_project_note(update).await.unwrap(),
        original_id
    );
    assert!(first.publish_project_note(original).await.is_err());
    let views = second
        .search_project_notes(original_id.to_string(), 1)
        .await
        .unwrap();
    assert_eq!(views.matching, 1);
    assert_eq!(views.matches[0].note.revision, 2);
}

#[tokio::test]
async fn a_catalog_copied_to_another_project_fails_identity_validation() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("sessions");
    let same_name = "diagnosis";
    let first = session(&temp.path().join("p1"), &home, same_name).await;
    let second = session(&temp.path().join("p2"), &home, same_name).await;
    let id = first.publish_project_note(note()).await.unwrap();
    let source = first.state_dir().parent().unwrap().join(DIR).join(CATALOG);
    let foreign = second.state_dir().parent().unwrap().join(DIR);
    std::fs::create_dir(&foreign).unwrap();
    std::fs::copy(source, foreign.join(CATALOG)).unwrap();
    let error = second
        .search_project_notes(id.to_string(), 1)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, AgentError::Storage(message) if message.contains("integrity")));
}

#[tokio::test]
async fn project_memory_id_lookup_ignores_newer_text_mentions() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = session(
        &temp.path().join("project"),
        &temp.path().join("sessions"),
        "work",
    )
    .await;
    let target = workspace.publish_project_note(note()).await.unwrap();
    let absent = ContentDigest::sha256_bytes(b"no published entry at this ID");
    let mut mention = note();
    mention.text = format!("References {target} and {absent}");
    let unrelated = workspace.publish_project_note(mention).await.unwrap();
    assert_ne!(unrelated, target);

    let exact = workspace
        .search_project_notes(target.to_string(), 1)
        .await
        .unwrap();
    assert_eq!(
        exact.matching, 1,
        "a reference is not a second publication at the same ID"
    );
    assert_eq!(exact.matches[0].memory_id, target);
    let missing = workspace
        .search_project_notes(absent.to_string(), 1)
        .await
        .unwrap();
    assert_eq!(missing.matching, 0);
}

#[tokio::test]
async fn continuation_resumes_after_the_rows_shown_and_expires_with_its_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("sessions");
    let project = temp.path().join("project");
    let publisher = session(&project, &home, "first").await;
    let reader = session(&project, &home, "second").await;
    let other = session(&temp.path().join("other"), &home, "first").await;
    let mut newest_first = Vec::new();
    for _ in 0..5 {
        let note = note();
        other.publish_project_note(note.clone()).await.unwrap();
        newest_first.push(publisher.publish_project_note(note).await.unwrap());
    }
    newest_first.reverse();
    let ids = |page: &ProjectMemoryCandidates| {
        page.matches
            .iter()
            .map(|hit| hit.memory_id)
            .collect::<Vec<_>>()
    };
    let first = reader
        .search_project_notes("shared finding".into(), 4)
        .await
        .unwrap();
    assert_eq!(first.matching, 5);
    assert_eq!(ids(&first), newest_first[..4]);
    let query = ProjectMemoryQuery {
        query: "  SHARED FINDING  ".into(),
        limit: 4,
        cursor: first.next_cursor_after(2),
        view: Default::default(),
    };
    assert!(query.cursor.is_some());
    let rest = reader
        .search_project_notes_page(query.clone())
        .await
        .unwrap();
    assert_eq!(ids(&rest), newest_first[2..]);
    assert_eq!(rest.next_cursor_after(rest.matches.len()), None);

    let stale = |result| {
        matches!(
            result,
            Err(AgentError::InvalidRequest(message)) if message.contains("restart without cursor")
        )
    };
    assert!(stale(other.search_project_notes_page(query.clone()).await));
    assert!(stale(
        reader
            .search_project_notes_page(ProjectMemoryQuery {
                query: "finding".into(),
                ..query.clone()
            })
            .await
    ));

    let invalid_offset = format!(
        "{}:127",
        query.cursor.as_deref().unwrap().rsplit_once(':').unwrap().0
    );
    assert!(matches!(
        reader.search_project_notes_page(ProjectMemoryQuery {
            cursor: Some(invalid_offset),
            ..query.clone()
        }).await,
        Err(AgentError::InvalidRequest(message)) if message == "invalid project memory cursor"
    ));

    publisher.publish_project_note(note()).await.unwrap();
    assert!(stale(reader.search_project_notes_page(query).await));
}

fn write_context(note: &TaskNote) -> OperationEffectContext {
    OperationEffectContext {
        identity: ToolOperationIdentity {
            run_id: RunId::new(),
            task_id: Some(note.task_id),
            turn_id: TurnId::new(),
            scope_id: None,
            operation_id: OperationId::new(),
            generation: 1,
            call_id: "memory-write".into(),
            tool_name: PROJECT_MEMORY_TOOL.into(),
            argument_digest: ArgumentDigest::from_json(
                &serde_json::json!({"id":note.id,"revision":note.revision}),
            ),
        },
        effect_id: EffectId::new(),
    }
}

fn write_target(
    workspace: &Workspace,
    note: &TaskNote,
    kind: ProjectMemoryWriteKind,
) -> ProjectMemoryWrite {
    ProjectMemoryWrite {
        project: workspace.project_memory_project().unwrap(),
        kind,
        note_id: note.id.clone(),
        note_revision: note.revision,
    }
}

#[tokio::test]
async fn revision_history_is_bounded_to_one_published_predecessor_and_atomic() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let owner = session(&project, &home, "owner").await;
    let first = note();
    let id = owner.publish_project_note(first.clone()).await.unwrap();
    let owner = owner.with_project_revision_history(true);
    let reader = session(&project, &home, "reader").await;
    let earlier = || ProjectMemoryQuery {
        query: id.to_string(),
        view: agent_contracts::ProjectMemoryView::Previous,
        limit: 1,
        cursor: None,
    };
    assert!(reader.search_project_notes_page(earlier()).await.is_err());
    assert_eq!(
        reader
            .search_project_notes("shared".into(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        first
    );
    let mut second = first.clone();
    second.revision = 3;
    second.text = "a new recommendation".into();
    second.evidence[0].call_id = "fresh-read".into();
    let staged = owner
        .prepare_project_memory_write(
            write_context(&second),
            write_target(&owner, &second, ProjectMemoryWriteKind::Publish),
            Some(second.clone()),
            3,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .1;
    assert_eq!(
        reader
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        first
    );
    staged.rollback("abandoned before commit").await.unwrap();
    assert!(reader.search_project_notes_page(earlier()).await.is_err());
    assert_eq!(
        owner.publish_project_note(second.clone()).await.unwrap(),
        id
    );
    assert_eq!(
        owner.publish_project_note(second.clone()).await.unwrap(),
        id
    );
    let prior = reader.search_project_notes_page(earlier()).await.unwrap();
    assert_eq!(prior.matches[0].note, first);
    assert_eq!(prior.matches[0].superseded_by_revision, Some(3));
    let active = reader
        .search_project_notes(id.to_string(), 1)
        .await
        .unwrap();
    assert_eq!(active.matches[0].note, second);
    assert_eq!(active.matches[0].replaces_revision, Some(1));
    // "finding" is the live note ID in both versions. Only "shared"
    // discriminates the predecessor text from the new head.
    assert_eq!(
        reader
            .search_project_notes("shared finding".into(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        second
    );
    assert!(
        reader
            .search_project_notes("shared".into(), 1)
            .await
            .unwrap()
            .matches
            .is_empty()
    );
    assert!(owner.publish_project_note(first.clone()).await.is_err());
    let mut third = second.clone();
    third.revision = 4;
    third.text = "next version".into();
    owner.publish_project_note(third.clone()).await.unwrap();
    let reopened = session(&project, &home, "other").await;
    let prior = reopened.search_project_notes_page(earlier()).await.unwrap();
    assert_eq!(prior.matches[0].note, second);
    assert_eq!(prior.matches[0].superseded_by_revision, Some(4));
    let withdrawn = owner
        .prepare_project_memory_write(
            write_context(&third),
            write_target(&owner, &third, ProjectMemoryWriteKind::Withdraw),
            None,
            4,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .1;
    assert!(matches!(
        withdrawn.commit().await,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    ));
    assert!(
        reader
            .search_project_notes_page(earlier())
            .await
            .unwrap()
            .matches
            .is_empty()
    );
    assert!(
        reader
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches
            .is_empty()
    );
    assert!(owner.publish_project_note(third.clone()).await.is_err());
    third.revision = 5;
    owner.publish_project_note(third).await.unwrap();
    assert!(reader.search_project_notes_page(earlier()).await.is_err());
}

#[tokio::test]
async fn wrong_identity_inside_history_is_rejected_even_with_an_updated_checksum() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let owner = session(&project, &home, "owner")
        .await
        .with_project_revision_history(true);
    let mut item = note();
    let id = owner.publish_project_note(item.clone()).await.unwrap();
    item.revision = 2;
    owner.publish_project_note(item).await.unwrap();
    let file = owner.state_dir().parent().unwrap().join(DIR).join(CATALOG);
    let mut catalog: Catalog = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    catalog.entries[0].previous.as_mut().unwrap().note.task_id = TaskId::new();
    catalog.digest = catalog.payload_digest().unwrap();
    std::fs::write(file, encode(&catalog).unwrap()).unwrap();
    assert!(owner.search_project_notes(id.to_string(), 1).await.is_err());
}

#[tokio::test]
async fn legacy_catalog_migrates_without_losing_the_revision_floor() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let owner = session(&project, &home, "owner").await;
    let scope = owner.project_memory_scope().unwrap();
    let mut latest = note();
    let earlier = latest.clone();
    latest.revision = 2;
    let entry = Publication {
        session: "owner".into(),
        note: latest.clone(),
        previous: None,
        archive: None,
        revision_receipt: None,
        publisher_directive_revision: None,
    };
    let id = scope.entry_id(&entry);
    let entries = vec![entry];
    let legacy = serde_json::json!({
        "version": LEGACY_VERSION,
        "project": scope.project,
        "digest": ContentDigest::sha256_bytes(&encode(&entries).unwrap()),
        "entries": entries,
    });
    let project_dir = owner.state_dir().parent().unwrap().join(DIR);
    std::fs::create_dir(&project_dir).unwrap();
    std::fs::write(project_dir.join(CATALOG), encode(&legacy).unwrap()).unwrap();
    assert_eq!(
        owner
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note
            .revision,
        2
    );
    owner.publish_project_note(note()).await.unwrap();
    assert_eq!(
        owner
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matching,
        1
    );
    assert!(owner.publish_project_note(earlier).await.is_err());
    let withdrawn = owner
        .prepare_project_memory_write(
            write_context(&latest),
            write_target(&owner, &latest, ProjectMemoryWriteKind::Withdraw),
            None,
            0,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .1;
    assert!(matches!(
        withdrawn.commit().await,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    ));
    drop(owner);
    let owner = session(&project, &home, "owner").await;
    assert!(owner.publish_project_note(latest.clone()).await.is_err());
    latest.revision = 3;
    assert_eq!(
        owner.publish_project_note(latest.clone()).await.unwrap(),
        id
    );
    let hit = owner.search_project_notes(id.to_string(), 1).await.unwrap();
    assert_eq!(hit.matches[0].note.revision, 3);
    assert_eq!(hit.matches[0].replaces_revision, Some(2));
}

#[tokio::test]
async fn v2_evicted_identity_still_fences_older_revisions_after_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = session(
        &temp.path().join("project"),
        &temp.path().join("sessions"),
        "owner",
    )
    .await;
    let scope = workspace.project_memory_scope().unwrap();
    let original = note();
    let id = scope.note_id("owner", original.task_id, &original.id);
    let mut version_two = Catalog {
        version: EVICTING_VERSION,
        project: scope.project,
        digest: ContentDigest::sha256_bytes(b""),
        entries: Vec::new(),
        heads: BTreeMap::from([(
            id,
            RevisionHead {
                revision: 2,
                note_digest: ContentDigest::sha256_bytes(b"evicted revision"),
                withdrawn: false,
                replaces_revision: Some(1),
            },
        )]),
        last_write: None,
    };
    version_two.digest = version_two.payload_digest().unwrap();
    let catalog = workspace.state_dir().parent().unwrap().join(DIR);
    std::fs::create_dir(&catalog).unwrap();
    std::fs::write(catalog.join(CATALOG), encode(&version_two).unwrap()).unwrap();
    assert_eq!(
        workspace
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matching,
        0
    );
    workspace.publish_project_note(note()).await.unwrap();
    let dir = scope.directory.open_child_dir(OsStr::new(DIR)).unwrap();
    assert_eq!(
        scope.read_catalog(&dir).unwrap().unwrap().catalog.version,
        VERSION
    );
    assert!(workspace.publish_project_note(original).await.is_err());
}

#[tokio::test]
async fn hot_catalog_cache_rejects_changed_bytes_at_the_same_size_and_mtime() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = session(
        &temp.path().join("project"),
        &temp.path().join("sessions"),
        "owner",
    )
    .await;
    let id = workspace.publish_project_note(note()).await.unwrap();
    assert_eq!(
        workspace
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matching,
        1
    );
    let path = workspace
        .state_dir()
        .parent()
        .unwrap()
        .join(DIR)
        .join(CATALOG);
    let original = std::fs::read_to_string(&path).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let corrupt = original.replace("One shared finding", "Two shared finding");
    assert_ne!(corrupt, original);
    assert_eq!(corrupt.len(), original.len());
    std::fs::write(&path, corrupt).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert!(matches!(
        workspace.search_project_notes(id.to_string(), 1).await,
        Err(AgentError::Storage(_))
    ));
}

#[tokio::test]
async fn revision_bound_index_reuses_parsing_with_cross_session_invalidation() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let owner = session(&project, &home, "owner").await;
    let reader = session(&project, &home, "reader").await;
    let mut entry = note();
    entry.text = "解析器拒绝重复订单，报表按服务汇总。".into();
    entry.evidence[0].summary = "DuplicateOrderError in src/order_parser.rs".into();
    let id = owner.publish_project_note(entry.clone()).await.unwrap();
    assert!(
        reader
            .has_related_project_notes("修复解析器拒绝重复订单的行为".into())
            .await
            .unwrap()
    );
    assert!(
        !reader
            .has_related_project_notes("用户登录黑名单".into())
            .await
            .unwrap()
    );
    let scope = reader.project_memory_scope().unwrap();
    for query in [
        "收到重复订单时应该怎么办",
        "订单 DuplicateOrderError",
        "src/order_parser.rs",
        "DuplicateOrderError",
    ] {
        let results = reader.search_project_notes(query.into(), 3).await.unwrap();
        assert_eq!(results.matches[0].memory_id, id, "{query}");
    }
    assert_eq!(
        reader
            .search_project_notes("用户登录黑名单".into(), 3)
            .await
            .unwrap()
            .matching,
        0
    );
    let first = scope.cached.lock().unwrap().clone().unwrap();
    assert!(first.ranking.get().is_some());
    reader
        .search_project_notes("重复订单".into(), 3)
        .await
        .unwrap();
    assert!(Arc::ptr_eq(
        &first,
        scope.cached.lock().unwrap().as_ref().unwrap()
    ));

    entry.revision += 1;
    entry.text = "过期请求会被拒绝。".into();
    owner.publish_project_note(entry).await.unwrap();
    assert_eq!(
        reader
            .search_project_notes("重复订单".into(), 3)
            .await
            .unwrap()
            .matching,
        0
    );
    assert!(!Arc::ptr_eq(
        &first,
        scope.cached.lock().unwrap().as_ref().unwrap()
    ));
}

#[tokio::test]
async fn long_project_memory_keeps_older_findings_after_cross_session_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("sessions");
    let left = session(&root, &home, "left").await;
    let right = session(&root, &home, "right").await;
    let reader = session(&root, &home, "reader").await;
    let mut original = note();
    original.text = "重复订单诊断 oldest-order-evidence".into();
    let id = left.publish_project_note(original.clone()).await.unwrap();
    let catalog = left.state_dir().parent().unwrap().join(DIR).join(CATALOG);
    let write_start = std::time::Instant::now();
    for index in 1..160 {
        let mut next = note();
        next.text = format!("重复订单诊断 {index}");
        let publisher = if index % 2 == 0 { &left } else { &right };
        publisher.publish_project_note(next).await.unwrap();
    }
    let writes_ms = write_start.elapsed().as_secs_f64() * 1_000.0;
    let catalog_bytes = std::fs::metadata(catalog).unwrap().len();
    let cold_start = std::time::Instant::now();
    let page = reader
        .search_project_notes("重复订单".into(), 4)
        .await
        .unwrap();
    let cold_ms = cold_start.elapsed().as_secs_f64() * 1_000.0;
    let mut hot_ms = Vec::new();
    for _ in 0..40 {
        let started = std::time::Instant::now();
        let repeated = reader
            .search_project_notes("重复订单".into(), 4)
            .await
            .unwrap();
        assert_eq!(repeated.matching, page.matching);
        hot_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
    }
    hot_ms.sort_by(f64::total_cmp);
    let exact = reader
        .search_project_notes(id.to_string(), 1)
        .await
        .unwrap();
    eprintln!(
        "project memory: {} searchable of 160, {} oldest exact matches, {} catalog bytes, +         159 alternating writes {:.2}ms, cold {:.3}ms, warm median {:.3}ms, p95 {:.3}ms",
        page.matching, exact.matching, catalog_bytes, writes_ms, cold_ms, hot_ms[20], hot_ms[37]
    );
    assert_eq!(page.matching, 160);
    assert_eq!(exact.matches[0].note, original);
    let older = reader
        .search_project_notes("oldest-order-evidence".into(), 1)
        .await
        .unwrap();
    assert_eq!(older.matches[0].memory_id, id);

    let mut cursor_page = ProjectMemoryQuery {
        query: "重复订单".into(),
        limit: 4,
        cursor: None,
        view: Default::default(),
    };
    let mut all_ids = std::collections::HashSet::new();
    loop {
        let page = reader
            .search_project_notes_page(cursor_page.clone())
            .await
            .unwrap();
        for hit in &page.matches {
            assert!(all_ids.insert(hit.memory_id));
        }
        let Some(next) = page.next_cursor_after(page.matches.len()) else {
            break;
        };
        cursor_page.cursor = Some(next);
    }
    assert_eq!(all_ids.len(), 160);

    let cursor = page.next_cursor_after(4).unwrap();
    original.revision = 2;
    original.text = "Updated finding that replaced the old diagnosis".into();
    left.publish_project_note(original.clone()).await.unwrap();
    let replacement = reader
        .search_project_notes(id.to_string(), 1)
        .await
        .unwrap();
    assert_eq!(replacement.matches[0].note, original);
    assert_eq!(replacement.matches[0].replaces_revision, Some(1));
    assert!(
        reader
            .search_project_notes_page(ProjectMemoryQuery {
                query: "重复订单".into(),
                limit: 4,
                cursor: Some(cursor),
                view: Default::default(),
            })
            .await
            .is_err()
    );
}

#[tokio::test]
async fn exact_path_and_mixed_language_query_distinguish_same_named_sources() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    let home = temp.path().join("sessions");
    let billing = session(&project, &home, "billing").await;
    let shipping = session(&project, &home, "shipping").await;
    let mut billing_note = note();
    billing_note.text = "重复订单会被去重".into();
    billing_note.evidence[0]
        .resources
        .push(agent_contracts::ResourceKey {
            path: "billing/parse.rs".into(),
            revision: Some("billing-revision".into()),
        });
    let wanted = billing.publish_project_note(billing_note).await.unwrap();
    let mut shipping_note = note();
    shipping_note.text = "重复运单会被合并".into();
    shipping_note.evidence[0]
        .resources
        .push(agent_contracts::ResourceKey {
            path: "shipping/parse.rs".into(),
            revision: Some("shipping-revision".into()),
        });
    shipping.publish_project_note(shipping_note).await.unwrap();
    let page = shipping
        .search_project_notes("核对 billing/parse.rs 的重复订单".into(), 4)
        .await
        .unwrap();
    assert_eq!(page.matches[0].memory_id, wanted);
    assert_eq!(
        shipping
            .search_project_notes("unrelated-bluetooth-volume".into(), 4)
            .await
            .unwrap()
            .matching,
        0
    );
}

const CRASH_ROOT: &str = "TB268_PROJECT_MEMORY_CRASH_FIXTURE_ROOT";
const CRASH_POINT: &str = "TB268_PROJECT_MEMORY_CRASH_FIXTURE_POINT";

#[tokio::test]
#[ignore = "child fixture, launched by the crash recovery test"]
async fn project_memory_crash_child() {
    let root = std::path::PathBuf::from(std::env::var_os(CRASH_ROOT).unwrap());
    let owner = session(&root.join("project"), &root.join("sessions"), "owner").await;
    let entry = note();
    let context = write_context(&entry);
    let (id, effect) = owner
        .prepare_project_memory_write(
            context.clone(),
            write_target(&owner, &entry, ProjectMemoryWriteKind::Publish),
            Some(entry),
            0,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let effect = if std::env::var(CRASH_POINT).unwrap() == "after_replace" {
        assert!(matches!(
            effect.commit().await,
            EffectReceipt::Applied {
                durability: EffectDurability::Durable,
                ..
            }
        ));
        None
    } else {
        Some(effect)
    };
    let marker = root.join("ready");
    let staged = root.join("ready.stage");
    std::fs::write(&staged, encode(&(id, context)).unwrap()).unwrap();
    std::fs::rename(staged, marker).unwrap();
    std::future::pending::<()>().await;
    drop(effect);
}

#[tokio::test]
async fn crashed_project_writer_recovers_before_and_after_catalog_replacement() {
    for point in ["after_stage", "after_replace"] {
        let dir = tempfile::tempdir().unwrap();
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "project_memory::tests::project_memory_crash_child",
                "--nocapture",
            ])
            .env(CRASH_ROOT, dir.path())
            .env(CRASH_POINT, point)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let ready = dir.path().join("ready");
        let (id, context): (ContentDigest, OperationEffectContext) =
            tokio::time::timeout(std::time::Duration::from_secs(12), async {
                loop {
                    match std::fs::read(&ready) {
                        Ok(bytes) => break serde_json::from_slice(&bytes).unwrap(),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            assert!(
                                child.try_wait().unwrap().is_none(),
                                "child exited before {point}"
                            );
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        }
                        Err(error) => panic!("read crash marker: {error}"),
                    }
                }
            })
            .await
            .unwrap();
        let project = dir.path().join("project");
        let sessions = dir.path().join("sessions");
        let sibling = session(&project, &sessions, "sibling").await;
        if point == "after_stage" {
            assert_eq!(
                sibling
                    .search_project_notes(id.to_string(), 1)
                    .await
                    .unwrap()
                    .matching,
                0
            );
            assert!(sibling.publish_project_note(note()).await.is_err());
        }
        child.kill().await.unwrap();
        let owner = session(&project, &sessions, "owner").await;
        if point == "after_stage" {
            assert!(matches!(
                owner.reconcile(&context).unwrap(),
                EffectReconciliation::NotApplied { .. }
            ));
            assert!(
                !owner
                    .state_dir()
                    .parent()
                    .unwrap()
                    .join(DIR)
                    .join(STAGE)
                    .exists()
            );
        } else {
            // Replace the catalog anchor before the original session reads
            // the lost acknowledgement.
            sibling.publish_project_note(note()).await.unwrap();
            assert!(matches!(
                owner.reconcile(&context).unwrap(),
                EffectReconciliation::Applied {
                    durability: EffectDurability::Durable,
                    ..
                }
            ));
            assert!(matches!(
                sibling.reconcile(&context).unwrap(),
                EffectReconciliation::Ambiguous { .. }
            ));
            assert_eq!(
                owner
                    .search_project_notes(id.to_string(), 1)
                    .await
                    .unwrap()
                    .matching,
                1
            );
        }
    }
}
