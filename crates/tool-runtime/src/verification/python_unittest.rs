use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

use agent_workspace::ConfinedDir;

use super::{MAX_DISCOVERY_DIR_ENTRIES, VerificationRecipe, VerificationSandbox};
use crate::PythonInterpreter;

const MAX_TEST_FILE_BYTES: u64 = 128 * 1024;
const DRIVER: &str = r#"import os, sys, unittest
project = os.getcwd()
if os.name == 'nt' and not project.startswith('\\\\?\\'):
    project = '\\\\?\\UNC\\' + project[2:] if project.startswith('\\\\') else '\\\\?\\' + project
sys.path.insert(0, project)
suite = unittest.defaultTestLoader.discover(os.path.join(project, sys.argv[1]), pattern='test*.py')
if not suite.countTestCases():
    print('unittest discovery selected zero tests', file=sys.stderr)
    sys.exit(2)
result = unittest.TextTestRunner(verbosity=2).run(suite)
sys.exit(0 if result.wasSuccessful() and result.testsRun > len(result.skipped) else 1)
"#;
const OPTIONS: [&str; 5] = ["-I", "-S", "-B", "-c", DRIVER];

pub(super) fn test_directory(root: &Path) -> Option<&'static str> {
    let project = ConfinedDir::open_root(root).ok()?;
    if let Ok(tests) = project.child_directory(OsStr::new("tests"))
        && has_unittest(&tests)
    {
        return Some("tests");
    }
    has_unittest(&project).then_some(".")
}

fn has_unittest(directory: &ConfinedDir) -> bool {
    let Ok(entries) = std::fs::read_dir(directory.display()) else {
        return false;
    };
    for entry in entries.take(MAX_DISCOVERY_DIR_ENTRIES).flatten() {
        let name = entry.file_name();
        if !name
            .to_str()
            .is_some_and(|name| name.starts_with("test") && name.ends_with(".py"))
        {
            continue;
        }
        let Ok(file) = directory.child_file(&name) else {
            continue;
        };
        let mut source = String::new();
        if file
            .take(MAX_TEST_FILE_BYTES + 1)
            .read_to_string(&mut source)
            .is_ok()
            && source.len() as u64 <= MAX_TEST_FILE_BYTES
            && source.lines().any(|line| {
                let line = line.trim_start();
                line.starts_with("from unittest import ")
                    || line.strip_prefix("import unittest").is_some_and(|rest| {
                        rest.is_empty() || rest.starts_with([' ', '\t', ',', '#'])
                    })
            })
            && source.contains("TestCase")
        {
            return true;
        }
    }
    false
}

pub(super) fn recipe(python: &PythonInterpreter, start: &str) -> Option<VerificationRecipe> {
    let executable = Path::new(python.executable());
    let parent = executable.parent()?;
    let sandbox = if cfg!(windows) {
        VerificationSandbox::WindowsOfflineReadConfined
    } else {
        VerificationSandbox::LinuxOfflineReadConfined
    };
    sandbox.validate_platform().ok()?;
    #[cfg(windows)]
    runtime_paths(parent, executable)?;
    let mut recipe = VerificationRecipe::new(
        "python.unittest",
        "Run the project's standard-library unittest suite in the offline verifier",
        "python-unittest-v1",
        python.command_argv(OPTIONS.into_iter().chain([start])),
    )
    .ok()?;
    recipe.source_read_only = true;
    recipe.sandbox = sandbox;
    recipe.sandbox_read_roots.push(parent.to_owned());
    #[cfg(unix)]
    if let Some(lib) = parent.parent().map(|prefix| prefix.join("lib"))
        && lib.is_dir()
        && lib != Path::new("/usr/lib")
    {
        recipe.sandbox_read_roots.push(lib);
    }
    recipe.validate().ok()?;
    Some(recipe)
}

#[cfg(windows)]
pub(crate) fn matches_windows_driver(command: &std::process::Command) -> bool {
    let args = command.get_args().collect::<Vec<_>>();
    args.len() == 6
        && args[..5].iter().copied().eq(OPTIONS.map(OsStr::new))
        && matches!(args[5].to_str(), Some("." | "tests"))
}

