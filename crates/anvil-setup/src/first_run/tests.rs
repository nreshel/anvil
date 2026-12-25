use super::computer::*;
use super::probe::{Ahead, Trial, answered, configuration, profile, save, trials};
use super::*;

/// A model as it's in the list, with files of these sizes.
fn listed(name: &str, points: f64, shape: gguf::Shape, files: &[(&str, f64)]) -> Model {
    let rating = Rating {
        points,
        judges: vec!["Arena".into()],
        ranked: true,
    };
    let asset = |quant: &str, gib: f64| Asset {
        name: format!("{name}-{quant}.gguf"),
        bytes: (gib * GIB as f64) as u64,
        sha256: "0".repeat(64),
        // No test here may download a model, even if the code it tests goes wrong.
        url: "https://example.invalid/model.gguf".into(),
    };
    let files = files.iter().map(|(quant, gib)| Files {
        quant: (*quant).into(),
        parts: vec![asset(quant, *gib)],
    });
    Model {
        name: name.into(),
        license: "apache-2.0".into(),
        page: String::new(),
        shape,
        chat: rating.clone(),
        coding: rating,
        files: files.collect(),
        mtp: None,
        mmproj: None,
    }
}

fn plain() -> gguf::Shape {
    gguf::Shape {
        cache_per_token: 32768,
        trained_context: Some(32768),
        ..Default::default()
    }
}

/// A laptop with an 8 GB card, and three models to choose from.
fn fixture(dir: &Path) -> Assessment {
    let experts = gguf::Shape {
        expert_share: 0.9,
        experts_used: 0.0625,
        ..plain()
    };
    Assessment {
        cpu: String::new(),
        gpu: String::new(),
        ram: 16 * GIB,
        available: 12 * GIB,
        closable: None,
        vram: 8 * GIB,
        gpu_speed: gpu_speed(8 * GIB),
        // On a Mac it's the GPU's memory too, and faster.
        ram_speed: if UNIFIED { gpu_speed(8 * GIB) } else { 60e9 },
        measured: BTreeMap::new(),
        correction: 1.0,
        measured_overhead: None,
        failed: Vec::new(),
        engine: String::new(),
        disk: 25 * GIB,
        installed_runtime: None,
        installed_is_current: true,
        use_installed_runtime: None,
        local: Vec::new(),
        list: List {
            built: "2026-12-10".into(),
            models: vec![
                listed(
                    "Large 27B",
                    1480.0,
                    plain(),
                    &[("Q8_0", 27.0), ("Q4_K_M", 16.0)],
                ),
                listed(
                    "Mixture 26B",
                    1440.0,
                    experts,
                    &[("Q8_0", 25.0), ("Q4_K_M", 13.0)],
                ),
                listed(
                    "Middle 9B",
                    1330.0,
                    plain(),
                    &[("Q8_0", 8.9), ("Q4_K_M", 5.4)],
                ),
                listed(
                    "Small 2B",
                    1230.0,
                    plain(),
                    &[("Q8_0", 1.9), ("Q4_K_M", 1.2)],
                ),
            ],
            known: [
                ("gptoss20b".to_owned(), [1290.0, 1310.0]),
                ("tiny1b".to_owned(), [1000.0, 1000.0]),
            ]
            .into(),
        },
        runtime: Some(Asset {
            name: "llama.zip".into(),
            bytes: GIB / 32,
            sha256: "0".repeat(64),
            url: "https://example.invalid/download/b13056/llama.zip".into(),
        }),
        root: dir.to_owned(),
        phone: false,
    }
}

/// This context, kept in 16 bits or in 8.
fn with(ctx: u32, compact: bool) -> Trial {
    Trial::Automatic(Setting {
        ctx,
        kv: if compact { Kv::Q8 } else { Kv::Full },
        apart: false,
        big_batch: false,
    })
}

fn server(path: &Path) -> install::Runtime {
    install::Runtime {
        path: path.to_owned(),
        options: "--cache-ram 512".into(),
        mtp: true,
    }
}

/// The name and compression of the first choice.
fn best(scan: &Assessment, purpose: Purpose) -> String {
    match scan.choices(purpose).remove(0) {
        Candidate::Existing(model) => model.name,
        Candidate::Download(model) => format!("{} {}", model.name, model.quant),
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn the_best_model_is_the_one_that_is_good_and_quick_here() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // The mixture's experts fit in RAM, and it stays quick.
    assert_eq!(best(&scan, Purpose::Coding), "Mixture 26B Q4_K_M");
    // Not with other programs open: the largest one on the GPU.
    scan.available = 6 * GIB;
    assert_eq!(best(&scan, Purpose::Coding), "Middle 9B Q4_K_M");
    // Without a GPU, waiting for the 9B costs more than it's better.
    (scan.vram, scan.ram_speed) = (0, 25e9);
    assert_eq!(best(&scan, Purpose::Coding), "Small 2B Q4_K_M");
    // A large card takes the best one. Its larger file is hardly better, and
    // 11 GB more to download.
    (scan.vram, scan.gpu_speed) = (32 * GIB, gpu_speed(32 * GIB));
    scan.available = 12 * GIB;
    assert_eq!(best(&scan, Purpose::Coding), "Large 27B Q4_K_M");
    // Of a small model, less compression costs little.
    scan.list.models.retain(|model| model.name == "Small 2B");
    assert_eq!(best(&scan, Purpose::Coding), "Small 2B Q8_0");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn of_two_models_about_as_good_the_faster_one_wins() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.gpu_speed) = (24 * GIB, gpu_speed(24 * GIB));
    let experts = scan.list.models[1].shape;
    let models = |slow: f64, quick: f64| {
        vec![
            listed("Slow 14B", slow, plain(), &[("Q4_K_M", 8.0)]),
            listed("Quick 14B A1B", quick, experts, &[("Q4_K_M", 8.0)]),
        ]
    };
    scan.list.models = models(1403.0, 1400.0);
    assert_eq!(best(&scan, Purpose::Coding), "Quick 14B A1B Q4_K_M");
    // Clearly better is worth more than speed.
    scan.list.models = models(1420.0, 1400.0);
    assert_eq!(best(&scan, Purpose::Coding), "Slow 14B Q4_K_M");
}

