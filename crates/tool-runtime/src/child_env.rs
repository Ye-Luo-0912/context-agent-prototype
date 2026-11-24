//! Provider credentials belong to the model transport, not tool children.
//! This prevents accidental inheritance; it is not a same-user OS sandbox.

const PROVIDER_CREDENTIALS: &[&str] = &[
    "OPENAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "ANTHROPIC_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "AZURE_OPENAI_AD_TOKEN",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    crate::native_tools::SEARCH_CREDENTIAL_ENV,
    crate::native_tools::IMAGE_CREDENTIAL_ENV,
];

pub fn is_provider_credential_env(name: &str) -> bool {
    PROVIDER_CREDENTIALS.contains(&name)
}

pub(crate) fn remove_provider_credentials(command: &mut std::process::Command) {
    for key in PROVIDER_CREDENTIALS {
        command.env_remove(key);
    }
}

pub(crate) fn inherit_environment() -> bool {
    true
}

/// Explicit process configuration, never proof of a deployed environment.
/// The executable is already resolved and authority-bound before this runs.
pub(crate) fn configure_environment(
    command: &mut std::process::Command,
    inherit: bool,
    removed: &[String],
    overrides: &std::collections::HashMap<String, String>,
) {
    if !inherit {
        command.env_clear();
        // Windows libraries (including Winsock's provider loader) require
        // SystemRoot even for offline Python imports; JVM/native loaders
        // need the user's ordinary TEMP/TMP locations to create temporary
        // libraries. These paths carry no application configuration or key.
        // Explicit removals and overrides below still take precedence.
        #[cfg(windows)]
        for name in ["SystemRoot", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    // Tool streams are decoded as UTF-8. Python otherwise uses the Windows
    // locale for redirected stdout/stderr, which can corrupt APK text or
    // fail before returning an observation. Preserve an inherited explicit
    // encoding and let removals/overrides below keep their existing priority.
    if !inherit || std::env::var_os("PYTHONIOENCODING").is_none() {
        command.env("PYTHONIOENCODING", "utf-8");
    }
    for name in removed {
        command.env_remove(name);
    }
    command.envs(overrides);
    remove_provider_credentials(command);
}

pub(crate) fn validate_removed_environment(names: &[String]) -> agent_contracts::AgentResult<()> {
    if names.len() > 64
        || names.iter().any(|name| {
            name.is_empty()
                || name.len() > 128
                || !name.bytes().enumerate().all(|(index, value)| {
                    value.is_ascii_alphabetic()
                        || value == b'_'
                        || index > 0 && value.is_ascii_digit()
                })
        })
    {
        return Err(agent_contracts::AgentError::InvalidRequest(
            "env_remove requires at most 64 environment names, each ASCII identifier of 1..128 bytes".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_tool_streams_are_utf8_and_explicit_encoding_policy_still_wins() {
        let python = crate::resolve_python_interpreter(&[]).unwrap();
        let argv = python.command_argv([
            "-B".to_owned(),
            "-c".into(),
            "import sys;sys.stdout.write('\\u4e2d\\u6587\\U0001f9ea\\n')".into(),
        ]);
        let mut command = std::process::Command::new(&argv[0]);
        command.args(&argv[1..]);
        configure_environment(&mut command, false, &[], &Default::default());
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected = if cfg!(windows) {
            "中文🧪\r\n"
        } else {
            "中文🧪\n"
        };
        assert_eq!(output.stdout, expected.as_bytes());
        let mut removed = std::process::Command::new("fixture");
        configure_environment(
            &mut removed,
            false,
            &["PYTHONIOENCODING".into()],
            &Default::default(),
        );
        assert!(
            removed
                .get_envs()
                .all(|(k, v)| k != "PYTHONIOENCODING" || v.is_none())
        );
        let mut overridden = std::process::Command::new("fixture");
        configure_environment(
            &mut overridden,
            false,
            &[],
            &std::collections::HashMap::from([("PYTHONIOENCODING".into(), "latin-1".into())]),
        );
        assert!(overridden.get_envs().any(|(k,v)|k=="PYTHONIOENCODING"&&v==Some(std::ffi::OsStr::new("latin-1"))));
    }

    #[cfg(windows)]
    #[test]
    fn clean_windows_child_imports_asyncio_ssl_without_application_environment() {
        let python = crate::resolve_python_interpreter(&[]).unwrap();
        let argv=python.command_argv(["-I".to_owned(),"-c".into(),
            "import asyncio,ssl,os,tempfile; assert os.environ.get('SystemRoot'); assert 'MYSQL_USER' not in os.environ; f=tempfile.NamedTemporaryFile(); f.write(b'os_temp_ready'); f.close(); print('os_bootstrap_ready')".into()]);
        let mut command = std::process::Command::new(&argv[0]);
        command.args(&argv[1..]);
        command.env("MYSQL_USER", "synthetic-parent-setting");
        configure_environment(&mut command, false, &[], &Default::default());
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("os_bootstrap_ready"));
        let mut command = std::process::Command::new("fixture");
        configure_environment(
            &mut command,
            false,
            &["SystemRoot".into()],
            &Default::default(),
        );
        assert!(command.get_envs().all(|(key, value)| {
            !key.to_string_lossy().eq_ignore_ascii_case("SystemRoot") || value.is_none()
        }));
    }

    #[test]
    fn environment_policy_child_fixture() {
        let Ok(mode) = std::env::var("CONTEXT_AGENT_ENV_POLICY_CHILD") else {
            return;
        };
        assert_eq!(
            std::env::var("EXPLICIT_TASK_SETTING").unwrap(),
            "fixture-setting"
        );
        if mode == "inherit" {
            assert_eq!(std::env::var("MYSQL_USER").unwrap(), "fixture-parent-user");
        } else {
            assert!(std::env::var_os("MYSQL_USER").is_none());
        }
        for key in PROVIDER_CREDENTIALS {
            assert!(std::env::var_os(key).is_none());
        }
    }

    #[test]
    fn environment_policy_parent_fixture() {
        let Ok(mode) = std::env::var("CONTEXT_AGENT_ENV_POLICY_PARENT") else {
            return;
        };
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "child_env::tests::environment_policy_child_fixture",
        ]);
        let overrides = std::collections::HashMap::from([
            ("CONTEXT_AGENT_ENV_POLICY_CHILD".into(), mode.clone()),
            ("EXPLICIT_TASK_SETTING".into(), "fixture-setting".into()),
            ("OPENAI_API_KEY".into(), "synthetic-credential".into()),
            (
                crate::native_tools::SEARCH_CREDENTIAL_ENV.into(),
                "synthetic-search-credential".into(),
            ),
            (
                crate::native_tools::IMAGE_CREDENTIAL_ENV.into(),
                "synthetic-image-credential".into(),
            ),
        ]);
        let removed = if mode == "remove" {
            vec!["MYSQL_USER".into()]
        } else {
            Vec::new()
        };
        configure_environment(&mut child, mode != "replace", &removed, &overrides);
        assert!(child.status().unwrap().success());
    }

    #[test]
    fn real_children_distinguish_inherited_replaced_and_removed_environment() {
        for mode in ["inherit", "replace", "remove"] {
            let mut parent = std::process::Command::new(std::env::current_exe().unwrap());
            parent.args([
                "--exact",
                "child_env::tests::environment_policy_parent_fixture",
            ]);
            parent.env("CONTEXT_AGENT_ENV_POLICY_PARENT", mode);
            parent.env("MYSQL_USER", "fixture-parent-user");
            assert!(parent.status().unwrap().success());
        }
    }

    #[test]
    fn cold_delivery_child_fixture() {
        let Ok(mode) = std::env::var("CONTEXT_AGENT_COLD_DELIVERY") else {
            return;
        };
        if mode == "requires_parent" && std::env::var_os("MYSQL_USER").is_none() {
            std::process::exit(73);
        }
    }

    #[test]
    fn clean_start_reveals_parent_dependency_and_standalone_delivery_passes() {
        for (inherit, mode, expected) in [
            (true, "requires_parent", true),
            (false, "requires_parent", false),
            (false, "standalone", true),
        ] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "child_env::tests::cold_delivery_child_fixture"]);
            // Synthetic setup: the inherited arm masks the dependency,
            // while the clean arm runs only the explicit delivery settings.
            command.env("MYSQL_USER", "fixture-parent-user");
            configure_environment(
                &mut command,
                inherit,
                &[],
                &std::collections::HashMap::from([(
                    "CONTEXT_AGENT_COLD_DELIVERY".into(),
                    mode.into(),
                )]),
            );
            assert_eq!(command.status().unwrap().success(), expected);
        }
    }

    #[test]
    fn removed_environment_names_are_bounded_and_overrides_apply_after_removal() {
        for names in [
            vec![String::new()],
            vec!["bad=name".into()],
            vec!["x".repeat(129)],
            vec!["X".into(); 65],
        ] {
            assert!(validate_removed_environment(&names).is_err());
        }
        validate_removed_environment(&["MYSQL_USER".into(), "KEY_2".into()]).unwrap();
        let mut command = std::process::Command::new("fixture");
        configure_environment(
            &mut command,
            false,
            &["EXPLICIT_TASK_SETTING".into()],
            &std::collections::HashMap::from([("EXPLICIT_TASK_SETTING".into(), "override".into())]),
        );
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "EXPLICIT_TASK_SETTING"
                    && value == Some(std::ffi::OsStr::new("override")))
        );
    }

    #[test]
    fn credential_child_fixture() {
        if std::env::var_os("CONTEXT_AGENT_ENV_FIXTURE").is_none() {
            return;
        }
        for key in PROVIDER_CREDENTIALS {
            assert!(
                std::env::var_os(key).is_none(),
                "credential inherited: {key}"
            );
        }
        assert_eq!(std::env::var("MYSQL_HOST").unwrap(), "task-database");
    }

    #[test]
    fn real_child_loses_provider_credentials_but_keeps_task_configuration() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "child_env::tests::credential_child_fixture"]);
        command.env("CONTEXT_AGENT_ENV_FIXTURE", "1");
        command.env("MYSQL_HOST", "task-database");
        for key in PROVIDER_CREDENTIALS {
            command.env(key, "synthetic-test-credential");
        }
        remove_provider_credentials(&mut command);
        assert!(command.status().unwrap().success());
    }
}
