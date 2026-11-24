use super::*;

fn record(directory: &Path, owner_pid: u32, owner_identity: String) -> Reservation {
    Reservation {
        directory: directory.to_path_buf(),
        name: format!("verification-{}", RunId::new().0.simple()),
        record: Record {
            version: 1,
            owner_pid,
            owner_identity,
            parent: directory.join("no-longer-mounted"),
            parent_identity: Identity {
                device: 1,
                inode: 1,
            },
            binding: None,
            delivery_candidate: None,
        },
    }
}

#[test]
fn recovery_preserves_a_live_owner_and_reclaims_an_empty_dead_reservation() {
    let state = tempfile::tempdir().unwrap();
    let directory = directory_path(state.path());
    fs::create_dir_all(&directory).unwrap();
    let owner = capture_process_identity(std::process::id()).unwrap();
    let live = record(&directory, owner.pid, owner.identity_token);
    live.publish(false).unwrap();
    live.create_scratch().unwrap();

    let dead = record(&directory, owner.pid, "previous-test-boot:1".into());
    dead.publish(false).unwrap();
    dead.create_scratch().unwrap();
    assert_eq!(
        reconcile(
            state.path(),
            Instant::now() + std::time::Duration::from_secs(2),
            false
        )
        .unwrap(),
        1
    );
    assert!(live.path().exists() && live.scratch().exists());
    assert!(!dead.path().exists() && !dead.scratch().exists());
}

#[test]
fn a_replaced_scratch_directory_keeps_the_record_and_the_replacement() {
    let state = tempfile::tempdir().unwrap();
    let directory = directory_path(state.path());
    fs::create_dir_all(&directory).unwrap();
    let mut dead = record(
        &directory,
        std::process::id(),
        "previous-test-boot:1".into(),
    );
    dead.publish(false).unwrap();
    dead.create_scratch().unwrap();
    dead.bind(
        CgroupIdentity {
            device: 1,
            inode: 1,
        },
        None,
    )
    .unwrap();
    fs::rename(dead.scratch(), directory.join("old-scratch")).unwrap();
    fs::create_dir(dead.scratch()).unwrap();
    let marker = dead.scratch().join("keep");
    fs::write(&marker, b"belongs to another owner").unwrap();

    let error = reconcile(
        state.path(),
        Instant::now() + std::time::Duration::from_secs(2),
        false,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("scratch directory was replaced"),
        "{error}"
    );
    assert!(dead.path().exists());
    assert_eq!(fs::read(marker).unwrap(), b"belongs to another owner");
}

#[test]
fn a_missing_same_boot_cgroup_parent_keeps_bound_resources() {
    let state = tempfile::tempdir().unwrap();
    let directory = directory_path(state.path());
    fs::create_dir_all(&directory).unwrap();
    let owner = capture_process_identity(std::process::id()).unwrap();
    let boot = boot_identity(&owner.identity_token).unwrap();
    let mut dead = record(&directory, owner.pid, format!("{boot}:0"));
    dead.publish(false).unwrap();
    dead.create_scratch().unwrap();
    dead.bind(
        CgroupIdentity {
            device: 1,
            inode: 1,
        },
        None,
    )
    .unwrap();
    let error = reconcile(
        state.path(),
        Instant::now() + std::time::Duration::from_secs(2),
        false,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("cgroup parent is unavailable"),
        "{error}"
    );
    assert!(dead.path().exists() && dead.scratch().exists());
}