/// The list that comes with Anvil, on computers people have. It changes with
/// every release, so this holds it to what must stay true.
#[test]
fn ordinary_computers_get_a_usable_first_choice() {
    let dir = tempfile::tempdir().unwrap();
    let runtimes: Runtimes = serde_json::from_str(include_str!("runtimes.json")).unwrap();
    let mut scan = fixture(dir.path());
    scan.list = list::current(dir.path(), false, &runtimes.architectures).unwrap();
    scan.disk = 100 * GIB;
    // RAM and graphics memory in GiB, and RAM speed in GB/s.
    let computers: &[(u64, u64, f64)] = if UNIFIED {
        &[
            (8, 0, 60.0),
            (16, 0, 100.0),
            (24, 0, 120.0),
            (36, 0, 150.0),
            (64, 0, 400.0),
        ]
    } else {
        &[
            (8, 0, 20.0),
            (16, 0, 35.0),
            (16, 4, 35.0),
            (16, 8, 50.0),
            (32, 0, 75.0),
            (32, 12, 75.0),
            (32, 16, 75.0),
            (64, 24, 80.0),
            (128, 32, 80.0),
        ]
    };
    for &(ram, vram, speed) in computers {
        // macOS itself leaves about half of 8 GB.
        let free = if UNIFIED { 50 } else { 65 };
        (scan.ram, scan.available) = (ram * GIB, ram * GIB * free / 100);
        (scan.vram, scan.gpu_speed) = (vram * GIB * 9 / 10, gpu_speed(vram * GIB));
        scan.ram_speed = speed * 1e9;
        for purpose in [Purpose::Chat, Purpose::Coding] {
            let first = scan.choices(purpose).remove(0);
            let outlook = scan.outlook(&first, purpose);
            println!(
                "{ram} GB, card {vram} GB, {purpose:?}: {} {:.1} GiB {outlook:?}",
                best(&scan, purpose),
                first.bytes() as f64 / GIB as f64,
            );
            assert_eq!(scan.problem(&first), None);
            // About as fast as people read.
            assert!(outlook.speed > 5.0);
        }
    }
}

#[test]
fn what_doesnt_fit_comes_last_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.available) = (0, 6 * GIB);
    let choices = scan.choices(Purpose::Chat);
    assert_eq!(scan.problem(&choices[0]), None);
    let last = choices.last().unwrap();
    assert!(scan.problem(last).unwrap().contains("memory"));
    // Its smallest file: that one comes closest to fitting.
    assert!(matches!(last, Candidate::Download(model) if model.quant == "Q4_K_M"));
    scan.disk = GIB;
    assert!(scan.problem(&choices[0]).unwrap().contains("disk"));
}

/// You can download a model before closing other programs, so it's the version
/// you'd want then, not the smallest.
#[test]
fn what_needs_memory_is_offered_as_it_would_run_with_others_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.available) = (0, 3 * GIB);
    for purpose in [Purpose::Chat, Purpose::Coding] {
        let quants = |scan: &Assessment| -> Vec<_> {
            let choices = scan.choices(purpose);
            let files = choices.into_iter().map(|choice| match choice {
                Candidate::Download(model) => (model.name, model.quant),
                Candidate::Existing(model) => (model.name, String::new()),
            });
            files.collect()
        };
        assert!(
            scan.choices(purpose)
                .iter()
                .all(|c| matches!(scan.obstacle(c), Some(Obstacle::Memory(_))))
        );
        assert_eq!(quants(&scan), quants(&scan.idle()));
    }
}

#[test]
fn the_memory_your_apps_use_decides_whether_closing_them_helps() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.available) = (0, 5 * GIB);
    let model = Candidate::Existing(local(dir.path(), "model", 6.0));
    let Some(Obstacle::Memory(missing)) = scan.obstacle(&model) else {
        panic!("6 GiB should fit with other programs closed");
    };
    scan.closable = Some(missing);
    assert_eq!(scan.obstacle(&model), Some(Obstacle::Memory(missing)));
    assert_eq!(scan.idle().obstacle(&model), None);
    // The apps use less than it lacks: closing them all wouldn't do.
    scan.closable = Some(missing - 1);
    assert_eq!(scan.obstacle(&model), Some(Obstacle::Scarce(missing)));
    assert_eq!(scan.idle().obstacle(&model), Some(Obstacle::Scarce(1)));
    // What they use isn't counted twice.
    assert_eq!(scan.idle().idle().available, scan.idle().available);
    // What would run then comes before what wouldn't, however good that is.
    let runs = |candidate: &Candidate| scan.idle().problem(candidate).is_none();
    let choices: Vec<bool> = scan.choices(Purpose::Chat).iter().map(runs).collect();
    assert!(choices.contains(&true));
    assert!(choices.is_sorted_by(|a, b| a >= b), "{choices:?}");
    let better = scan.out_of_reach(Purpose::Chat);
    assert!(better.is_none_or(|(better, _)| runs(&better)));
}

#[cfg(unix)]
#[tokio::test]
async fn a_model_can_be_downloaded_before_there_is_memory_for_it() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // A model file that's complete already, so nothing is fetched.
    fs::create_dir(dir.path().join("models")).unwrap();
    let file = local(&dir.path().join("models"), "Huge", 0.1).path;
    let bytes = fs::read(&file).unwrap();
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut model = listed("Huge", 1500.0, plain(), &[("Q4_K_M", 0.0)]);
    let asset = &mut model.files[0].parts[0];
    asset.name = "Huge.gguf".into();
    (asset.bytes, asset.sha256) = (bytes.len() as u64, sha256);
    // It has the options Anvil uses, and can't do more.
    let server = dir.path().join("llama-server");
    let options = "--model --ctx-size --parallel --jinja --flash-attn --n-gpu-layers --fit";
    fs::write(&server, format!("#!/bin/sh\necho '{options}'\n")).unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o755)).unwrap();
    scan.installed_runtime = Some(server);
    // Far more than this computer has free, and less than it has.
    (scan.ram, scan.available, scan.vram) = (1 << 60, 0, 0);
    model.shape.cache_per_token = (1 << 59) / 4096;
    let choice = Candidate::Download(Download::new(&model, &model.files[0]));
    assert!(matches!(scan.obstacle(&choice), Some(Obstacle::Memory(_))));

    let token = anvil_llm::CancellationToken::new();
    let tested = configure(&scan, &choice, Purpose::Chat, &token, |_| {}).await;
    assert!(tested.err().unwrap().to_string().contains("memory"));
    let path = download(&scan, &choice, &token, |_| {}).await.unwrap();
    assert_eq!(path, file);
    // Nothing was tested, so nothing is set up.
    assert!(!dir.path().join("anvil.toml").exists());

    scan.disk = 0;
    let full = download(&scan, &choice, &token, |_| {}).await;
    let full = format!("{:#}", full.unwrap_err());
    assert!(full.contains("disk"), "{full}");
}

