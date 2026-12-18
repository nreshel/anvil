#![cfg(feature = "desktop")]

use anvil_llm::CancellationToken;
use anvil_setup::first_run::{Assessment, Candidate, Purpose, configure};
use anyhow::{Context, Result};

#[tokio::test]
#[ignore = "downloads and runs a model of about 1 GB on a Windows PC or Mac"]
async fn installs_tests_and_reuses_one_model_for_both_purposes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = std::env::var_os("ANVIL_TEST_SETUP_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let scan = Assessment::scan(root.clone(), None, true)?;
    let mut models: Vec<_> = scan
        .choices(Purpose::Coding)
        .into_iter()
        .filter(|m| !m.existing())
        .collect();
    models.sort_by_key(|m| m.bytes());
    let report = |s: String| println!("{s}");
    let token = CancellationToken::new();
    // The smallest that passes Anvil's own checks: the list changes every day,
    // and its smallest model can be one that doesn't. Three at most.
    let mut failed = Vec::new();
    for model in models.iter().take(3) {
        match both_purposes(&root, &scan, model, &token, report).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                println!("{} didn't pass: {error:#}", model.name());
                failed.push(format!("{}: {error:#}", model.name()));
            }
        }
    }
    anyhow::bail!("No model passed:\n{}", failed.join("\n"))
}

/// Sets up `model` for coding, then the same file for chat.
async fn both_purposes(
    root: &std::path::Path,
    scan: &Assessment,
    model: &Candidate,
    token: &CancellationToken,
    report: impl Fn(String) + Copy,
) -> Result<()> {
    let coding = configure(scan, model, Purpose::Coding, token, report).await?;
    println!("{}", coding.summary);
    let scan = Assessment::scan(root.to_owned(), Some(&coding.config), true)?;
    let made = coding.config.profiles["local-coding"].model_path.as_ref();
    let existing = scan
        .choices(Purpose::Chat)
        .into_iter()
        .find(|m| matches!(m, Candidate::Existing(model) if Some(&model.path) == made))
        .context("the model set up for coding isn't offered for chat")?;
    assert_eq!(scan.download_bytes(&existing), 0);
    let chat = configure(&scan, &existing, Purpose::Chat, token, report).await?;
    println!("{}", chat.summary);
    let saved = anvil_config::Config::load(&chat.path)?;
    assert_eq!(saved.profile, "local-chat");
    assert_eq!(saved.profiles.len(), 2);
    assert!(saved.route.is_some());
    Ok(())
}
