use super::*;
use agent_contracts::ProjectMemoryView as View;
use std::fs;

async fn here(dir: &Path, session_name: &str) -> Workspace {
    session(&dir.join("project"), &dir.join("sessions"), session_name)
        .await
        .with_project_revision_history(true)
        .with_project_archive(true)
}

fn query(id: ContentDigest, cursor: Option<String>) -> ProjectMemoryQuery {
    ProjectMemoryQuery {
        query: id.to_string(),
        limit: 1,
        view: View::History,
        cursor,
    }
}

async fn publish(owner: &Workspace, row: &mut TaskNote, rev: u64) -> ContentDigest {
    row.revision = rev;
    row.text = if rev == 19 {
        "policy_marker_19 moonlight".into()
    } else {
        format!("policy_marker_{rev}")
    };
    row.evidence[0].call_id = format!("read-{rev}");
    owner.publish_project_note(row.clone()).await.unwrap()
}

async fn revisions(reader: &Workspace, id: ContentDigest) -> Vec<(u64, u64)> {
    let mut cursor = None;
    let mut out = Vec::new();
    loop {
        let result = reader
            .search_project_notes_page(query(id, cursor))
            .await
            .unwrap();
        assert_eq!(result.matches.len(), 1);
        let item = &result.matches[0];
        assert_eq!(item.history_indexed, Some(result.matching));
        assert_eq!(item.memory_id, id);
        assert_eq!(
            item.note.evidence[0].call_id,
            format!("read-{}", item.note.revision)
        );
        let expected = if item.note.revision == 19 {
            "policy_marker_19 moonlight".into()
        } else {
            format!("policy_marker_{}", item.note.revision)
        };
        assert_eq!(item.note.text, expected);
        out.push((item.note.revision, item.superseded_by_revision.unwrap()));
        assert!(out.len() <= 5);
        cursor = result.next_cursor_after(1);
        if cursor.is_none() {
            assert_eq!(out.len(), result.matching);
            break;
        }
    }
    out
}

fn catalog_dir(owner: &Workspace) -> std::path::PathBuf {
    owner.state_dir().parent().unwrap().join(DIR)
}

#[tokio::test]
async fn cold_publications_are_bounded_paged_and_never_ranked_across_sessions() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    for rev in [2, 5, 9, 19, 20, 23] {
        assert_eq!(publish(&owner, &mut row, rev).await, id);
    }
    // Replaying an identical publication cannot manufacture a predecessor.
    publish(&owner, &mut row, 23).await;
    drop(owner);
    let reader = here(temp.path(), "reader").await;
    assert_eq!(
        revisions(&reader, id).await,
        vec![(20, 23), (19, 20), (9, 19), (5, 9), (2, 5)]
    );
    assert_eq!(
        reader
            .search_project_notes("moonlight".into(), 1)
            .await
            .unwrap()
            .matching,
        0
    );
    let similar = reader
        .search_project_notes("policy_marker_19".into(), 4)
        .await
        .unwrap();
    assert!(similar.matches.iter().all(|hit| hit.note == row));
    let catalog = catalog_dir(&reader);
    let data = fs::read_to_string(catalog.join(CATALOG)).unwrap();
    assert!(data.contains("policy_marker_20") && !data.contains("policy_marker_19"));
    assert_eq!(
        fs::read_dir(&catalog)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|f| f.file_name().to_string_lossy().starts_with("history-"))
            .count(),
        2
    );
    let cursor = reader
        .search_project_notes_page(query(id, None))
        .await
        .unwrap()
        .next_cursor_after(1);
    let mut wrong = query(id, cursor.clone());
    wrong.view = View::Full;
    assert!(reader.search_project_notes_page(wrong).await.is_err());
    let off = here(temp.path(), "other").await.with_project_archive(false);
    assert!(
        off.search_project_notes_page(query(id, None))
            .await
            .is_err()
    );
    let current = off.search_project_notes(id.to_string(), 1).await.unwrap();
    assert!(current.matches[0].history_indexed.is_none());
    assert_eq!(current.matches[0].note, row);
    let owner = here(temp.path(), "owner").await;
    publish(&owner, &mut row, 24).await;
    assert!(
        reader
            .search_project_notes_page(query(id, cursor))
            .await
            .is_err()
    );
    assert_eq!(revisions(&reader, id).await.len(), 5);
}

