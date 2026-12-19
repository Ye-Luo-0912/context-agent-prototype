use super::*;
use std::fs;

#[tokio::test]
async fn absence_then_arrival_and_equal_size_change() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let empty = workspace.watch_listing("dispatch").unwrap();
    assert!(empty.fingerprints(&workspace).unwrap().is_empty());
    let folder = dir.path().join("dispatch");
    let path = folder.join("当前.txt");
    fs::create_dir(&folder).unwrap();
    fs::write(&path, b"abcd").unwrap();
    let original = workspace
        .watch_listing("dispatch")
        .unwrap()
        .fingerprints(&workspace)
        .unwrap();
    assert_eq!(
        original,
        vec![(
            "dispatch/当前.txt".into(),
            ContentDigest::sha256_bytes(b"abcd")
        )]
    );
    let old_time = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, b"abce").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    let changed = workspace
        .watch_listing("dispatch")
        .unwrap()
        .fingerprints(&workspace)
        .unwrap();
    assert_eq!(changed[0].1, ContentDigest::sha256_bytes(b"abce"));
    assert_ne!(changed, original);
    assert_eq!(
        changed,
        workspace
            .watch_listing("dispatch")
            .unwrap()
            .fingerprints(&workspace)
            .unwrap()
    );
}

#[tokio::test]
async fn paths_are_explicit_regular_and_bounded() {
    for bad in [
        "",
        ".",
        "..",
        "/etc",
        ".git",
        "a/../b",
        "a\\b",
        "a//b",
        ".focus-agent",
        "a/.env",
        "dir:ads",
        "a\ninject",
        "C:/data",
        "secrets",
    ] {
        assert!(!valid_directory(bad), "{bad:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let folder = dir.path().join("inbox");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(folder.join("nested")).unwrap();
    for name in [
        "nested/out.txt",
        ".env.json",
        "secret.txt",
        "cookies.json",
        "binary.dat",
        "passwords.csv",
        "a token.json",
    ] {
        fs::write(folder.join(name), "private").unwrap();
    }
    assert!(
        workspace
            .watch_listing("inbox")
            .unwrap()
            .paths()
            .next()
            .is_none()
    );
    for n in 0..=MAX_FILES {
        fs::write(folder.join(format!("{n}.md")), "x").unwrap();
    }
    assert!(matches!(
        workspace.watch_listing("inbox"),
        Err(Unavailable::Limit)
    ));
    fs::create_dir(dir.path().join("large")).unwrap();
    fs::write(
        dir.path().join("large/x.txt"),
        vec![0; MAX_FILE_BYTES as usize + 1],
    )
    .unwrap();
    assert_eq!(
        workspace
            .watch_listing("large")
            .unwrap()
            .fingerprints(&workspace),
        Err(Unavailable::Limit)
    );
}

#[tokio::test]
async fn changing_membership_and_link_alias_are_not_empty_sets() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    let before = workspace.watch_listing("inbox").unwrap();
    let folder = dir.path().join("inbox");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("doc.txt"), "old").unwrap();
    assert_eq!(before.fingerprints(&workspace), Err(Unavailable::Unstable));
    fs::hard_link(folder.join("doc.txt"), dir.path().join("link.txt")).unwrap();
    assert!(
        workspace
            .watch_listing("inbox")
            .unwrap()
            .fingerprints(&workspace)
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_and_fifo_are_not_files_or_valid_empty_inventories() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let workspace = Workspace::open(dir.path()).await.unwrap();
    fs::write(outside.path().join("data.txt"), "private").unwrap();
    symlink(outside.path(), dir.path().join("other")).unwrap();
    assert!(workspace.watch_listing("other").is_err());
    let folder = dir.path().join("inbox");
    fs::create_dir(&folder).unwrap();
    symlink(outside.path().join("data.txt"), folder.join("alias.txt")).unwrap();
    assert!(workspace.watch_listing("inbox").is_err());
    fs::remove_file(folder.join("alias.txt")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(folder.join("special.txt"))
            .status()
            .unwrap()
            .success()
    );
    assert!(workspace.watch_listing("inbox").is_err());
}
