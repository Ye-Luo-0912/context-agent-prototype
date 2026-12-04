//! Stable namespace for production requests. Routing is provider metadata;
//! it cannot change the prompt, a task's working set or tool authority.

use agent_contracts::{ContentDigest, PromptCacheRouting};
use agent_workspace::Workspace;
use anyhow::bail;

pub fn runtime_cache_routing(
    entry: &str,
    named_session: bool,
    workspace: &Workspace,
    provider: Option<&crate::ProviderProfile>,
) -> anyhow::Result<Option<PromptCacheRouting>> {
    runtime_cache_routing_for_environment(
        entry,
        named_session,
        workspace,
        provider,
        crate::SessionEnvironment::default(),
    )
}

pub(super) fn runtime_cache_routing_for_environment(
    entry: &str,
    named_session: bool,
    workspace: &Workspace,
    provider: Option<&crate::ProviderProfile>,
    env: crate::SessionEnvironment<'_>,
) -> anyhow::Result<Option<PromptCacheRouting>> {
    let Some(provider) = provider else {
        return Ok(None);
    };
    let namespace = match env.var("AGENT_CACHE_NAMESPACE") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    // Do not invalidate the warm route of an existing unnamed entry or
    // change its gateway session header unless the operator opts in.
    if !named_session && namespace.is_none() {
        return Ok(Some(PromptCacheRouting {
            isolation: entry.to_owned(),
            workspace: workspace.root().display().to_string(),
            endpoint: provider.base_url.clone(),
        }));
    }
    Ok(Some(routing(
        entry,
        named_session,
        workspace,
        &provider.digest(),
        namespace.as_deref().unwrap_or("default"),
    )?))
}

fn routing(
    entry: &str,
    named_session: bool,
    workspace: &Workspace,
    provider_profile: &str,
    namespace: &str,
) -> anyhow::Result<PromptCacheRouting> {
    if namespace.trim().is_empty()
        || namespace.len() > 128
        || namespace.chars().any(char::is_control)
    {
        bail!(
            "AGENT_CACHE_NAMESPACE must be a non-empty deployment identifier of at most 128 bytes"
        );
    }
    let digest = |path: &std::path::Path| {
        ContentDigest::sha256_bytes(path.as_os_str().as_encoded_bytes()).to_string()
    };
    // IPC and stdin share a namespace only when they open the very same
    // named state directory, with its same task IDs and provider profile.
    let entry = if named_session {
        "named-session"
    } else {
        entry
    };
    Ok(PromptCacheRouting {
        isolation: ContentDigest::sha256_bytes(&serde_json::to_vec(&(
            "runtime-routing.v1",
            entry,
            namespace,
        ))?)
        .to_string(),
        workspace: format!(
            "{}:{}",
            digest(workspace.root()),
            digest(workspace.state_dir())
        ),
        endpoint: provider_profile.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn named_session_preserves_route_across_entry_points_but_not_other_lanes_or_profiles() {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let first = Workspace::open_with_state_dir(root.path(), state.path().join("a"))
            .await
            .unwrap();
        let other = Workspace::open_with_state_dir(root.path(), state.path().join("b"))
            .await
            .unwrap();
        let key = |entry, workspace, profile, namespace, lane| {
            routing(entry, true, workspace, profile, namespace)
                .unwrap()
                .key_for("same-task", lane)
        };
        let expected = key("host", &first, "profile-a", "tenant-a", "main");
        assert_eq!(
            expected,
            key("session", &first, "profile-a", "tenant-a", "main")
        );
        assert_ne!(
            expected,
            key("host", &other, "profile-a", "tenant-a", "main")
        );
        assert_ne!(
            expected,
            key("host", &first, "profile-a", "tenant-b", "main")
        );
        assert_ne!(
            expected,
            key("host", &first, "profile-b", "tenant-a", "main")
        );
        assert_ne!(
            expected,
            key("host", &first, "profile-a", "tenant-a", "maintenance")
        );
    }
}
