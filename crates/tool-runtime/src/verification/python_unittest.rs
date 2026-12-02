use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;

use agent_workspace::ConfinedDir;

use super::{MAX_DISCOVERY_DIR_ENTRIES, VerificationRecipe, VerificationSandbox};
use crate::PythonInterpreter;

const MAX_TEST_FILE_BYTES: u64 = 128 * 1024;
const MAX_TEST_PACKAGE_DEPTH: usize = 16;
const MAX_TEST_PACKAGE_ENTRIES: usize = 4096;
#[cfg(windows)]
const LEGACY_DRIVER: &str = r#"import os, sys, unittest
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
const DRIVER: &str = r#"import os, sys, unittest
project = os.getcwd()
if os.name == 'nt' and not project.startswith('\\\\?\\'):
    project = '\\\\?\\UNC\\' + project[2:] if project.startswith('\\\\') else '\\\\?\\' + project
sys.path.insert(0, project)
tests = os.path.join(project, 'tests')
has_tests = os.path.isdir(tests) and not os.path.islink(tests)
namespace_tests = has_tests and not os.path.isfile(os.path.join(tests, '__init__.py'))
if namespace_tests:
    sys.path.append(tests)

class ProjectLoader(unittest.TestLoader):
    def _find_test_path(self, path, pattern, *args, **kwargs):
        if namespace_tests and path == tests:
            # unittest usually skips non-package subdirectories. Discover the
            # conventional tests/ root under its namespace, so equal filenames
            # in the two roots cannot resolve to the same module.
            return None, True
        return super()._find_test_path(path, pattern, *args, **kwargs)

