use super::*;
use anvil_llm::CancellationToken;
use sha2::{Digest, Sha256};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

fn utility(name: &str) -> Result<Command> {
    let path = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").context("Windows folder unavailable")?)
            .join("System32")
            .join(format!("{name}.exe"))
    } else {
        Path::new("/usr/bin").join(name)
    };
    let mut cmd = Command::new(path);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    Ok(cmd)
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

async fn fetch(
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
    let part = dir.join(format!("{}.part", asset.name));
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
    let mut cmd = utility("curl")?;
    cmd.args([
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

/// Runs `server` once, to see that it starts and has the options Anvil uses.
async fn check(server: &Path) -> Result<()> {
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
    let mut cmd = Command::new(server);
    cmd.args(crate::server_subcommand(server));
    cmd.arg("--help").kill_on_drop(true).stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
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
    Ok(())
}

pub(super) async fn prepare(
    scan: &Assessment,
    candidate: &Candidate,
    cancel: &CancellationToken,
    status: &impl Fn(String),
) -> Result<(PathBuf, Local)> {
    let runtime = &scan.runtime;
    let bin = if let Some(installed) = scan.selected_runtime() {
        status(format!(
            "Checking installed llama.cpp at {}",
            installed.display()
        ));
        check(installed).await.context("The detected llama.cpp could not run Anvil's server options. Turn off “Use installed llama.cpp” and retry with the catalog runtime")?;
        installed.to_path_buf()
    } else if let Some(binary) = binary(&scan.root, runtime) {
        binary
    } else {
        let archive = fetch(&scan.root, runtime, cancel, status).await?;
        let staging = tempfile::tempdir_in(&scan.root)?;
        let mut tar = utility("tar")?;
        let out = tar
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
        check(&exe(staging.path()).context("Runtime archive is missing llama-server")?)
            .await
            .context("The downloaded llama.cpp doesn't run on this computer")?;
        fs::rename(staging.path(), runtime_dir(&scan.root, runtime))?;
        binary(&scan.root, runtime).context("Runtime installation incomplete")?
    };
    let local = match candidate {
        Candidate::Existing(m) => m.clone(),
        Candidate::Catalog(m) => {
            let dir = scan.root.join("models");
            for asset in &m.files {
                fetch(&dir, asset, cancel, status).await?;
            }
            Local::from_file(dir.join(&m.files.first().context("Empty model download")?.name))?
        }
    };
    Ok((bin, local))
}