#[test]
fn what_keeps_a_model_from_running_is_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.available) = (0, 5 * GIB);
    // Nothing runs with more memory than this, whatever is closed.
    let most = scan.most_ram();
    assert!(scan.spare_ram() < most && most < scan.ram);
    let obstacle = |scan: &Assessment, gib: f64| {
        scan.obstacle(&Candidate::Existing(local(dir.path(), "model.gguf", gib)))
    };
    assert_eq!(obstacle(&scan, 0.5), None);
    let Some(Obstacle::Memory(missing)) = obstacle(&scan, 6.0) else {
        panic!("6 GiB should fit with other programs closed");
    };
    assert_eq!(obstacle(&scan, 15.0), Some(Obstacle::TooLarge));
    // Exactly that much more is enough.
    scan.available += missing - 1;
    assert_eq!(obstacle(&scan, 6.0), Some(Obstacle::Memory(1)));
    scan.available += 1;
    assert_eq!(obstacle(&scan, 6.0), None);
    scan.disk = 0;
    assert_eq!(obstacle(&scan, 6.0), Some(Obstacle::Disk));
}

#[test]
fn a_model_that_is_here_wins_unless_a_download_is_clearly_better() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.list.models.retain(|model| model.name == "Middle 9B");
    // 1310 and here, against 1330 less what compression costs.
    scan.local = vec![local(dir.path(), "gpt-oss-20b-MXFP4", 5.0)];
    assert_eq!(best(&scan, Purpose::Coding), "gpt-oss-20b-MXFP4");
    // A tiny one that happens to be here, and one nobody has ranked.
    for name in ["tiny-1b", "my-own-model"] {
        scan.local = vec![local(dir.path(), name, 1.0)];
        assert_eq!(best(&scan, Purpose::Coding), "Middle 9B Q4_K_M", "{name}");
        assert_eq!(scan.choices(Purpose::Coding).len(), 2);
    }
    // The listed file itself, from an earlier setup: not offered twice.
    scan.local = vec![local(dir.path(), "Middle 9B-Q4_K_M", 5.4)];
    let choices = scan.choices(Purpose::Coding);
    assert_eq!(choices.len(), 1);
    assert!(choices[0].existing());
}

#[test]
fn a_model_has_one_file_name_before_and_after_its_download() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.list.models.retain(|model| model.name == "Middle 9B");
    let download = scan.choices(Purpose::Coding).remove(0);
    assert_eq!(download.file_name(), Some("Middle 9B-Q4_K_M.gguf"));
    scan.local = vec![local(dir.path(), "Middle 9B-Q4_K_M", 5.4)];
    let here = scan.choices(Purpose::Coding).remove(0);
    assert!(here.existing());
    assert_eq!(here.file_name(), download.file_name());
}

#[test]
fn a_model_that_failed_is_remembered_for_its_purpose_and_llama_cpp() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.list.models.retain(|model| model.name == "Middle 9B");
    let model = scan.choices(Purpose::Chat).remove(0);
    assert!(!scan.failed(&model, Purpose::Chat));
    // As `configure` notes it, and the next start of Anvil reads it.
    let failed = scan.failure(&model, Purpose::Chat).unwrap();
    failures::record(dir.path(), failed).unwrap();
    scan.failed = failures::read(dir.path());
    assert!(scan.failed(&model, Purpose::Chat));
    assert!(!scan.failed(&model, Purpose::Coding));
    // Once it's downloaded, it's the same model.
    scan.local = vec![local(dir.path(), "Middle 9B-Q4_K_M", 5.4)];
    let here = scan.choices(Purpose::Chat).remove(0);
    assert!(here.existing() && scan.failed(&here, Purpose::Chat));
    // With another llama.cpp it may well pass: that one is tried.
    let mut installed = scan.clone();
    installed.installed_runtime = Some(dir.path().join("llama-server"));
    installed.use_installed_runtime = Some(true);
    assert!(!installed.failed(&here, Purpose::Chat));
    // A note taken in while the window is open counts at once.
    scan.failed.clear();
    scan.note_failed(&here, Purpose::Chat);
    assert!(scan.failed(&model, Purpose::Chat));
    // It passed after all.
    failures::clear(dir.path(), here.file_name().unwrap(), Purpose::Chat).unwrap();
    scan.failed = failures::read(dir.path());
    assert!(!scan.failed(&here, Purpose::Chat));
}

#[test]
fn a_model_that_failed_its_check_says_so_as_before() {
    let failed = anyhow::Error::from(probe::ModelFailed {
        failure: "The model did not answer a simple question correctly".into(),
        runtime_hint: "",
    });
    assert!(failed.is::<ModelFailed>());
    assert_eq!(
        failed.to_string(),
        "Model setup failed: The model did not answer a simple question correctly. Try a \
         smaller model or another model for this purpose."
    );
}

#[test]
fn the_estimate_matches_a_measured_computer() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // gpt-oss-20b on an RTX 5060 Ti: 89 to 94 tokens/s (LEARNING.md).
    (scan.vram, scan.gpu_speed) = (15 * GIB, gpu_speed(16 * GIB));
    let mut model = local(dir.path(), "gpt-oss-20b", 12.85);
    let shape = model.about.shape.as_mut().unwrap();
    (shape.expert_share, shape.experts_used) = (0.914, 0.125);
    (shape.cache_per_token, shape.cache_fixed) = (24576, 15_728_640);
    if UNIFIED {
        // All memory is the GPU's there.
        (scan.ram, scan.available) = (24 * GIB, 18 * GIB);
        scan.ram_speed = scan.gpu_speed;
    }
    let outlook = scan.outlook(&Candidate::Existing(model), Purpose::Coding);
    assert_eq!(outlook.place, Place::Gpu);
    assert!((80.0..100.0).contains(&outlook.speed), "{outlook:?}");
    assert!(ram_speed() > 1e9);
}

