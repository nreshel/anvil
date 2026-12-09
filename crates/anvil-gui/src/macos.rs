//! A Finder launch needs a writable config outside the signed app bundle.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
pub fn bundle_config() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if !exe.ends_with("Contents/MacOS/Anvil") {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = home.join("Library/Application Support/Anvil");
    Some(install_default(&dir).unwrap_or_else(|error| {
        tracing::warn!(%error, "could not install the default Anvil configuration");
        // Config::load surfaces a missing or unreadable file in the window.
        dir.join("anvil.toml")
    }))
}

fn install_default(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join("anvil.toml");
    if path.exists() {
        return Ok(path);
    }
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(include_bytes!(
        "../../../scripts/packaging/anvil-macos.toml"
    ))?;
    // A second launch may already have installed the user's copy.
    if let Err(error) = file.persist_noclobber(&path)
        && error.error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error.error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_launch_installs_defaults_once() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("Application Support/Anvil");
        let path = install_default(&dir).unwrap();
        let config = anvil_config::Config::load(&path).unwrap();
        assert_eq!(config.tools.shell, ["/bin/zsh", "-lc"]);
        assert_eq!(config.sandbox.dir, dir.join("sandboxes"));
        assert!(config.tools.keep_alive.is_empty());
        std::fs::write(&path, "# user changes").unwrap();
        install_default(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "# user changes");
    }
}