#[tokio::test]
async fn cold_archive_rejects_corruption_without_blocking_withdrawal_or_reviving_an_old_head() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    for rev in [2, 3] {
        publish(&owner, &mut row, rev).await;
    }
    let dir = catalog_dir(&owner);
    let current = dir.join(CATALOG);
    let mut catalog: Catalog = serde_json::from_slice(&fs::read(&current).unwrap()).unwrap();
    let reference = catalog.entries[0].archive.unwrap();
    let target = dir.join(reference.filename(id));
    let saved = fs::read(&target).unwrap();
    let first = owner
        .search_project_notes_page(query(id, None))
        .await
        .unwrap();
    let older = query(id, first.next_cursor_after(1));
    fs::write(&target, b"{}").unwrap();
    assert!(
        owner
            .search_project_notes_page(older.clone())
            .await
            .is_err()
    );
    let mut next = row.clone();
    next.revision += 1;
    assert!(owner.publish_project_note(next).await.is_err());
    assert_eq!(
        owner
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note,
        row
    );

    // Even consistent file checksums do not authorize another task's publication.
    let mut data: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    data["rows"][0]["prior"]["note"]["task_id"] = serde_json::json!(TaskId::new());
    let bytes = encode(&data).unwrap();
    fs::write(&target, &bytes).unwrap();
    let mut stored = serde_json::to_value(reference).unwrap();
    stored["digest"] = serde_json::json!(ContentDigest::sha256_bytes(&bytes));
    catalog.entries[0].archive = Some(serde_json::from_value(stored).unwrap());
    catalog.digest = catalog.payload_digest().unwrap();
    fs::write(&current, encode(&catalog).unwrap()).unwrap();
    let refreshed = owner
        .search_project_notes_page(query(id, None))
        .await
        .unwrap();
    assert!(
        owner
            .search_project_notes_page(query(id, refreshed.next_cursor_after(1)))
            .await
            .is_err()
    );
    let withdrawn = owner
        .prepare_project_memory_write(
            write_context(&row),
            write_target(&owner, &row, ProjectMemoryWriteKind::Withdraw),
            None,
            3,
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
    assert!(owner.search_project_notes_page(older).await.is_err());
    assert!(
        owner
            .search_project_notes_page(query(id, None))
            .await
            .is_err()
    );
    assert!(owner.publish_project_note(row.clone()).await.is_err());
    publish(&owner, &mut row, 4).await;
    assert!(
        owner
            .search_project_notes_page(query(id, None))
            .await
            .is_err()
    );
    publish(&owner, &mut row, 5).await;
    assert_eq!(revisions(&owner, id).await, [(4, 5)]);
}