#[test]
fn tables_stay_in_ram() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // 9 GiB of which 4 are tables: the rest fits on an 8 GB card.
    let mut model = local(dir.path(), "tables", 9.0);
    model.about.shape.as_mut().unwrap().table_share = 4.0 / 9.0;
    let candidate = Candidate::Existing(model);
    if UNIFIED {
        // Where the GPU's memory is RAM, all of it does.
        scan.available = 11 * GIB;
        assert!(scan.problem(&candidate).is_some());
        return;
    }
    assert_eq!(scan.problem(&candidate), None);
    assert_eq!(scan.outlook(&candidate, Purpose::Chat).place, Place::Gpu);
    // But the tables need RAM, however large the card.
    (scan.vram, scan.available) = (24 * GIB, 7 * GIB);
    assert!(scan.problem(&candidate).is_some());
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
    let Candidate::Download(model) = &c else {
        unreachable!()
    };
    let before = scan.download_bytes(&c);
    let files = dir.path().join("models");
    fs::create_dir(&files).unwrap();
    let partial = files.join(model.files[0].partial());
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
    let candidate = scan.choices(Purpose::Chat).remove(0);
    assert_eq!(
        scan.selected_runtime(&candidate),
        Some(config.server.binary.as_path())
    );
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
    scan.use_installed_runtime = Some(false);
    assert!(scan.download_bytes(&candidate) > candidate.bytes());
    // An older one may not know a new model, but runs those you have.
    (scan.use_installed_runtime, scan.installed_is_current) = (None, false);
    assert_eq!(scan.selected_runtime(&candidate), None);
    let yours = Candidate::Existing(local(temp.path(), "yours", 1.0));
    assert!(scan.selected_runtime(&yours).is_some());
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
        "mtp-model.gguf",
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
    fs::write(
        &path,
        gguf::tests::header("qwen2", "", gguf::tests::QWEN_7B),
    )
    .unwrap();
    let mut model = Local::from_file(path).unwrap();
    model.bytes = (gib * GIB as f64) as u64;
    model
}

#[test]
#[cfg(not(target_os = "macos"))]
fn the_settings_suit_the_memory_beside_the_weights() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    let model = local(dir.path(), "qwen-7b", 4.4);
    let all = |scan: &Assessment| trials(scan, &model, Purpose::Coding, None);
    // 32K tokens take 1.75 GiB, or 0.93 in 8 bits.
    assert_eq!(all(&scan)[0], with(32768, false));
    scan.vram = 7 * GIB;
    assert_eq!(all(&scan)[0], with(32768, true));
    // Full: a shorter context keeps more of the model on the GPU.
    scan.vram = 5 * GIB + GIB / 2;
    assert_eq!(all(&scan)[0], with(16384, true));
    // No GPU: a long prompt would take minutes to read.
    scan.vram = 0;
    assert_eq!(all(&scan)[0], with(8192, false));
    assert_eq!(all(&scan).pop(), Some(Trial::CpuOnly { ctx: 4096 }));
    // Too little RAM to hold it without the GPU: don't even try.
    (scan.vram, scan.available) = (8 * GIB, 5 * GIB);
    assert_eq!(all(&scan), [with(32768, false), with(4096, false)]);
}

#[test]
#[cfg(not(target_os = "macos"))]
fn experts_in_ram_leave_the_gpu_to_a_long_context() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.available = 14 * GIB;
    // 13 GiB on an 8 GB card. Layers in RAM make every token wait for it.
    let mut model = local(dir.path(), "mixture", 13.0);
    let plan = |model: &Local| {
        let shape = model.about.shape.as_ref();
        scan.plan(model.bytes, shape, Purpose::Coding)
    };
    let slow = plan(&model);
    let shape = model.about.shape.as_mut().unwrap();
    (shape.expert_share, shape.experts_used) = (0.9, 0.0625);
    let quick = plan(&model);
    assert!(quick.speed > 4.0 * slow.speed, "{quick:?}, {slow:?}");
    assert_eq!(quick.setting.ctx, 32768);
}

