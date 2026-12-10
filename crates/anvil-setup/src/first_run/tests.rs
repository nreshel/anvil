use super::probe::{Trial, configuration, profile, save, trials};
use super::*;

fn fixture(dir: &Path) -> Assessment {
    let mut catalog: Catalog = serde_json::from_str(include_str!("catalog.json")).unwrap();
    // No test here may download a model, even if the code it tests goes wrong.
    let files = catalog.models.iter_mut().flat_map(|model| &mut model.files);
    for asset in files.chain(catalog.runtimes.values_mut()) {
        asset.url = asset.url.replace("https://", "https://example.invalid/");
    }
    Assessment {
        cpu: String::new(),
        gpu: String::new(),
        ram: 16 * GIB,
        available: 12 * GIB,
        vram: 8 * GIB,
        disk: 15 * GIB,
        installed_runtime: None,
        use_installed_runtime: true,
        local: Vec::new(),
        models: catalog.models,
        runtime: catalog.runtimes.remove("win-x64-cpu").unwrap(),
        root: dir.to_owned(),
    }
}

#[test]
fn ranks_models_by_purpose_and_memory_and_protects_disk_space() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    for purpose in [Purpose::Chat, Purpose::Coding] {
        let choices = scan.choices(purpose);
        assert!(choices[0].name().contains("7B"));
        assert_eq!(
            choices[0].name().contains("Coder"),
            purpose == Purpose::Coding
        );
    }
    // Without a GPU, the weights have to fit in RAM.
    scan.vram = 0;
    scan.available = 6 * GIB;
    let choices = scan.choices(Purpose::Coding);
    assert!(choices[0].name().contains("1.5B"));
    assert!(scan.problem(&choices[0]).is_none());
    assert!(scan.problem(&choices[1]).is_some());
    scan.disk = GIB;
    assert!(scan.problem(&choices[0]).is_some());
    scan.disk = 20 * GIB;
    scan.available = GIB;
    assert!(scan.problem(&choices[0]).is_some());
}

#[test]
fn recognises_complete_shard_sets_and_rejects_unrelated_files() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("my-model-00001-of-00002.gguf");
    let second = dir.path().join("my-model-00002-of-00002.gguf");
    fs::write(&first, b"GGUF123").unwrap();
    assert!(Local::from_file(first.clone()).is_err());
    fs::write(&second, b"GGUF1234").unwrap();
    assert_eq!(Local::from_file(first.clone()).unwrap().bytes, 15);
    assert!(Local::from_file(second).is_err());
    fs::write(&first, b"other data").unwrap();
    assert!(Local::from_file(first).is_err());
}

#[test]
fn size_estimate_accounts_for_an_interrupted_download() {
    let dir = tempfile::tempdir().unwrap();
    let scan = fixture(dir.path());
    let c = scan.choices(Purpose::Chat).remove(0);
    let Candidate::Catalog(model) = &c else {
        unreachable!()
    };
    let before = scan.download_bytes(&c);
    let files = dir.path().join("models");
    fs::create_dir(&files).unwrap();
    let partial = files.join(format!("{}.part", model.files[0].name));
    fs::write(partial, b"GGUF").unwrap();
    assert_eq!(scan.download_bytes(&c), before - 4);
}

#[tokio::test]
async fn cancelling_or_failing_preflight_keeps_the_last_profile() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("anvil.toml");
    fs::write(&config, b"previous profile").unwrap();
    let mut scan = fixture(dir.path());
    let choice = scan.choices(Purpose::Chat).remove(0);
    let token = anvil_llm::CancellationToken::new();
    token.cancel();
    assert!(
        configure(&scan, &choice, Purpose::Chat, &token, |_| {})
            .await
            .is_err()
    );
    scan.disk = 0;
    assert!(
        configure(
            &scan,
            &choice,
            Purpose::Chat,
            &anvil_llm::CancellationToken::new(),
            |_| {}
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read(config).unwrap(), b"previous profile");
}

