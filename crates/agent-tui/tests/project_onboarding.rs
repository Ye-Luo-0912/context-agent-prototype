//! Operator profiles are bound to an exact project and never written into its source.
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn session(project: &Path, owner: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-session"));
    command
        .current_dir(project)
        .env_remove("AGENT_SESSION_SETTINGS")
        .env_remove("OPENAI_API_KEY")
        .env("LOCALAPPDATA", owner)
        .env("HOME", owner);
    command
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn inspect(command: &mut Command) -> Value {
    serde_json::from_str(&success(command.arg("--check-settings").output().unwrap())).unwrap()
}

#[test]
fn concurrent_init_discovers_once_and_respects_operator_edits() {
    let root = tempfile::tempdir().unwrap();
    let owner = root.path().join("owner");
    let project = root.path().join("project");
    fs::create_dir(&owner).unwrap();
    fs::create_dir(&project).unwrap();
    fs::write(project.join("go.mod"), "module example.local/catalog\n").unwrap();
    let missing = session(&project, &owner)
        .arg("--check-settings")
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--init"));
    assert_eq!(fs::read_dir(&owner).unwrap().count(), 0);

    let files = std::thread::scope(|group| {
        let open = || success(session(&project, &owner).arg("--init").output().unwrap());
        let first = group.spawn(open);
        (open(), first.join().unwrap())
    });
    assert_eq!(files.0, files.1);
    let profile = PathBuf::from(files.0.trim());
    assert!(profile.starts_with(owner.canonicalize().unwrap()));
    let before = inspect(&mut session(&project, &owner));
    assert_eq!(before["declared_grants"], 0);
    assert_eq!(before["supplier_calls"], 0);
    assert_eq!(before["verification_recipes"][0]["recipe_id"], "go.all");
    assert!(!Path::new(before["state_dir"].as_str().unwrap()).exists());
    assert_eq!(fs::read_dir(&project).unwrap().count(), 1);

    let mut settings: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    settings["max_decisions"] = json!(7);
    fs::write(&profile, settings.to_string()).unwrap();
    let edited_bytes = fs::read(&profile).unwrap();
    success(session(&project, &owner).arg("--init").output().unwrap());
    assert_eq!(fs::read(&profile).unwrap(), edited_bytes);
    assert_eq!(inspect(&mut session(&project, &owner))["max_decisions"], 7);
}

#[test]
fn managed_profiles_are_bound_and_explicit_selection_has_precedence() {
    let root = tempfile::tempdir().unwrap();
    let owner = root.path().join("owner");
    let one = root.path().join("first");
    let two = root.path().join("second");
    for dir in [&one, &two, &owner] {
        fs::create_dir(dir).unwrap();
    }
    let first =
        PathBuf::from(success(session(&one, &owner).arg("--init").output().unwrap()).trim());
    let second =
        PathBuf::from(success(session(&two, &owner).arg("--init").output().unwrap()).trim());
    assert_ne!(first, second);
    let explicit_env = inspect(session(&two, &owner).env("AGENT_SESSION_SETTINGS", &first));
    assert_eq!(
        Path::new(explicit_env["workspace"].as_str().unwrap()),
        one.canonicalize().unwrap()
    );
    let explicit_arg = inspect(
        session(&two, &owner)
            .env("AGENT_SESSION_SETTINGS", &first)
            .arg(format!("--settings={}", second.display())),
    );
    assert_eq!(
        Path::new(explicit_arg["workspace"].as_str().unwrap()),
        two.canonicalize().unwrap()
    );
    let missing = session(&one, &owner)
        .env("AGENT_SESSION_SETTINGS", root.path().join("missing"))
        .arg("--check-settings")
        .output()
        .unwrap();
    assert!(!missing.status.success());

    let foreign = fs::read(&second).unwrap();
    fs::write(&first, &foreign).unwrap();
    for arg in ["--init", "--check-settings", "Start a new task."] {
        let rejected = session(&one, &owner).arg(arg).output().unwrap();
        assert!(!rejected.status.success());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("another workspace"));
    }
    assert_eq!(fs::read(first).unwrap(), foreign);
}

#[test]
fn overlapping_roots_and_piped_terminal_approval_fail_before_a_run() {
    let d = tempfile::tempdir().unwrap();
    let owner = d.path().join("owner");
    let project = d.path().join("project");
    fs::create_dir(&owner).unwrap();
    fs::create_dir(&project).unwrap();
    assert!(
        !session(d.path(), &owner)
            .arg("--init")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_dir(&owner).unwrap().count(), 0);
    let output = session(&project, &owner)
        .args(["--interactive-approvals", "Work on the current project."])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
    let resume = session(&project, &owner)
        .args(["--session=missing", "--continue", "--jsonl"])
        .output()
        .unwrap();
    assert!(!resume.status.success());
    assert_eq!(fs::read_dir(&owner).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_checkout_cannot_supply_the_implicit_operator_profile_via_a_symlink() {
    let d = tempfile::tempdir().unwrap();
    let owner = d.path().join("owner");
    let project = d.path().join("project");
    fs::create_dir(&owner).unwrap();
    fs::create_dir(&project).unwrap();
    std::os::unix::fs::symlink(&project, owner.join(".focus-agent-profiles")).unwrap();
    assert!(
        !session(&project, &owner)
            .arg("--init")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_dir(project).unwrap().count(), 0);
}