/// What llama.cpp's own calculation (`llama-fit-params`) said on a 16 GB card
/// with 15010 MiB free.
#[test]
#[cfg(not(target_os = "macos"))]
fn the_memory_needed_matches_llama_cpp() {
    const MIB: f64 = (1 << 20) as f64;
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.vram = 15010 << 20;
    let inkling = gguf::Shape {
        cache_per_token: 32768,
        cache_fixed: 243 << 20,
        ..Default::default()
    };
    let qwen4 = gguf::Shape {
        cache_per_token: 20480,
        cache_fixed: 223 << 20,
        table_share: 0.403,
        ..Default::default()
    };
    for (shape, bytes, compact, expected) in [
        (inkling, 15_733_756_512, false, 3211.0),
        (inkling, 15_733_756_512, true, 2583.0),
        (qwen4, 36_078_191_648, false, 21380.0),
        (qwen4, 36_078_191_648, true, 20948.0),
    ] {
        let setting = Setting {
            ctx: 32768,
            kv: if compact { Kv::Q8 } else { Kv::Full },
            apart: false,
            big_batch: false,
        };
        let ram = scan.ram_for(bytes, Some(&shape), setting) - scan.overhead();
        let ram = ram as f64 / MIB;
        assert!((ram - expected).abs() < 512.0, "{ram:.0}, not {expected}");
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_better_model_just_out_of_reach_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    // The best one fits: nothing to say.
    assert!(scan.out_of_reach(Purpose::Coding).is_none());
    scan.available = 6 * GIB;
    let (better, missing) = scan.out_of_reach(Purpose::Coding).unwrap();
    assert_eq!(better.name(), "Mixture 26B");
    assert!((GIB..6 * GIB).contains(&missing), "{missing}");
    // It's still in the list, but one this computer could never hold isn't.
    let names = |scan: &Assessment| -> Vec<String> {
        let choices = scan.choices(Purpose::Coding);
        choices.iter().map(|c| c.name().to_owned()).collect()
    };
    assert!(names(&scan).contains(&"Mixture 26B".to_owned()));
    (scan.ram, scan.vram, scan.available) = (8 * GIB, 0, 5 * GIB);
    assert!(!names(&scan).contains(&"Mixture 26B".to_owned()));
}

#[test]
fn a_servers_memory_is_limited_with_the_options_it_has() {
    let new = "--cache-ram N --ctx-checkpoints N --load-mode MODE";
    let both = "--cache-ram 512 --ctx-checkpoints 4";
    if cfg!(windows) {
        assert_eq!(install::limits(new), format!("{both} --load-mode none"));
        assert_eq!(install::limits("--mmap, --no-mmap"), "--no-mmap");
    } else {
        assert_eq!(install::limits(new), both);
    }
    assert_eq!(install::limits("--model FNAME"), "");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_file_you_choose_is_tuned_like_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.list.models[1].shape.table_share = 0.05;
    let choose = |scan: &Assessment, name: &str| {
        let path = local(dir.path(), name, 1.0).path;
        let Candidate::Existing(mut model) = scan.model_at(path).unwrap() else {
            unreachable!()
        };
        model.bytes = (4.4 * GIB as f64) as u64;
        model
    };
    // Nobody knows this one: its header says what it needs.
    let own = choose(&scan, "my-own-model");
    let first = |scan: &Assessment, model: &Local| trials(scan, model, Purpose::Coding, None)[0];
    assert_eq!(first(&scan, &own), with(32768, false));
    scan.vram = 7 * GIB;
    assert_eq!(first(&scan, &own), with(32768, true));
    let candidate = Candidate::Existing(own);
    assert!(scan.rating(&candidate, Purpose::Coding).is_none());
    scan.available = 2 * GIB;
    assert!(scan.problem(&candidate).unwrap().contains("memory"));
    // Of one in the list, the list knows more than its header.
    let tables = |model: Local| model.about.shape.unwrap().table_share;
    assert!(tables(choose(&scan, "Mixture-26B-Q4_K_M")) > 0.0);
}

#[test]
fn a_wrong_answer_is_told_from_a_broken_server() {
    use anvil_llm::{LlmError, StructuredError};
    assert!(answered(&anyhow::anyhow!("Coding check: wrong")));
    let mismatch = StructuredError::Schema("bad".into());
    assert!(answered(&mismatch.into()));
    assert!(!answered(&LlmError::EndedEarly.into()));
    assert!(!answered(
        &StructuredError::Llm(LlmError::EndedEarly).into()
    ));
}

#[test]
fn a_models_own_settings_are_respected() {
    let dir = tempfile::tempdir().unwrap();
    let scan = fixture(dir.path());
    let mut model = local(dir.path(), "model", 1.0);
    let made = |model: &Local| {
        let trial = with(8192, false);
        let made = profile(model, trial, Purpose::Coding, GIB);
        (made.temperature, made.top_p, made.reasoning_effort)
    };
    assert_eq!(made(&model), (Some(0.2), Some(0.9), None));
    model.about.brings_sampling = true;
    model.about.thinking.levels = ["low", "high"].map(str::to_string).into();
    assert_eq!(made(&model), (None, None, Some("low".into())));
    // Without a template it can't be used, unless your settings name one.
    model.about.no_template = true;
    let problem = |model: &Local| scan.problem(&Candidate::Existing(model.clone()));
    assert!(problem(&model).unwrap().contains("template"));
    assert!(Candidate::Existing(model.clone()).needs_another_copy());
    let mut yours = profile(&model, Trial::Yours, Purpose::Chat, GIB);
    yours.chat_template_file = Some("template.jinja".into());
    model.settings = Some(Box::new(yours));
    assert_eq!(problem(&model), None);
    assert!(!Candidate::Existing(model).needs_another_copy());
}

#[test]
fn your_own_settings_for_a_model_are_tried_first() {
    let dir = tempfile::tempdir().unwrap();
    let scan = fixture(dir.path());
    let mut config: Config = toml::from_str(include_str!("defaults.toml")).unwrap();
    let mut mine = profile(
        &local(dir.path(), "mine", 1.0),
        with(131_072, false),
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
    assert_eq!(trials(&scan, model, Purpose::Coding, None)[0], Trial::Yours);
    let kept = profile(model, Trial::Yours, Purpose::Coding, GIB);
    assert_eq!(kept.ctx_size, Some(131072));
    assert_eq!(kept.cache_type_k.as_deref(), Some("q8_0"));
    // If they don't work here, the sampling is still yours.
    let fallback = profile(
        model,
        trials(&scan, model, Purpose::Coding, None)[1],
        Purpose::Coding,
        GIB,
    );
    assert_eq!(fallback.cache_type_k, None);
    assert_eq!(fallback.temperature, Some(1.0));
    assert_eq!(fallback.reasoning_effort.as_deref(), Some("low"));
    // The measured one is measured again, not kept.
    assert_ne!(
        trials(&scan, &found[1], Purpose::Coding, None)[0],
        Trial::Yours
    );
}

/// The file that guesses ahead for a model.
fn mtp_file(bytes: u64) -> Asset {
    Asset {
        name: "mtp-model.gguf".into(),
        bytes,
        sha256: "0".repeat(64),
        url: "https://example.invalid/mtp-model.gguf".into(),
    }
}

#[test]
fn a_file_that_guesses_ahead_is_downloaded_too_if_the_disk_has_room() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    let mut model = local(dir.path(), "model", 1.0);
    let plain = Candidate::Existing(model.clone());
    assert!(!plain.mtp());
    let runtime = scan.download_bytes(&plain);
    model.mtp = Some(mtp_file(GIB / 2));
    let candidate = Candidate::Existing(model.clone());
    assert!(candidate.mtp());
    assert_eq!(scan.mtp_bytes(&candidate), GIB / 2);
    assert_eq!(scan.download_bytes(&candidate), runtime + GIB / 2);
    // It doesn't count as the model's size, and never keeps it from running.
    assert_eq!(candidate.bytes(), GIB);
    scan.disk = runtime + GIB;
    assert_eq!(scan.mtp_bytes(&candidate), 0);
    assert_eq!(scan.problem(&candidate), None);
    // A model that has the layers itself needs no file.
    scan.disk = 25 * GIB;
    model.about.shape.as_mut().unwrap().mtp = true;
    let built_in = Candidate::Existing(model);
    assert!(built_in.mtp());
    assert_eq!(scan.mtp_bytes(&built_in), 0);
}

#[test]
fn a_model_that_sees_brings_its_projector_if_the_disk_has_room() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    let mut model = local(dir.path(), "model", 1.0);
    let plain = Candidate::Existing(model.clone());
    assert!(!plain.sees());
    let runtime = scan.download_bytes(&plain);
    model.mmproj = Some(Asset {
        name: "mmproj-F16.gguf".into(),
        bytes: GIB / 2,
        sha256: "0".repeat(64),
        url: "https://example.invalid/mmproj-F16.gguf".into(),
    });
    let candidate = Candidate::Existing(model);
    assert!(candidate.sees());
    assert_eq!(scan.mmproj_bytes(&candidate), GIB / 2);
    assert_eq!(scan.download_bytes(&candidate), runtime + GIB / 2);
    // A phone's app reads pictures too.
    scan.phone = true;
    assert!(scan.mmproj_to_get(&candidate).is_some());
    scan.phone = false;
    // It isn't the model's size, and never keeps it from running.
    assert_eq!(candidate.bytes(), GIB);
    scan.disk = runtime + GIB;
    assert_eq!(scan.mmproj_bytes(&candidate), 0);
    assert_eq!(scan.problem(&candidate), None);
}