#[tokio::test]
async fn an_incompatible_installed_runtime_is_detected_before_any_download() {
    let temp = tempfile::tempdir().unwrap();
    let mut scan = fixture(temp.path());
    let mut config: Config = toml::from_str(include_str!("defaults.toml")).unwrap();
    config.server.binary = temp.path().join(if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    });
    fs::write(&config.server.binary, b"invalid executable").unwrap();
    scan.installed_runtime = find_runtime(Some(&config));
    assert_eq!(
        scan.selected_runtime(),
        Some(config.server.binary.as_path())
    );
    let candidate = scan.choices(Purpose::Chat).remove(0);
    assert_eq!(scan.download_bytes(&candidate), candidate.bytes());
    let result = install::prepare(
        &scan,
        &candidate,
        &anvil_llm::CancellationToken::new(),
        &|_| {},
    )
    .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Use installed llama.cpp")
    );
    assert!(!temp.path().join("models").exists());
    scan.use_installed_runtime = false;
    assert!(scan.download_bytes(&candidate) > candidate.bytes());
}

#[test]
fn scopes_model_discovery_to_ggufs_and_ignores_auxiliary_files() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("quantizations");
    fs::create_dir(&sub).unwrap();
    for name in [
        "model.gguf",
        "mmproj-f16.gguf",
        "partial.gguf.part",
        "embedding.gguf",
    ] {
        fs::write(sub.join(name), b"GGUF...").unwrap();
    }
    let mut models = Vec::new();
    collect_ggufs(dir.path(), 1, &mut models);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].name, "model");
}

/// A model said to be `gib` GiB. Only its header is written.
fn local(dir: &Path, name: &str, gib: f64) -> Local {
    let path = dir.join(format!("{name}.gguf"));
    fs::write(&path, gguf::tests::header(&gguf::tests::QWEN_7B)).unwrap();
    let mut model = Local::from_file(path).unwrap();
    model.bytes = (gib * GIB as f64) as u64;
    model
}

#[test]
fn a_model_that_fits_the_gpu_needs_little_ram() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // A 16 GB card, and 32 GB of RAM with 20 free: a 12.8 GB model is already
    // here. Counting RAM alone, Anvil offered a 4.4 GB download instead.
    (scan.ram, scan.available, scan.vram) = (32 * GIB, 20 * GIB, 14 * GIB + GIB / 5);
    scan.local = vec![local(dir.path(), "gpt-oss-20b", 12.85)];
    for purpose in [Purpose::Chat, Purpose::Coding] {
        let best = scan.choices(purpose).remove(0);
        assert_eq!(best.name(), "gpt-oss-20b");
        assert_eq!(scan.problem(&best), None);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(scan.fit(&best), "fits on the GPU");
    }
    // Another program has the GPU, and the weights don't fit in RAM either:
    // the small model is the one that stays quick without a GPU.
    scan.vram = GIB;
    let choices = scan.choices(Purpose::Chat);
    assert_eq!(choices[0].name(), "Qwen2.5-1.5B-Instruct");
    assert!(scan.problem(choices.last().unwrap()).is_some());
}

#[test]
fn the_context_grows_with_the_memory_beside_the_weights() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    let model = local(dir.path(), "qwen-7b", 4.4);
    let first = |scan: &Assessment| trials(scan, &model)[0];
    // Its cache takes 1.75 GiB for 32K tokens.
    assert_eq!(first(&scan), Trial::Automatic { ctx: 32768 });
    scan.vram = 7 * GIB;
    assert_eq!(first(&scan), Trial::Automatic { ctx: 16384 });
    // Full: llama.cpp moves a layer out rather than leave no room for a task.
    scan.vram = 5 * GIB + GIB / 2;
    assert_eq!(first(&scan), Trial::Automatic { ctx: 8192 });
    // No GPU: a long prompt would take minutes to read.
    scan.vram = 0;
    assert_eq!(first(&scan), Trial::Automatic { ctx: 8192 });
    let last = trials(&scan, &model).pop();
    assert_eq!(last, Some(Trial::CpuOnly { ctx: 4096 }));
    // Too little RAM to hold it without the GPU: don't even try.
    (scan.vram, scan.available) = (8 * GIB, 6 * GIB);
    assert_eq!(
        trials(&scan, &model),
        [
            Trial::Automatic { ctx: 32768 },
            Trial::Automatic { ctx: 4096 }
        ]
    );
}

