use super::*;
use anvil_llm::CancellationToken;
use sha2::{Digest, Sha256};
use std::process::{Command as Program, Stdio};
use std::time::Duration;
use tokio::process::Command;

/// A program without a console window of its own.
pub(super) fn quiet(path: &Path) -> Program {
    let mut cmd = Program::new(path);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// A program that comes with the system, from where the system keeps it.
pub(super) fn utility(name: &str) -> Result<Program> {
    let path = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").context("Windows folder unavailable")?)
            .join("System32")
            .join(format!("{name}.exe"))
    } else {
        Path::new("/usr/bin").join(name)
    };
    Ok(quiet(&path))
}

fn exe(dir: &Path) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    std::iter::once(dir.to_path_buf())
        .chain(entries(dir))
        .map(|d| d.join(file))
        .find(|f| f.is_file())
}
fn runtime_dir(root: &Path, asset: &Asset) -> PathBuf {
    root.join(format!("runtime-{}", &asset.sha256[..16]))
}
pub(super) fn binary(root: &Path, asset: &Asset) -> Option<PathBuf> {
    exe(&runtime_dir(root, asset))
}

async fn valid(path: &Path, asset: &Asset, cancel: &CancellationToken) -> Result<bool> {
    if !path.is_file() || fs::metadata(path)?.len() != asset.bytes {
        return Ok(false);
    }
    let (path, token, digest) = (path.to_owned(), cancel.clone(), asset.sha256.clone());
    tokio::task::spawn_blocking(move || {
        let mut file = fs::File::open(path)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 1024 * 1024];
        loop {
            ensure!(!token.is_cancelled(), "Setup cancelled");
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        let actual: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(actual == digest)
    })
    .await?
}

pub(super) async fn fetch(
    dir: &Path,
    asset: &Asset,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let dest = dir.join(&asset.name);
    if valid(&dest, asset, cancel).await? {
        return Ok(dest);
    }
    // This file was counted as already present in the size shown before
    // installation. Present the revised size before downloading a replacement.
    if fs::metadata(&dest).is_ok_and(|metadata| metadata.len() == asset.bytes) {
        fs::rename(&dest, dir.join(format!("{}.damaged", asset.name)))?;
        anyhow::bail!(
            "{} failed its checksum. Rescan to download a verified replacement.",
            asset.name
        );
    }
    let part = dir.join(asset.partial());
    // Leftovers of an older version of this file can't be continued.
    for old in entries(dir) {
        let name = old.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with(&format!("{}.", asset.name)) && name.ends_with(".part") && old != part {
            fs::remove_file(&old)?;
        }
    }
    if part.exists() && part.metadata()?.len() >= asset.bytes {
        if valid(&part, asset, cancel).await? {
            fs::rename(&part, &dest)?;
            return Ok(dest);
        }
        fs::remove_file(&part)?;
        anyhow::bail!(
            "The partial download of {} failed verification. Retry for a fresh copy.",
            asset.name
        );
    }
    let mut cmd = Command::from(utility("curl")?);
    cmd.kill_on_drop(true)
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--retry",
            "2",
            "--connect-timeout",
            "15",
            "--speed-limit",
            "1024",
            "--speed-time",
            "45",
            "--continue-at",
            "-",
            "--output",
        ])
        .arg(&part)
        .arg(&asset.url);
    let work = cmd.output();
    tokio::pin!(work);
    let mut tick = tokio::time::interval(Duration::from_millis(350));
    let out = loop {
        tokio::select! {
            () = cancel.cancelled() => anyhow::bail!("Download paused. Run setup again to resume."),
            _ = tick.tick() => {
                let size = fs::metadata(&part).map_or(0,|m|m.len());
                status(format!("Downloading {} · {:.0}%", asset.name, 100.0*size as f64/asset.bytes as f64));
            }
            result = &mut work => break result.context("Couldn't start the system downloader")?,
        }
    };
    ensure!(
        out.status.success(),
        "Download failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    status(format!("Verifying {}", asset.name));
    if !valid(&part, asset, cancel).await? {
        fs::remove_file(&part)?;
        anyhow::bail!("Download verification failed. Retry for a fresh copy.");
    }
    fs::rename(&part, &dest)?;
    Ok(dest)
}

/// A llama.cpp that runs here, and what to add when starting it.
#[derive(Debug)]
pub(super) struct Runtime {
    pub(super) path: PathBuf,
    pub(super) options: String,
    /// True if it can use a model's layers that guess ahead.
    pub(super) mtp: bool,
}

/// What a setup works with, all of it here and checked.
#[derive(Debug)]
pub(super) struct Prepared {
    pub(super) runtime: Runtime,
    pub(super) model: Local,
    /// The file that guesses ahead for the model, if it's one of its own.
    pub(super) mtp_file: Option<PathBuf>,
    /// The file that lets it see pictures, if it can and that's here.
    pub(super) mmproj_file: Option<PathBuf>,
}

/// The options that keep a server's memory in check, of those it has.
///
/// Left alone, it keeps up to 8 GiB of earlier conversations, and 32 copies of
/// the current one to go back to. And on Windows, a file it reads through a
/// memory map stays in RAM whole, with the part that went to the GPU. A 15 GiB
/// model on a 16 GB card took 17 GiB of RAM that way, and 6 without.
pub(super) fn limits(help: &str) -> String {
    let mut options = vec!["--cache-ram 512", "--ctx-checkpoints 4"];
    if cfg!(windows) {
        // Its name before and since late 2026.
        options.extend(["--load-mode none", "--no-mmap"]);
    }
    options.retain(|option| {
        let name = option.split(' ').next().unwrap_or(option);
        help.contains(name)
    });
    options.join(" ")
}