#[test]
fn guessing_ahead_is_tried_where_it_can_work_and_kept_if_its_faster() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("mtp-model.gguf");
    fs::write(&file, vec![0; 1000]).unwrap();
    let prepared = |runtime: bool, built_in: bool, file: Option<&PathBuf>| {
        let mut model = local(root, "model", 1.0);
        model.about.shape.as_mut().unwrap().mtp = built_in;
        let mut prepared = install::Prepared {
            runtime: server(Path::new("llama-server")),
            model,
            mtp_file: file.cloned(),
            mmproj_file: None,
        };
        prepared.runtime.mtp = runtime;
        prepared
    };
    let of = |runtime, built_in, file| Ahead::of(&prepared(runtime, built_in, file));
    assert_eq!(of(true, false, None), None);
    // An older llama.cpp would refuse to start.
    assert_eq!(of(false, true, None), None);
    assert_eq!(of(true, true, Some(&file)).unwrap().file, None);
    let ahead = of(true, false, Some(&file)).unwrap();
    assert_eq!(ahead.file.as_ref(), Some(&file));
    assert_eq!(ahead.ram, 1000 + GIB / 8);

    let model = local(root, "model", 1.0);
    let made = profile(&model, with(8192, false), Purpose::Chat, 4 * GIB);
    let runtime = server(Path::new("llama-server"));
    let config = configuration(root, &runtime, made, Purpose::Chat).unwrap();
    let faster = ahead.added_to(&config);
    let (_, profile_with) = faster.profile(None).unwrap();
    assert_eq!(profile_with.mtp_tokens, Some(3));
    assert_eq!(profile_with.mtp_file.as_ref(), Some(&file));
    // Every later load needs the memory too.
    assert_eq!(profile_with.min_free_ram_gb, Some(4.2));
    save(root, &faster).unwrap();
    // Set up again, it's measured again.
    let mut again = model.clone();
    again.settings = Some(Box::new(profile_with.clone()));
    let again = profile(&again, with(8192, false), Purpose::Chat, GIB);
    assert_eq!((again.mtp_tokens, again.mtp_file), (None, None));

    // A smaller batch or cache makes room for it. A shorter context isn't worth it.
    let mut scan = fixture(root);
    scan.vram = 0;
    let first = |scan: &Assessment, ahead| trials(scan, &model, Purpose::Chat, ahead)[0];
    let Trial::Automatic(full) = first(&scan, None) else {
        unreachable!()
    };
    assert_eq!(full.kv, Kv::Full);
    let shape = model.about.shape.as_ref();
    scan.available = scan.ram_for(model.bytes, shape, full) + scan.reserve();
    assert_eq!(first(&scan, None), Trial::Automatic(full));
    // The batch goes first: on a Mac, where the GPU has room for a large one,
    // that's enough. Without a GPU there's no large batch, and the cache goes
    // to 8 bits.
    let smaller = if full.big_batch {
        Setting {
            big_batch: false,
            ..full
        }
    } else {
        Setting { kv: Kv::Q8, ..full }
    };
    assert_eq!(first(&scan, Some(&ahead)), Trial::Automatic(smaller));
    // More than a smaller batch and cache could free together.
    let too_much = Ahead {
        ram: 4 * GIB,
        ..ahead.clone()
    };
    assert_eq!(first(&scan, Some(&too_much)), Trial::Automatic(full));

    assert!(Ahead::worth_it(19.0, 30.0));
    assert!(!Ahead::worth_it(19.0, 20.0) && !Ahead::worth_it(19.0, 12.0));
}

#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn a_mac_can_run_a_mixture_of_experts_that_doesnt_fit_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    scan.ram = 18 * GIB;
    let experts = gguf::Shape {
        expert_share: 0.9,
        experts_used: 0.0625,
        ..plain()
    };
    let model = |shape| {
        Candidate::Download(Download::new(
            &listed("Model", 1400.0, shape, &[("IQ3_XXS", 10.6)]),
            &listed("Model", 1400.0, shape, &[("IQ3_XXS", 10.6)]).files[0],
        ))
    };
    let trial = |scan: &Assessment, available: f64| {
        let mut scan = scan.clone();
        scan.available = (available * GIB as f64) as u64;
        let mixture = model(experts);
        let outlook = scan.outlook(&mixture, Purpose::Chat);
        (scan.problem(&mixture).is_none(), outlook.setting.apart)
    };
    // All of it on the GPU takes about 14 GiB. gemma 4 26B ran in 10.5.
    assert_eq!(trial(&scan, 16.0), (true, false));
    assert_eq!(trial(&scan, 10.5), (true, true));
    // Reading most of it from the disk for every word isn't running.
    assert_eq!(trial(&scan, 8.0), (false, true));
    // A model without experts reads all of itself for every word.
    scan.available = 21 * GIB / 2;
    assert!(scan.problem(&model(plain())).is_some());
    // And the settings say so.
    let local = local(dir.path(), "model", 1.0);
    let apart = Trial::Automatic(Setting {
        ctx: 8192,
        kv: Kv::Full,
        apart: true,
        big_batch: false,
    });
    let made = |trial| profile(&local, trial, Purpose::Chat, GIB).experts_in_file;
    assert_eq!((made(apart), made(with(8192, false))), (Some(true), None));
}

#[test]
fn the_smallest_versions_are_a_last_resort() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.ram) = (0, 16 * GIB);
    // Memory as fast as a Mac's, so that it's about memory and not speed: on
    // a PC's slower RAM a 9 GiB model is too slow to win anyway.
    scan.ram_speed = gpu_speed(8 * GIB);
    let sizes = [("Q4_K_M", 9.0), ("IQ2_M", 5.0), ("IQ1_S", 3.0)];
    scan.list.models = vec![
        listed("Good", 1400.0, plain(), &sizes),
        listed("Small", 1300.0, plain(), &[("Q4_K_M", 3.0)]),
    ];
    let mut best_with = |gib: f64| {
        scan.available = (gib * GIB as f64) as u64;
        best(&scan, Purpose::Chat)
    };
    // Room for the good one, then only for what's left of it.
    assert_eq!(best_with(15.0), "Good Q4_K_M");
    assert_eq!(best_with(7.0), "Small Q4_K_M");
}

#[test]
fn setup_repairs_a_broken_settings_file_and_keeps_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("anvil.toml");
    fs::write(&path, "profile = 3").unwrap();
    let model = local(root, "new", 1.0);
    let made = |purpose| {
        let profile = profile(&model, with(8192, false), purpose, GIB);
        configuration(root, &server(Path::new("llama-server")), profile, purpose).unwrap()
    };
    let config = made(Purpose::Chat);
    assert_eq!(config.server.extra_args, "--cache-ram 512");
    assert_eq!(config.agent.reply_max_tokens, 2048);
    assert_eq!(config.context.budget_tokens, 6144);
    assert!(config.route.is_none());
    // A shell that finds your programs, also in an app opened from Finder.
    let shell = match std::env::consts::OS {
        "windows" => "powershell.exe",
        "macos" => "/bin/zsh",
        _ => "/bin/sh",
    };
    assert_eq!(config.tools.shell[0], shell);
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
    let mut profile = profile(&model, with(8192, false), Purpose::Chat, GIB);
    profile.model_path = Some(dir.path().join("elsewhere.gguf"));
    config.profiles.insert("a".into(), profile.clone());
    assert!(!has_model(&config));
    profile.model_path = Some(model.path);
    config.profiles.insert("b".into(), profile);
    assert!(has_model(&config));
}

