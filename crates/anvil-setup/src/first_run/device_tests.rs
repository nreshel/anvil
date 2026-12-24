//! The tuner on a phone: the app may take only so much, whatever else is open.

use super::*;

fn runnable() -> BTreeSet<String> {
    let runtimes: Runtimes = serde_json::from_str(include_str!("runtimes.json")).unwrap();
    runtimes.architectures
}

fn phone(dir: &Path, ram: u64, available: u64) -> Assessment {
    let device = Device {
        name: "iPhone".into(),
        chip: "Apple A18 Pro".into(),
        ram,
        available,
        disk: 64 * GIB,
        memory_speed: Some(60e9),
        engine: "Anvil 0.1.0 (1)".into(),
    };
    Assessment::device(device, dir.to_owned(), None, &runnable()).unwrap()
}

#[test]
fn a_phone_gets_a_model_that_fits_what_the_app_may_take() {
    let dir = tempfile::tempdir().unwrap();
    // RAM and what an app may take, with Apple's larger limit and without.
    for (ram, available) in [(6, 3.0), (8, 3.5), (8, 5.5), (12, 8.0), (16, 11.0)] {
        let available = (available * GIB as f64) as u64;
        let scan = phone(dir.path(), ram * GIB, available);
        for purpose in [Purpose::Chat, Purpose::Coding] {
            let best = scan.choices(purpose).into_iter().next().unwrap();
            assert_eq!(scan.problem(&best), None, "{}", best.name());
            let Outlook { setting, speed, .. } = scan.outlook(&best, purpose);
            eprintln!(
                "{ram} GiB, {:.1} free, {purpose:?}: {} ({:.1} GiB), {setting:?}, {speed:.0} tokens/s",
                available as f64 / GIB as f64,
                best.name(),
                best.bytes() as f64 / GIB as f64,
            );
            assert!(setting.ctx <= 32768 && !setting.big_batch && !setting.apart);
            let needed = scan.ram_for(best.bytes(), best.shape(), setting);
            assert!(needed + GIB / 2 <= available, "{}", best.name());
            // Nothing to install beside it, and no file that guesses ahead.
            assert_eq!(scan.download_bytes(&best), best.bytes());
        }
    }
}

#[test]
fn closing_other_apps_gives_a_phone_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let scan = phone(dir.path(), 8 * GIB, 4 * GIB);
    assert_eq!(scan.idle().available, scan.available);
    assert!(scan.out_of_reach(Purpose::Chat).is_none());
    // The largest of all doesn't fit, and only a smaller one helps.
    let model = scan
        .list
        .models
        .iter()
        .max_by_key(|m| m.files[0].parts[0].bytes);
    let model = model.unwrap();
    let largest = Candidate::Download(Download::new(model, &model.files[0]));
    assert_eq!(scan.obstacle(&largest), Some(Obstacle::TooLarge));
    assert!(scan.problem(&largest).unwrap().contains("device"));
}

#[test]
fn a_downloaded_list_is_used_if_newer() {
    let dir = tempfile::tempdir().unwrap();
    let built_in = phone(dir.path(), 8 * GIB, 4 * GIB).list_date().to_owned();
    let device = |list: &[u8]| {
        let device = Device {
            name: "iPad".into(),
            chip: "Apple M4".into(),
            ram: 16 * GIB,
            available: 10 * GIB,
            disk: 100 * GIB,
            memory_speed: None,
            engine: "Anvil 0.1.0 (1)".into(),
        };
        Assessment::device(device, dir.path().to_owned(), Some(list), &runnable()).unwrap()
    };
    let mut newer: serde_json::Value =
        serde_json::from_slice(include_bytes!("models.json")).unwrap();
    newer["built"] = "2999-01-01".into();
    let newer = newer.to_string();
    assert_eq!(device(newer.as_bytes()).list_date(), "2999-01-01");
    assert_eq!(device(b"not a list").list_date(), built_in);
}

