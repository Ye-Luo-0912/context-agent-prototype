//! Explicit user-delegated simulation data, never grants or system text.
use std::io::Read;
use std::path::Path;

pub const MAX_REPLIES: usize = 8;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const MAX_DOCUMENT_BYTES: usize = 256 * 1024;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: String,
    origin: String,
    replies: Vec<String>,
}

pub fn validate(replies: &[String]) -> anyhow::Result<()> {
    if replies.len() > MAX_REPLIES
        || replies
            .iter()
            .any(|text| text.trim().is_empty() || text.len() > MAX_REPLY_BYTES)
        || replies.iter().map(String::len).sum::<usize>() > MAX_DOCUMENT_BYTES
    {
        anyhow::bail!(
            "user replies require at most 8 nonblank messages, 64KiB each and 256KiB total"
        );
    }
    Ok(())
}

pub fn load(path: &Path) -> anyhow::Result<Vec<String>> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_DOCUMENT_BYTES as u64
    {
        anyhow::bail!("--user-replies requires an ordinary file of at most 256KiB");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_DOCUMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        anyhow::bail!("--user-replies exceeds the 256KiB read cap");
    }
    let document: Document = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid --user-replies document"))?;
    if document.schema != "delegated-user-replies.v1"
        || document.origin != "user_delegated_simulation"
        || document.replies.is_empty()
    {
        anyhow::bail!(
            "--user-replies requires delegated-user-replies.v1 and explicit user_delegated_simulation origin"
        );
    }
    validate(&document.replies)?;
    Ok(document.replies)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replies_are_explicit_bounded_data_and_unknown_authority_fields_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replies.json");
        let valid = serde_json::json!({"schema":"delegated-user-replies.v1","origin":"user_delegated_simulation","replies":["Continue within existing grants."]});
        std::fs::write(&path, valid.to_string()).unwrap();
        assert_eq!(load(&path).unwrap(), ["Continue within existing grants."]);
        for value in [
            serde_json::json!({"schema":"delegated-user-replies.v1","origin":"human","replies":["continue"]}),
            serde_json::json!({"schema":"delegated-user-replies.v1","origin":"user_delegated_simulation","replies":[]}),
            serde_json::json!({"schema":"delegated-user-replies.v1","origin":"user_delegated_simulation","replies":[" "]}),
            serde_json::json!({"schema":"delegated-user-replies.v1","origin":"user_delegated_simulation","replies":["continue"],"approve_all":true}),
        ] {
            std::fs::write(&path, value.to_string()).unwrap();
            assert!(load(&path).is_err());
        }
        assert!(validate(&vec!["reply".into(); MAX_REPLIES + 1]).is_err());
        assert!(validate(&["界".repeat(MAX_REPLY_BYTES)]).is_err());
        std::fs::write(&path, vec![b' '; MAX_DOCUMENT_BYTES + 1]).unwrap();
        assert!(load(&path).is_err());
    }
}