#[test]
fn ollamas_models_are_found_in_its_old_folder_and_its_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::create_dir(dir.join("blobs")).unwrap();
    let add = |place: &str, digit: &str| {
        let digest = digit.repeat(64);
        fs::write(dir.join(format!("blobs/sha256-{digest}")), b"GGUF...").unwrap();
        let file = dir.join(place);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let kind = "application/vnd.ollama.image.model";
        let layer = serde_json::json!({"mediaType": kind, "digest": format!("sha256:{digest}")});
        fs::write(file, serde_json::json!({"layers": [layer]}).to_string()).unwrap();
    };
    add("manifests-v2/ollama.com/library/qwen4-tuned/latest", "a");
    add("manifests/registry.ollama.ai/library/gpt-oss/20b", "b");
    let found = ollama_models(dir);
    let names: Vec<_> = found.iter().map(|model| model.name.as_str()).collect();
    assert_eq!(
        names,
        ["qwen4-tuned:latest (Ollama)", "gpt-oss:20b (Ollama)"]
    );
}

#[test]
fn outside_programs_are_read_correctly() {
    let two = "1024, 2048, NVIDIA T400\n14551, 16311, NVIDIA GeForce RTX 5060 Ti\n";
    let card = Graphics {
        name: "NVIDIA GeForce RTX 5060 Ti".into(),
        free: 14551 << 20,
        total: 16311 << 20,
    };
    assert_eq!(nvidia_free(two), Some(card));
    assert_eq!(nvidia_free("No devices were found"), None);
    let new = "load_backend: loaded CUDA\nversion: 1.1.1-dev (build 13056, commit d7e1e799b)\n";
    assert_eq!(install::build_in(new), Some(13056));
    assert_eq!(install::build_in("version: 4567 (abcdef0)"), Some(4567));
    assert_eq!(install::build_in("llama-server"), None);
    let dir = Path::new("models");
    for (model, file) in [
        ("gpt-oss:20b", "library/gpt-oss/20b"),
        ("phi", "library/phi/latest"),
        ("me/mine:1", "me/mine/1"),
    ] {
        let both = ["manifests-v2/ollama.com", "manifests/registry.ollama.ai"];
        assert_eq!(
            ollama_manifests(dir, model),
            both.map(|place| dir.join(place).join(file))
        );
    }
}

/// Where setup works, it finds out what the computer has.
#[test]
#[cfg(any(windows, target_os = "macos"))]
fn a_computer_is_scanned() {
    let root = tempfile::tempdir().unwrap();
    let scan = Assessment::scan(root.path().into(), None, false).unwrap();
    assert!(scan.ram > GIB && scan.available <= scan.ram, "{}", scan.ram);
    assert!(scan.disk > 0 && !scan.phone);
    assert!(scan.runtime.is_some() && !scan.list.models.is_empty());
}