#[test]
fn speeds_measured_here_correct_the_estimates() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let path = models.join("qwen-7b.gguf");
    let header = gguf::tests::header("qwen2", "", gguf::tests::QWEN_7B);
    fs::write(&path, header).unwrap();
    let scan = || phone(dir.path(), 12 * GIB, 8 * GIB);
    let here = |scan: &Assessment| Candidate::Existing(scan.local[0].clone());
    let before = scan();
    let estimate = before.outlook(&here(&before), Purpose::Chat);
    assert!(!estimate.measured);
    let download = before
        .choices(Purpose::Chat)
        .into_iter()
        .find(|c| !c.existing());
    let download = download.unwrap();
    let estimated = before.outlook(&download, Purpose::Chat).speed;

    // It ran twice as fast as estimated.
    record_speed(dir.path(), &path, 40, 2.0 * estimate.speed).unwrap();
    let after = scan();
    let measured = after.outlook(&here(&after), Purpose::Chat);
    assert!(measured.measured);
    assert!((measured.speed / estimate.speed - 2.0).abs() < 0.01);
    // So the others should too.
    let corrected = after.outlook(&download, Purpose::Chat);
    assert!(!corrected.measured);
    assert!((corrected.speed / estimated - 2.0).abs() < 0.01);
}

#[test]
fn a_phone_remembers_a_model_that_failed_until_another_app_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let path = models.join("qwen-7b.gguf");
    fs::write(
        &path,
        gguf::tests::header("qwen2", "", gguf::tests::QWEN_7B),
    )
    .unwrap();
    let scan = || phone(dir.path(), 12 * GIB, 8 * GIB);
    let here = |scan: &Assessment| Candidate::Existing(scan.local[0].clone());
    let file = "qwen-7b.gguf";
    // The app checked it, with the llama.cpp it has.
    note_check(dir.path(), file, Purpose::Chat, "Anvil 0.1.0 (1)", false).unwrap();
    let after = scan();
    assert!(after.failed(&here(&after), Purpose::Chat));
    assert!(!after.failed(&here(&after), Purpose::Coding));
    // An update of the app brings another llama.cpp.
    fs::write(dir.path().join("failed-checks.json"), "").unwrap();
    note_check(dir.path(), file, Purpose::Chat, "Anvil 0.2.0 (7)", false).unwrap();
    let after = scan();
    assert!(!after.failed(&here(&after), Purpose::Chat));
    // It passed after all.
    note_check(dir.path(), file, Purpose::Chat, "Anvil 0.1.0 (1)", false).unwrap();
    note_check(dir.path(), file, Purpose::Chat, "Anvil 0.1.0 (1)", true).unwrap();
    let after = scan();
    assert!(!after.failed(&here(&after), Purpose::Chat));
}

#[test]
fn what_a_phone_measured_corrects_what_llama_cpp_takes_beside_a_model() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let path = models.join("qwen-7b.gguf");
    fs::write(
        &path,
        gguf::tests::header("qwen2", "", gguf::tests::QWEN_7B),
    )
    .unwrap();
    let scan = || phone(dir.path(), 12 * GIB, 8 * GIB);
    let before = scan();
    let assumed = before.overhead();
    let model = &before.local[0];
    let setting = Setting {
        ctx: 8192,
        kv: Kv::Q8,
        apart: false,
        big_batch: false,
    };
    let expected = model.bytes + setting.beside(model.about.shape.as_ref().unwrap());
    let here = Candidate::Existing(model.clone());
    let needed = before.ram_for(here.bytes(), here.shape(), setting);

    // Less than the model itself: the system didn't count its file, so this
    // says nothing.
    record_footprint(dir.path(), &path, 8192, 8, model.bytes / 2).unwrap();
    assert_eq!(scan().overhead(), assumed);

    // llama.cpp took 1.5 GiB beside the model and its cache, twice.
    for _ in 0..2 {
        record_footprint(dir.path(), &path, 8192, 8, expected + 3 * GIB / 2).unwrap();
    }
    let after = scan();
    assert_eq!(after.overhead(), 3 * GIB / 2);
    let here = Candidate::Existing(after.local[0].clone());
    assert_eq!(
        after.ram_for(here.bytes(), here.shape(), setting),
        needed - assumed + 3 * GIB / 2
    );

    // However far off a measurement is, the amount stays sensible.
    for _ in 0..5 {
        record_footprint(dir.path(), &path, 8192, 8, expected + 40 * GIB).unwrap();
    }
    assert_eq!(scan().overhead(), footprints::MOST);
}
