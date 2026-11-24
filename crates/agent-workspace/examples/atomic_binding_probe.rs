//! Trusted, supplier-free filesystem regression; never an agent effect bypass.
use agent_contracts::{EffectDurability, EffectReceipt};
use agent_workspace::Workspace;
use std::path::PathBuf;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("fixture root is required")?,
    );
    std::fs::create_dir_all(&root)?;
    let target = root.join("value.txt");
    if target.exists() {
        return Err("fixture already exists; refuse to overwrite evidence".into());
    }
    std::fs::write(&target, b"old payload")?;
    let workspace = Workspace::open(&root).await?;
    let prepared = workspace
        .begin_mutation("fs.write", "write", "value.txt")
        .await?
        .prepare(b"new payload")
        .await?;
    let receipt = prepared.commit().await;
    let durable = matches!(
        receipt,
        EffectReceipt::Applied {
            durability: EffectDurability::Durable,
            ..
        }
    );
    println!(
        "{}",
        serde_json::json!({"durable": durable, "receipt": receipt,
        "target_is_new": std::fs::read(&target)? == b"new payload"})
    );
    if !durable {
        std::process::exit(1);
    }
    Ok(())
}