#[tokio::test]
async fn cold_rollover_rejects_cancel_and_commits_only_through_the_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let reader = here(temp.path(), "reader").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    for rev in [2, 3] {
        publish(&owner, &mut row, rev).await;
    }
    let dir = catalog_dir(&owner);
    let data = fs::read(dir.join(CATALOG)).unwrap();
    let catalog: Catalog = serde_json::from_slice(&data).unwrap();
    let prior_path = dir.join(catalog.entries[0].archive.unwrap().filename(id));
    let older = fs::read(&prior_path).unwrap();
    row.revision = 4;
    row.text = "policy_marker_4".into();
    row.evidence[0].call_id = "read-4".into();
    let make = |ctx, cancel| {
        owner.prepare_project_memory_write(
            ctx,
            write_target(&owner, &row, ProjectMemoryWriteKind::Publish),
            Some(row.clone()),
            4,
            cancel,
        )
    };
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        make(write_context(&row), token).await,
        Err(AgentError::Cancelled)
    ));
    let ctx = write_context(&row);
    let effect = make(ctx.clone(), CancellationToken::new()).await.unwrap().1;
    assert!(dir.join(archive::STAGE_NAME).exists());
    assert_eq!(revisions(&reader, id).await, [(2, 3), (1, 2)]);
    effect.rollback("cancelled").await.unwrap();
    assert!(!dir.join(STAGE).exists() && !dir.join(archive::STAGE_NAME).exists());
    assert_eq!(fs::read(dir.join(CATALOG)).unwrap(), data);
    assert_eq!(fs::read(&prior_path).unwrap(), older);
    assert!(matches!(
        owner.reconcile(&ctx).unwrap(),
        EffectReconciliation::NotApplied { .. }
    ));
    let ctx = write_context(&row);
    let effect = make(ctx.clone(), CancellationToken::new()).await.unwrap().1;
    assert!(matches!(
        effect.commit().await,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    ));
    assert_eq!(fs::read(prior_path).unwrap(), older);
    assert_eq!(revisions(&reader, id).await, [(3, 4), (2, 3), (1, 2)]);
    reader.publish_project_note(note()).await.unwrap();
    assert!(matches!(
        owner.reconcile(&ctx).unwrap(),
        EffectReconciliation::Applied { .. }
    ));
    assert!(matches!(
        reader.reconcile(&ctx).unwrap(),
        EffectReconciliation::Ambiguous { .. }
    ));
}

#[tokio::test]
async fn cold_retention_off_leaves_a_gap_not_a_fabricated_successor() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    for rev in [2, 3] {
        publish(&owner, &mut row, rev).await;
    }
    let off = owner.with_project_archive(false);
    publish(&off, &mut row, 4).await;
    let owner = off.with_project_archive(true);
    publish(&owner, &mut row, 5).await;
    assert_eq!(revisions(&owner, id).await, [(4, 5), (3, 4), (1, 2)]);
    let first = owner
        .search_project_notes_page(query(id, None))
        .await
        .unwrap();
    let third = owner
        .search_project_notes_page(query(id, first.next_cursor_after(1)))
        .await
        .unwrap();
    let gap = owner
        .search_project_notes_page(query(id, third.next_cursor_after(1)))
        .await
        .unwrap();
    assert_eq!(
        first.matches[0].change_to_successor.unwrap().cited_files,
        agent_contracts::PublishedFiles::Unknown
    );
    assert!(gap.matches[0].change_to_successor.is_none());
}

#[tokio::test]
async fn cold_orphan_never_serves_as_a_publication_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    for rev in [2, 3] {
        publish(&owner, &mut row, rev).await;
    }
    let dir = catalog_dir(&owner);
    let before = fs::read(dir.join(CATALOG)).unwrap();
    row.revision = 4;
    row.text = "policy_marker_4".into();
    row.evidence[0].call_id = "read-4".into();
    let ctx = write_context(&row);
    let change = owner
        .prepare_project_memory_write(
            ctx.clone(),
            write_target(&owner, &row, ProjectMemoryWriteKind::Publish),
            Some(row.clone()),
            4,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .1;
    assert!(matches!(
        change.commit().await,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    ));
    drop(owner);
    // Reconstruct a crash after syncing the alternate file but before
    // replacing the catalog, including the captured, uncommitted stage.
    fs::copy(dir.join(CATALOG), dir.join(STAGE)).unwrap();
    fs::write(dir.join(CATALOG), before).unwrap();
    let restored = here(temp.path(), "owner").await;
    assert!(matches!(
        restored.reconcile(&ctx).unwrap(),
        EffectReconciliation::NotApplied { .. }
    ));
    assert!(!dir.join(STAGE).exists());
    assert_eq!(revisions(&restored, id).await, [(2, 3), (1, 2)]);
    assert_eq!(
        restored
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .note
            .revision,
        3
    );
    // A subsequent distinct publication replaces the unreferenced slot.
    publish(&restored, &mut row, 5).await;
    assert_eq!(revisions(&restored, id).await, [(3, 5), (2, 3), (1, 2)]);
}