#[cfg(windows)]
pub(crate) fn runtime_paths(
    root: &Path,
    executable: &Path,
) -> Option<agent_workspace::TaskWorkspaceScope> {
    if executable.parent()? != root {
        return None;
    }
    let program = executable.file_name()?.to_str()?;
    let mut paths = vec![program.to_owned()];
    let mut python_dll = false;
    let mut stdlib_zip = false;
    // Stage the CPython runtime together so the loader sees sibling DLLs.
    // Application/site packages are irrelevant to the isolated stdlib runner.
    for (index, entry) in std::fs::read_dir(root).ok()?.enumerate() {
        if index >= MAX_DISCOVERY_DIR_ENTRIES {
            return None;
        }
        let entry = entry.ok()?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if entry.file_type().ok()?.is_file() && lower != program.to_ascii_lowercase() {
            let runtime_dll = lower.ends_with(".dll")
                && (lower.starts_with("python") || lower.starts_with("vcruntime"));
            python_dll |= runtime_dll && lower.starts_with("python") && lower != "python3.dll";
            let runtime_zip = lower.starts_with("python") && lower.ends_with(".zip");
            stdlib_zip |= runtime_zip;
            if runtime_dll || runtime_zip {
                paths.push(name.to_owned());
            }
        }
    }
    if !python_dll {
        return None;
    }
    if root.join("DLLs").is_dir() {
        paths.push("DLLs".into());
    }
    let lib = root.join("Lib");
    if lib.join("encodings").is_dir() && lib.join("unittest").is_dir() {
        for (index, entry) in std::fs::read_dir(lib).ok()?.enumerate() {
            if index >= MAX_DISCOVERY_DIR_ENTRIES {
                return None;
            }
            let entry = entry.ok()?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !["site-packages", "__pycache__", "test"]
                .iter()
                .any(|excluded| name.eq_ignore_ascii_case(excluded))
            {
                paths.push(format!("Lib/{name}"));
            }
        }
    } else if !stdlib_zip {
        return None;
    }
    agent_workspace::TaskWorkspaceScope::new(paths).ok()
}

#[cfg(windows)]
pub(crate) fn write_windows_search_paths(
    staged: &Path,
    program: &OsStr,
    scope: &agent_workspace::TaskWorkspaceScope,
) -> std::io::Result<()> {
    let root = staged.canonicalize()?;
    let mut search = String::new();
    let mut append = |entry: &str| {
        let full = root.join(entry);
        let path = full.to_string_lossy();
        // CPython treats '#' as a comment delimiter in a path file.
        search.push_str(if path.contains('#') { entry } else { &path });
        search.push('\n');
    };
    for path in scope
        .paths()
        .iter()
        .filter(|path| path.to_ascii_lowercase().ends_with(".zip"))
    {
        append(path);
    }
    for entry in ["Lib", "DLLs", "."] {
        if root.join(entry).is_dir() {
            append(entry);
        }
    }
    // The DLL's path file takes precedence over the executable's. Use the
    // staged verbatim paths for hosts with traditional Windows path limits.
    for program in std::iter::once(Path::new(program)).chain(
        scope
            .paths()
            .iter()
            .filter(|path| {
                let path = path.to_ascii_lowercase();
                path.starts_with("python") && path.ends_with(".dll")
            })
            .map(Path::new),
    ) {
        std::fs::write(root.join(program.with_extension("_pth")), &search)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_standard_library_tests_in_conventional_locations_only() {
        let project = tempfile::tempdir().unwrap();
        let tests = project.path().join("tests");
        std::fs::create_dir(&tests).unwrap();
        let case = tests.join("test_demo.py");
        std::fs::write(&case, "def test_demo():\n    assert True\n").unwrap();
        assert_eq!(test_directory(project.path()), None);
        std::fs::write(
            &case,
            "from unittest import TestCase\nclass Demo(TestCase):\n    def test_demo(self): pass\n",
        )
        .unwrap();
        assert_eq!(test_directory(project.path()), Some("tests"));
        std::fs::rename(case, project.path().join("test_demo.py")).unwrap();
        assert_eq!(test_directory(project.path()), Some("."));
    }

    #[cfg(windows)]
    #[test]
    fn windows_stages_the_standard_library_without_application_packages() {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        for directory in ["Lib/encodings", "Lib/unittest", "Lib/site-packages", "DLLs"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        for file in [
            "python.exe",
            "python312.dll",
            "vcruntime140.dll",
            "large-unrelated.bin",
        ] {
            std::fs::write(root.join(file), b"fixture").unwrap();
        }
        let scope = runtime_paths(root, &root.join("python.exe")).unwrap();
        assert_eq!(
            scope.paths(),
            [
                "DLLs",
                "Lib/encodings",
                "Lib/unittest",
                "python.exe",
                "python312.dll",
                "vcruntime140.dll"
            ]
        );
        write_windows_search_paths(root, OsStr::new("python.exe"), &scope).unwrap();
        let paths = std::fs::read_to_string(root.join("python312._pth")).unwrap();
        assert_eq!(
            paths,
            std::fs::read_to_string(root.join("python._pth")).unwrap()
        );
        assert!(paths.lines().all(|path| path.starts_with(r"\\?\")));
        assert!(!paths.contains("site-packages"));
    }
}