class CaseResult(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.active = None
        self.skipped_cases = 0

    def startTest(self, test):
        super().startTest(test)
        self.active = test

    def stopTest(self, test):
        super().stopTest(test)
        self.active = None

    def addSkip(self, test, reason):
        super().addSkip(test, reason)
        if test is self.active:
            self.skipped_cases += 1

def report(collected, executed, skipped):
    print('unittest selection: ' + ('. and tests/' if has_tests else '.'), file=sys.stderr)
    print(f'unittest counts: collected={collected}, executed={executed}, skipped={skipped}', file=sys.stderr)

suite = ProjectLoader().discover(project, pattern='test*.py')
collected = suite.countTestCases()
if not collected:
    report(0, 0, 0)
    print('unittest discovery selected zero tests', file=sys.stderr)
    sys.exit(2)
result = unittest.TextTestRunner(verbosity=2, resultclass=CaseResult).run(suite)
executed = result.testsRun - result.skipped_cases
report(collected, executed, result.skipped_cases)
if not result.wasSuccessful():
    sys.exit(1)
if not executed:
    print('unittest selected tests but executed none', file=sys.stderr)
    sys.exit(3)
"#;
const OPTIONS: [&str; 5] = ["-I", "-S", "-B", "-c", DRIVER];

#[derive(Default)]
pub(super) struct SuiteDiscovery {
    pub(super) found: bool,
    pub(super) incomplete: bool,
}

pub(super) fn discover_suite(root: &Path) -> SuiteDiscovery {
    let mut result = SuiteDiscovery::default();
    let Ok(project) = ConfinedDir::open_root(root) else {
        result.incomplete = true;
        return result;
    };
    let mut remaining = MAX_DISCOVERY_DIR_ENTRIES;
    scan_unittest(&project, None, &mut remaining, &mut result);
    let mut remaining = MAX_TEST_PACKAGE_ENTRIES;
    if !result.found
        && let Ok(tests) = project.child_directory(OsStr::new("tests"))
    {
        scan_unittest(&tests, Some(1), &mut remaining, &mut result);
    }
    if !result.found {
        // Reuse the remaining descent budget for importable project packages.
        scan_unittest(&project, Some(0), &mut remaining, &mut result);
    }
    result
}

fn scan_unittest(
    directory: &ConfinedDir,
    package_depth: Option<usize>,
    remaining: &mut usize,
    result: &mut SuiteDiscovery,
) {
    let Ok(entries) = std::fs::read_dir(directory.display()) else {
        result.incomplete = true;
        return;
    };
    for entry in entries {
        let Some(next) = remaining.checked_sub(1) else {
            result.incomplete = true;
            return;
        };
        *remaining = next;
        let Ok(entry) = entry else {
            result.incomplete = true;
            continue;
        };
        let name = entry.file_name();
        if package_depth == Some(0) && name == "tests" {
            continue;
        }
        // Mirror unittest discovery: recurse only into regular
        // Python packages confined by the same directory handles used for files.
        if let Some(depth) = package_depth
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Ok(child) = directory.child_directory(&name)
            && child.child_file(OsStr::new("__init__.py")).is_ok()
        {
            if depth > MAX_TEST_PACKAGE_DEPTH {
                result.incomplete = true;
            } else {
                scan_unittest(&child, Some(depth + 1), remaining, result);
                if result.found {
                    return;
                }
            }
            continue;
        }
        if !name
            .to_str()
            .is_some_and(|name| name.starts_with("test") && name.ends_with(".py"))
        {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(file) = directory.child_file(&name) else {
            result.incomplete = true;
            continue;
        };
        let mut source = String::new();
        if file
            .take(MAX_TEST_FILE_BYTES + 1)
            .read_to_string(&mut source)
            .is_err()
            || source.len() as u64 > MAX_TEST_FILE_BYTES
        {
            result.incomplete = true;
            continue;
        }
        if source.lines().any(|line| {
            let line = line.trim_start();
            line.starts_with("from unittest import ")
                || line
                    .strip_prefix("import unittest")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', ',', '#']))
        }) && source.contains("TestCase")
        {
            result.found = true;
            return;
        }
    }
}

pub(super) fn recipe(python: &PythonInterpreter) -> Option<VerificationRecipe> {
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
        "Run standard-library unittest discovery from the project root, including tests/",
        "python-unittest-v2",
        python.command_argv(OPTIONS),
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
    args.iter().copied().eq(OPTIONS.map(OsStr::new))
        || (args.len() == 6
            && args[..5]
                .iter()
                .copied()
                .eq(["-I", "-S", "-B", "-c", LEGACY_DRIVER].map(OsStr::new))
            && matches!(args[5].to_str(), Some("." | "tests")))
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
    staged_project: &Path,
) -> std::io::Result<()> {
    let root = staged.canonicalize()?;
    let project = staged_project.canonicalize()?;
    if root.parent() != project.parent() || root == project {
        return Err(std::io::Error::other(
            "staged Python and project must share one verification reservation",
        ));
    }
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
    // The bootstrap adds its own workspace for discovery. Python children
    // launched by tests (for example `python -m package`) need the same
    // workspace while their isolated path file still ignores host imports.
    let relative_project = Path::new("..").join(project.file_name().expect("staged project leaf"));
    let project_path = project.to_string_lossy();
    if project_path.contains('#') {
        search.push_str(&relative_project.to_string_lossy());
    } else {
        search.push_str(&project_path);
    }
    search.push('\n');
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
        assert!(!discover_suite(project.path()).found);
        std::fs::write(
            &case,
            "from unittest import TestCase\nclass Demo(TestCase):\n    def test_demo(self): pass\n",
        )
        .unwrap();
        assert!(discover_suite(project.path()).found);
        std::fs::rename(case, project.path().join("test_demo.py")).unwrap();
        assert!(discover_suite(project.path()).found);
    }

    #[test]
    fn discovers_tests_in_nested_python_packages() {
        let project = tempfile::tempdir().unwrap();
        let suite = project.path().join("tests/unit/math");
        std::fs::create_dir_all(&suite).unwrap();
        std::fs::write(
            suite.join("test_numbers.py"),
            "import unittest\nclass Numbers(unittest.TestCase):\n    def test_add(self): self.assertEqual(2 + 2, 5)\n",
        )
        .unwrap();
        assert!(!discover_suite(project.path()).found);
        std::fs::write(project.path().join("tests/unit/__init__.py"), "").unwrap();
        std::fs::write(suite.join("__init__.py"), "").unwrap();
        let suite = discover_suite(project.path());
        assert!(suite.found && !suite.incomplete);
    }

    #[test]
    fn discovers_colocated_cases_only_inside_importable_packages() {
        let project = tempfile::tempdir().unwrap();
        let package = project.path().join("pricing");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(
            package.join("test_values.py"),
            "import unittest\nclass Price(unittest.TestCase): pass",
        )
        .unwrap();
        assert!(!discover_suite(project.path()).found);
        std::fs::write(package.join("__init__.py"), "").unwrap();
        assert!(discover_suite(project.path()).found);
    }

    #[test]
    fn driver_measures_both_roots_once_and_separates_empty_and_skipped_runs() {
        let Ok(python) = crate::resolve_python_interpreter(&[]) else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let tests = project.path().join("tests");
        std::fs::create_dir(&tests).unwrap();
        let root_case = project.path().join("test_same.py");
        let tests_case = tests.join("test_same.py");
        let run = |expected_code, collected, executed, skipped| {
            let output = std::process::Command::new(python.executable())
                .args(OPTIONS)
                .current_dir(project.path())
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(expected_code), "{report}");
            let evidence = agent_contracts::SuiteEvidence::read("python.unittest", &report);
            assert_eq!(evidence.reported_selection.as_deref(), Some(". and tests/"));
            assert_eq!(
                evidence.reported_counts,
                Some(agent_contracts::SuiteCounts {
                    collected,
                    executed,
                    skipped,
                    ..Default::default()
                }),
                "{report}"
            );
        };
        run(2, 0, 0, 0);
        std::fs::write(
            &root_case,
            "import unittest\nclass Root(unittest.TestCase):\n    def test_check(self): self.fail('root is red')\n",
        )
        .unwrap();
        std::fs::write(
            &tests_case,
            "import unittest\nclass Child(unittest.TestCase):\n    def test_check(self): self.assertTrue(True)\n",
        )
        .unwrap();
        run(1, 2, 2, 0);
        std::fs::write(tests.join("__init__.py"), "").unwrap();
        run(1, 2, 2, 0);
        std::fs::write(
            &root_case,
            "import unittest\nclass Root(unittest.TestCase):\n    @classmethod\n    def setUpClass(cls): raise unittest.SkipTest('fixture skipped')\n    def test_check(self): pass\n",
        )
        .unwrap();
        run(0, 2, 1, 0);
        std::fs::remove_file(root_case).unwrap();
        std::fs::write(
            tests_case,
            "import unittest\nclass Child(unittest.TestCase):\n    @unittest.skip('example')\n    def test_check(self): pass\n",
        )
        .unwrap();
        run(3, 1, 0, 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_stages_the_standard_library_without_application_packages() {
        let runtime = tempfile::tempdir().unwrap();
        let root = &runtime.path().join("interpreter");
        let project = runtime.path().join("project");
        std::fs::create_dir(&project).unwrap();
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
        write_windows_search_paths(root, OsStr::new("python.exe"), &scope, &project).unwrap();
        let paths = std::fs::read_to_string(root.join("python312._pth")).unwrap();
        assert_eq!(
            paths,
            std::fs::read_to_string(root.join("python._pth")).unwrap()
        );
        assert!(paths.lines().all(|path| path.starts_with(r"\\?\")));
        assert_eq!(
            paths.lines().last(),
            project.canonicalize().unwrap().to_str()
        );
        assert!(!paths.contains("site-packages"));
    }
}