/// Runs `server` once, to see that it starts and has the options Anvil uses.
async fn check(server: PathBuf) -> Result<Runtime> {
    /// Windows' code for "a DLL this program needs isn't on this computer".
    const MISSING_DLL: i32 = 0xC000_0135_u32 as i32;
    const OPTIONS: [&str; 7] = [
        "--model",
        "--ctx-size",
        "--parallel",
        "--jinja",
        "--flash-attn",
        "--n-gpu-layers",
        // Divides a model between GPU and CPU by itself. Older versions leave
        // it all on the CPU unless told otherwise.
        "--fit",
    ];
    let mut cmd = Command::from(quiet(&server));
    cmd.args(crate::server_subcommand(&server));
    cmd.arg("--help").kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .context("It didn't answer within 15 seconds")??;
    ensure!(
        !(cfg!(windows) && output.status.code() == Some(MISSING_DLL)),
        "It needs the Microsoft Visual C++ Redistributable. Install it from \
         https://aka.ms/vc14/vc_redist.x64.exe (vc_redist.arm64.exe on an ARM PC), then retry"
    );
    let help = [output.stdout, output.stderr].concat();
    let help = String::from_utf8_lossy(&help);
    let missing: Vec<&str> = OPTIONS.into_iter().filter(|o| !help.contains(o)).collect();
    ensure!(
        output.status.success() && missing.is_empty(),
        "It doesn't have the options {}",
        missing.join(", ")
    );
    Ok(Runtime {
        path: server,
        options: limits(&help),
        mtp: help.contains("draft-mtp"),
    })
}

/// Which build of llama.cpp a server is: newer ones run newer kinds of model.
pub(super) fn build_of(server: &Path) -> Option<u32> {
    let output = quiet(server)
        .args(crate::server_subcommand(server))
        .arg("--version")
        .output()
        .ok()?;
    let text = [output.stderr, output.stdout].concat();
    build_in(&String::from_utf8_lossy(&text))
}

/// 13056, from "version: 1.1.1-dev (build 13056, commit d7e1e799b)" or the
/// older "version: 13056 (d7e1e799b)".
pub(super) fn build_in(text: &str) -> Option<u32> {
    let version = text
        .lines()
        .find_map(|line| line.strip_prefix("version: "))?;
    let number = version
        .split_once("(build ")
        .map_or(version, |(_, build)| build);
    let digits = number.find(|c: char| !c.is_ascii_digit());
    number[..digits.unwrap_or(number.len())].parse().ok()
}

/// Anvil's own llama.cpp, downloaded if it isn't here yet.
pub(super) async fn anvils_own(
    root: &Path,
    runtime: &Asset,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<Runtime> {
    if let Some(binary) = binary(root, runtime) {
        return check(binary).await;
    }
    let archive = fetch(root, runtime, cancel, status).await?;
    let staging = tempfile::tempdir_in(root)?;
    let out = Command::from(utility("tar")?)
        .kill_on_drop(true)
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(staging.path())
        .output()
        .await?;
    ensure!(
        out.status.success(),
        "Runtime extraction failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Checked before it moves into place, and before the far larger model.
    let found = exe(staging.path()).context("Runtime archive is missing llama-server")?;
    let checked = check(found)
        .await
        .context("The downloaded llama.cpp doesn't run on this computer")?;
    fs::rename(staging.path(), runtime_dir(root, runtime))?;
    Ok(Runtime {
        path: binary(root, runtime).context("Runtime installation incomplete")?,
        ..checked
    })
}

pub(super) async fn prepare(
    scan: &Assessment,
    candidate: &Candidate,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<Prepared> {
    let runtime = scan
        .runtime
        .as_ref()
        .context("Anvil has no llama.cpp for this device")?;
    let bin = if let Some(installed) = scan.selected_runtime(candidate) {
        status(format!(
            "Checking installed llama.cpp at {}",
            installed.display()
        ));
        check(installed.to_path_buf()).await.context(
            "The installed llama.cpp doesn't have the options Anvil uses. Turn off “Use \
             installed llama.cpp” to use Anvil's own copy",
        )?
    } else {
        anvils_own(&scan.root, runtime, cancel, status).await?
    };
    let local = match candidate {
        Candidate::Existing(m) => m.clone(),
        Candidate::Download(m) => {
            let dir = scan.root.join("models");
            for asset in &m.files {
                fetch(&dir, asset, cancel, status).await?;
            }
            let first = m.files.first().context("Empty model download")?;
            let mut local = Local::from_file(dir.join(&first.name))?;
            // The list knows more about it than its header says.
            local.about.shape = Some(m.shape);
            local
        }
    };
    let mtp_file = match scan.mtp_to_get(candidate).filter(|_| bin.mtp) {
        Some(asset) => match fetch(&scan.root.join("models"), asset, cancel, status).await {
            Ok(path) => Some(path),
            Err(error) if cancel.is_cancelled() => return Err(error),
            // The model runs without it.
            Err(error) => {
                status(format!("Going on without {}: {error:#}", asset.name));
                None
            }
        },
        None => None,
    };
    let mmproj_file = match scan.mmproj_to_get(candidate) {
        Some(asset) => match fetch(&scan.root.join("models"), asset, cancel, status).await {
            Ok(path) => Some(path),
            Err(error) if cancel.is_cancelled() => return Err(error),
            // The model reads text without it.
            Err(error) => {
                status(format!("Going on without {}: {error:#}", asset.name));
                None
            }
        },
        None => None,
    };
    Ok(Prepared {
        runtime: bin,
        model: local,
        mtp_file,
        mmproj_file,
    })
}
