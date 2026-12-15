#![cfg(feature = "desktop")]

use anvil_llm::CancellationToken;
use anvil_setup::first_run::{Assessment, Purpose, configure};
use anyhow::Result;

#[tokio::test]
#[ignore = "downloads and runs a model of about 1 GB on a Windows PC or Mac"]
async fn installs_tests_and_reuses_one_model_for_both_purposes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = std::env::var_os("ANVIL_TEST_SETUP_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let scan = Assessment::scan(root.clone(), None, true)?;
    let model = scan
        .choices(Purpose::Coding)
        .into_iter()
        .filter(|m| !m.existing())
        .min_by_key(|m| m.bytes())
        .unwrap();
    let report = |s: String| println!("{s}");
    let token = CancellationToken::new();
    let coding = configure(&scan, &model, Purpose::Coding, &token, report).await?;
    println!("{}", coding.summary);
    let scan = Assessment::scan(root, Some(&coding.config), true)?;
    let existing = scan.choices(Purpose::Chat).into_iter().find(|m| matches!(m,anvil_setup::first_run::Candidate::Existing(model) if Some(&model.path) == coding.config.profiles["local-coding"].model_path.as_ref())).unwrap();
    assert_eq!(scan.download_bytes(&existing), 0);
    let chat = configure(&scan, &existing, Purpose::Chat, &token, report).await?;
    println!("{}", chat.summary);
    let saved = anvil_config::Config::load(&chat.path)?;
    assert_eq!(saved.profile, "local-chat");
    assert_eq!(saved.profiles.len(), 2);
    assert!(saved.route.is_some());
    Ok(())
}