/// Takes one file from the list through all of setup, for both purposes:
///
/// ```text
/// ANVIL_TEST_SETUP_DIR=C:/somewhere ANVIL_TEST_MODEL="granite 4.2 3b IQ4_XS" \
///     cargo test -p anvil-setup a_listed_model -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "downloads and runs the model you name"]
async fn a_listed_model_passes_setup() {
    let root = PathBuf::from(std::env::var("ANVIL_TEST_SETUP_DIR").unwrap());
    let wanted = std::env::var("ANVIL_TEST_MODEL").unwrap();
    // For its llama.cpp.
    let config = Config::load(Path::new("../../anvil.toml")).ok();
    let scan = Assessment::scan(root, config.as_ref(), false).unwrap();
    let files = |model: &Model| -> Vec<_> {
        let new = |files| Download::new(model, files);
        model.files.iter().map(new).collect()
    };
    let model = (scan.list.models.iter().flat_map(files))
        .find(|model| format!("{} {}", model.name, model.quant) == wanted)
        .expect("not in the list");
    let candidate = Candidate::Download(model);
    let token = anvil_llm::CancellationToken::new();
    let mut failed = Vec::new();
    for purpose in [Purpose::Coding, Purpose::Chat] {
        println!("{:?}", scan.outlook(&candidate, purpose));
        let last = std::cell::RefCell::new(String::new());
        let report = |message: String| {
            // A download reports three times a second.
            if *last.borrow() != message {
                println!("{message}");
                last.replace(message);
            }
        };
        match configure(&scan, &candidate, purpose, &token, report).await {
            Ok(done) => println!("{}\n{:?}", done.summary, done.config.profile(None).unwrap()),
            Err(error) => failed.push(format!("{purpose:?}: {error:#}")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_roomy_gpu_gets_a_long_context_and_a_large_batch_for_coding() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.gpu_speed) = (24 * GIB, gpu_speed(24 * GIB));
    let long = gguf::Shape {
        trained_context: Some(131_072),
        ..plain()
    };
    let plan = |scan: &Assessment, shape: &gguf::Shape, purpose| {
        scan.plan(5 * GIB, Some(shape), purpose).setting
    };
    let coding = plan(&scan, &long, Purpose::Coding);
    assert_eq!(
        (coding.ctx, coding.big_batch),
        (131_072, true),
        "{coding:?}"
    );
    // 4 GiB of cache in 16 bits fits: nothing to lose.
    assert_eq!(coding.kv, Kv::Full);
    // Never longer than it learned.
    assert_eq!(plan(&scan, &plain(), Purpose::Coding).ctx, 32768);
    // A smaller card: a long context in 8 or 4 bits beats a short one in 16.
    (scan.vram, scan.gpu_speed) = (8 * GIB, gpu_speed(8 * GIB));
    let tight = plan(&scan, &long, Purpose::Coding);
    assert!(tight.ctx >= 32768, "{tight:?}");
    // Every setting it may choose fits here.
    for setting in scan.settings(5 * GIB, Some(&long)) {
        assert!(scan.ram_for(5 * GIB, Some(&long), setting) <= scan.spare_ram());
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn without_a_gpu_the_context_stays_short_and_the_batch_small() {
    let dir = tempfile::tempdir().unwrap();
    let mut scan = fixture(dir.path());
    (scan.vram, scan.ram, scan.available) = (0, 64 * GIB, 60 * GIB);
    let long = gguf::Shape {
        trained_context: Some(131_072),
        ..plain()
    };
    for purpose in [Purpose::Chat, Purpose::Coding] {
        let setting = scan.plan(4 * GIB, Some(&long), purpose).setting;
        assert!(setting.ctx <= 8192 && !setting.big_batch, "{setting:?}");
    }
}

#[test]
fn the_tuned_cache_and_batch_reach_llama_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = local(root, "model", 1.0);
    let tuned = Trial::Automatic(Setting {
        ctx: 65536,
        kv: Kv::Q4,
        apart: false,
        big_batch: true,
    });
    let made = profile(&model, tuned, Purpose::Coding, GIB);
    assert_eq!(made.cache_type_k.as_deref(), Some("q4_0"));
    assert_eq!(made.cache_type_v.as_deref(), Some("q4_0"));
    assert_eq!(
        (made.batch_size, made.ubatch_size),
        (Some(2048), Some(2048))
    );
    let plain = profile(&model, with(8192, false), Purpose::Coding, GIB);
    assert_eq!((plain.cache_type_k, plain.batch_size), (None, None));
    let config = configuration(
        root,
        &server(Path::new("llama-server")),
        made,
        Purpose::Coding,
    );
    let config = config.unwrap();
    let name = Purpose::Coding.key();
    let (_, args) = crate::server_command(&config, name, &config.profiles[name]).unwrap();
    let line = args.join(" ");
    assert!(
        line.contains("--cache-type-k q4_0 --cache-type-v q4_0"),
        "{line}"
    );
    assert!(
        line.contains("--batch-size 2048 --ubatch-size 2048"),
        "{line}"
    );
    for kv in Kv::ALL {
        assert_eq!(Kv::from_cache_type(kv.cache_type()), kv);
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_newer_file_and_a_clearly_better_model_are_news() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut scan = fixture(root);
    // Setup downloaded the small one; the list's is 1.2 GiB now, not 1.1.
    let models = root.join("models");
    fs::create_dir_all(&models).unwrap();
    let mut small = local(&models, "Small 2B-Q4_K_M", 1.1);
    scan.local.push(small.clone());
    let updates = scan.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].file, small.path);
    assert_eq!(updates[0].newer.file_name(), Some("Small 2B-Q4_K_M.gguf"));
    assert!(updates[0].newer.bytes() > updates[0].bytes);
    // The same file: nothing new. One of yours elsewhere isn't setup's.
    small.bytes = scan.updates()[0].newer.bytes();
    scan.local = vec![small.clone()];
    assert!(scan.updates().is_empty());
    let mut yours = local(root, "Small 2B-Q4_K_M", 1.1);
    yours.path = root.join("elsewhere/Small 2B-Q4_K_M.gguf");
    scan.local = vec![yours];
    assert!(scan.updates().is_empty());

    // Against the small one, a larger model in the list is clearly better
    // here: the mixture of experts, with its experts in RAM.
    scan.local = vec![small.clone()];
    let better = scan.better_than(&small.path, Purpose::Coding).unwrap();
    assert!(better.name().starts_with("Mixture"), "{}", better.name());
    assert!(!better.existing());
    // Not a model that isn't here, nor when it's the best already.
    assert!(
        scan.better_than(&root.join("gone.gguf"), Purpose::Coding)
            .is_none()
    );
    scan.list
        .models
        .retain(|model| model.name.starts_with("Small"));
    assert!(scan.better_than(&small.path, Purpose::Coding).is_none());
}

#[test]
fn a_setting_you_choose_is_estimated_and_saved_with_its_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let scan = fixture(root);
    let model = local(root, "qwen-7b", 4.4);
    let candidate = Candidate::Existing(model.clone());

    // What setup chose fits, on the card.
    let chosen = scan.best_setting(&candidate, Purpose::Coding);
    assert_eq!(chosen.ctx, 32768);
    let estimate = scan.estimate(&candidate, chosen);
    assert!(estimate.fits);
    assert_eq!(estimate.place, Place::Gpu);
    if UNIFIED {
        // It's all one memory, so nothing is counted as the card's.
        assert_eq!(estimate.gpu, 0);
        assert!(estimate.ram > model.bytes, "{estimate:?}");
    } else {
        assert!(estimate.gpu > model.bytes, "{estimate:?}");
    }
    // The model learned 32K at most, so that's the longest offered.
    assert_eq!(scan.contexts(&candidate), [32768, 16384, 8192, 4096]);
    assert!(scan.can_batch());
    assert!(!scan.can_keep_apart(&candidate));

    // A longer cache than the card holds spills into RAM and goes slower. With
    // one memory there's no card to spill from.
    let mut big = fixture(root);
    big.vram = 5 * GIB;
    let tight = big.estimate(&candidate, chosen);
    if UNIFIED {
        assert_eq!((tight.place, tight.ram), (Place::Gpu, estimate.ram));
    } else {
        assert!(
            tight.place != Place::Gpu && tight.speed < estimate.speed,
            "{tight:?}"
        );
    }
    let smaller = Setting {
        kv: Kv::Q4,
        ..chosen
    };
    assert!(big.estimate(&candidate, smaller).ram < tight.ram);
    // With too little RAM, it doesn't fit.
    let mut short = fixture(root);
    short.available = 2 * GIB;
    assert!(!short.estimate(&candidate, chosen).fits);

    // Saved: the profile says it, and both models' limits follow the context.
    let made = profile(&model, Trial::Automatic(chosen), Purpose::Coding, GIB);
    let config = configuration(
        root,
        &server(Path::new("llama-server")),
        made,
        Purpose::Coding,
    );
    save(root, &config.unwrap()).unwrap();
    let mine = Setting {
        ctx: 8192,
        kv: Kv::Q8,
        apart: false,
        big_batch: true,
    };
    let path = tuning::tune(&scan, Purpose::Coding, mine).unwrap();
    let config = Config::load(&path).unwrap();
    let profile = &config.profiles["local-coding"];
    assert_eq!(tuning::setting_of(profile), Some(mine));
    assert_eq!(profile.cache_type_v.as_deref(), Some("q8_0"));
    assert_eq!(profile.batch_size, Some(2048));
    assert_eq!(config.context.budget_tokens, 6144);
    assert!(profile.min_free_ram_gb.unwrap() > 0.0);
    // Setup has no everyday model here.
    let error = tuning::tune(&scan, Purpose::Chat, mine).unwrap_err();
    assert!(error.to_string().contains("no General chat"), "{error}");
}