#[tokio::test]
async fn cold_destination_failure_never_replaces_the_shared_head() {
    let temp = tempfile::tempdir().unwrap();
    let owner = here(temp.path(), "owner").await;
    let mut row = note();
    let id = publish(&owner, &mut row, 1).await;
    publish(&owner, &mut row, 2).await;
    let dir = catalog_dir(&owner);
    let before = fs::read(dir.join(CATALOG)).unwrap();
    let blocked = dir.join(format!("history-{id}-0.json"));
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("keep"), b"unchanged").unwrap();
    row.revision = 3;
    let ctx = write_context(&row);
    let change = owner
        .prepare_project_memory_write(
            ctx.clone(),
            write_target(&owner, &row, ProjectMemoryWriteKind::Publish),
            Some(row),
            3,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .1;
    let staged: Catalog = serde_json::from_slice(&fs::read(dir.join(STAGE)).unwrap()).unwrap();
    assert_eq!(
        dir.join(staged.entries[0].archive.unwrap().filename(id)),
        blocked
    );
    assert!(dir.join(archive::STAGE_NAME).is_file());
    let receipt = change.commit().await;
    assert!(
        !matches!(receipt, EffectReceipt::Applied { .. }),
        "receipt {receipt:?} directory={} original present={} catalog_changed={}",
        blocked.is_dir(),
        blocked.join("keep").exists(),
        fs::read(dir.join(CATALOG)).unwrap() != before
    );
    assert_eq!(fs::read(dir.join(CATALOG)).unwrap(), before);
    assert_eq!(fs::read(blocked.join("keep")).unwrap(), b"unchanged");
    assert!(matches!(
        owner.reconcile(&ctx).unwrap(),
        EffectReconciliation::NotApplied { .. }
    ));
    assert_eq!(revisions(&owner, id).await, [(1, 2)]);
}

#[tokio::test]
async fn cold_revision_comparison_separates_file_versions_from_changed_claims() {
    use agent_contracts::PublishedFiles;
    let temp = tempfile::tempdir().unwrap();
    let reader = here(temp.path(), "other").await;
    let author = here(temp.path(), "owner").await;
    let mut row = note();
    let bind = |task: &mut TaskNote, bytes: &[u8]| {
        let version = Some(ContentDigest::sha256_bytes(bytes).to_string());
        let e = &mut task.evidence[0];
        e.resources = vec![agent_contracts::ResourceKey {
            path: "rule.rs".into(),
            revision: version.clone(),
        }];
        e.observed_body = Some(agent_contracts::FileBodyWindow {
            path: "rule.rs".into(),
            revision: version,
            complete: true,
            covers_file: true,
            start_line: Some(1),
            end_line: Some(5),
        });
        e.call_id = task.revision.to_string();
    };
    bind(&mut row, b"first");
    let id = author.publish_project_note(row.clone()).await.unwrap();
    row.text = "same files, revised claim".into();
    row.revision = 2;
    bind(&mut row, b"first");
    author.publish_project_note(row.clone()).await.unwrap();
    row.revision = 3;
    bind(&mut row, b"second");
    author.publish_project_note(row).await.unwrap();
    let latest = reader
        .search_project_notes_page(query(id, None))
        .await
        .unwrap();
    let d = latest.matches[0].change_to_successor.unwrap();
    assert!(!d.claim_changed && !d.kind_changed && d.cited_files == PublishedFiles::Changed);
    let older = reader
        .search_project_notes_page(query(id, latest.next_cursor_after(1)))
        .await
        .unwrap();
    let d = older.matches[0].change_to_successor.unwrap();
    assert!(d.claim_changed && !d.kind_changed && d.cited_files == PublishedFiles::Same);
    assert!(
        reader
            .search_project_notes(id.to_string(), 1)
            .await
            .unwrap()
            .matches[0]
            .change_to_successor
            .is_none()
    );
}