#[test]
fn your_own_settings_for_a_model_are_tried_first() {
    let dir = tempfile::tempdir().unwrap();
    let scan = fixture(dir.path());
    let mut config: Config = toml::from_str(include_str!("defaults.toml")).unwrap();
    let mut mine = profile(
        &local(dir.path(), "mine", 1.0),
        Trial::Automatic { ctx: 131072 },
        Purpose::Chat,
        GIB,
    );
    mine.cache_type_k = Some("q8_0".into());
    mine.reasoning_effort = Some("low".into());
    mine.temperature = Some(1.0);
    // An earlier setup measured the same file. "local-chat" sorts before
    // "mine", but what you wrote goes first.
    let mut measured = mine.clone();
    measured.ctx_size = Some(4096);
    config.profiles.insert("local-chat".into(), measured);
    config.profiles.insert("mine".into(), mine);
    let found = configured(&config);
    let model = &found[0];
    assert_eq!(trials(&scan, model)[0], Trial::Yours);
    let kept = profile(model, Trial::Yours, Purpose::Coding, GIB);
    assert_eq!(kept.ctx_size, Some(131072));
    assert_eq!(kept.cache_type_k.as_deref(), Some("q8_0"));
    // If they don't work here, the sampling is still yours.
    let fallback = profile(model, trials(&scan, model)[1], Purpose::Coding, GIB);
    assert_eq!(fallback.cache_type_k, None);
    assert_eq!(fallback.temperature, Some(1.0));
    assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));
    // The measured one is measured again, not kept.
    assert_ne!(trials(&scan, &found[1])[0], Trial::Yours);
}

#[test]
fn setup_repairs_a_broken_settings_file_and_keeps_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("anvil.toml");
    fs::write(&path, "profile = 3").unwrap();
    let model = local(root, "new", 1.0);
    let made = |purpose| {
        let profile = profile(&model, Trial::Automatic { ctx: 8192 }, purpose, GIB);
        configuration(root, Path::new("llama-server"), profile, purpose).unwrap()
    };
    let config = made(Purpose::Chat);
    assert_eq!(config.agent.reply_max_tokens, 2048);
    assert_eq!(config.context.budget_tokens, 6144);
    assert!(config.route.is_none());
    assert_eq!(save(root, &config).unwrap(), path);
    let copy = fs::read_to_string(root.join("anvil.unreadable.toml")).unwrap();
    assert_eq!(copy, "profile = 3");
    // The second purpose joins the first.
    let both = made(Purpose::Coding);
    assert_eq!(both.profiles.len(), 2);
    assert!(both.route.is_some());
    save(root, &both).unwrap();
    // A deleted model leaves with its profile.
    let gone = root.join("gone.gguf");
    let mut stale = both.clone();
    stale.profiles.get_mut("local-chat").unwrap().model_path = Some(gone);
    save(root, &stale).unwrap();
    let config = made(Purpose::Coding);
    assert_eq!(config.profiles.len(), 1);
    assert!(config.route.is_none());
}

#[test]
fn setup_opens_by_itself_only_without_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let mut config: Config = toml::from_str(include_str!("defaults.toml")).unwrap();
    let server = dir.path().join(if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    });
    fs::write(&server, b"").unwrap();
    config.server.binary = server;
    assert!(!has_model(&config));
    let model = local(dir.path(), "here", 1.0);
    let mut profile = profile(&model, Trial::Automatic { ctx: 8192 }, Purpose::Chat, GIB);
    profile.model_path = Some(dir.path().join("elsewhere.gguf"));
    config.profiles.insert("a".into(), profile.clone());
    assert!(!has_model(&config));
    profile.model_path = Some(model.path);
    config.profiles.insert("b".into(), profile);
    assert!(has_model(&config));
}

#[test]
fn outside_programs_are_read_correctly() {
    let two = "1024, NVIDIA T400\n14551, NVIDIA GeForce RTX 5060 Ti\n";
    assert_eq!(
        nvidia_free(two),
        Some(("NVIDIA GeForce RTX 5060 Ti".to_owned(), 14551 << 20))
    );
    assert_eq!(nvidia_free("No devices were found"), None);
    let dir = Path::new("models");
    let library = dir.join("manifests/registry.ollama.ai/library");
    assert_eq!(
        ollama_manifest(dir, "gpt-oss:20b"),
        library.join("gpt-oss").join("20b")
    );
    assert_eq!(
        ollama_manifest(dir, "phi"),
        library.join("phi").join("latest")
    );
    assert_eq!(
        ollama_manifest(dir, "me/mine:1"),
        dir.join("manifests/registry.ollama.ai/me/mine/1")
    );
}
