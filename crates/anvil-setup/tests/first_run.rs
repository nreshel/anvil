#![cfg(feature = "desktop")]

use anvil_llm::CancellationToken;
use anvil_setup::first_run::{Assessment, Candidate, ModelFailed, Purpose, Verified, configure};
use anyhow::{Context, Result};
use std::path::Path;

/// How many of the smallest models to try. The list changes every day, and a
/// small model that's new on it may fail setup's own check: then the test is
/// about setup, not about that model. Anything else that goes wrong (the
/// download, llama.cpp) fails the test at once.
const TRIES: usize = 3;

#[tokio::test]
#[ignore = "downloads and runs a model of about 1 GB on a Windows PC or Mac"]
async fn installs_tests_and_reuses_one_model_for_both_purposes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = std::env::var_os("ANVIL_TEST_SETUP_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let scan = Assessment::scan(root.clone(), None, true)?;
    let mut smallest: Vec<_> = scan
        .choices(Purpose::Coding)
        .into_iter()
        .filter(|m| !m.existing())
        .collect();
    smallest.sort_by_key(Candidate::bytes);
    let mut failures = Vec::new();
    for model in smallest.iter().take(TRIES) {
        println!("Trying {} ({} bytes)", model.name(), model.bytes());
        match both_purposes(&scan, &root, model).await {
            Ok(chat) => {
                let saved = anvil_config::Config::load(&chat.path)?;
                assert_eq!(saved.profile, "local-chat");
                assert_eq!(saved.profiles.len(), 2);
                assert!(saved.route.is_some());
                return Ok(());
            }
            Err(error) if error.is::<ModelFailed>() => {
                println!("{} failed: {error:#}", model.name());
                failures.push(format!("{}: {error:#}", model.name()));
            }
            Err(error) => return Err(error),
        }
    }
    anyhow::bail!(
        "None of the smallest models passed:\n{}",
        failures.join("\n")
    )
}

/// Sets up `model` for coding, then the same file for chat, without a second
/// download.
async fn both_purposes(scan: &Assessment, root: &Path, model: &Candidate) -> Result<Verified> {
    let report = |s: String| println!("{s}");
    let token = CancellationToken::new();
    let coding = configure(scan, model, Purpose::Coding, &token, report).await?;
    println!("{}", coding.summary);
    let path = coding.config.profiles["local-coding"].model_path.as_ref();
    let scan = Assessment::scan(root.to_owned(), Some(&coding.config), true)?;
    let existing = scan
        .choices(Purpose::Chat)
        .into_iter()
        .find(|m| matches!(m, Candidate::Existing(model) if Some(&model.path) == path))
        .context("The model set up for coding isn't offered for chat")?;
    assert_eq!(scan.download_bytes(&existing), 0);
    let chat = configure(&scan, &existing, Purpose::Chat, &token, report).await?;
    println!("{}", chat.summary);
    Ok(chat)
}
