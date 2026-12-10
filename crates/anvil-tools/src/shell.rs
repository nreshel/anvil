//! What kind of shell `[tools] shell` is, and how it writes a path.

use std::path::Path;

/// 'C:\Program Files\Git\bin\bash.exe' -> "bash". By hand, not with
/// `Path::file_stem`: on Linux, `Path` doesn't split at `\`, so the tests
/// failed there (found in Milestone 5, when the agent ran them in WSL).
fn stem(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.to_lowercase()
}

/// The shell's name: "bash", "cmd", ... `[tools] shell` is a list like
/// `["wsl.exe", "-e", ..., "bash", "-lc"]`; we look for a word that names a
/// known shell.
pub fn shell_name(shell: &[String]) -> String {
    const KNOWN: [&str; 6] = ["bash", "sh", "zsh", "cmd", "powershell", "pwsh"];
    shell
        .iter()
        .map(|word| stem(word))
        .find(|word| KNOWN.contains(&word.as_str()))
        .unwrap_or_else(|| shell.first().map(|word| stem(word)).unwrap_or_default())
}

/// True if commands run on Linux inside Windows.
pub fn is_wsl(shell: &[String]) -> bool {
    shell.first().is_some_and(|word| stem(word) == "wsl")
}

/// How a command line in this shell writes `path`: WSL sees the drive `C:` as
/// the folder /mnt/c. Elsewhere the path stays, with `/` for bash on Windows,
/// where a `\` means something else.
pub fn shell_path(shell: &[String], path: &Path) -> String {
    let text = path.display().to_string();
    if !cfg!(windows) || shell_name(shell) == "cmd" {
        return text;
    }
    let text = text.replace('\\', "/");
    match text.split_once(":/") {
        Some((drive, rest)) if is_wsl(shell) && drive.len() == 1 => {
            format!("/mnt/{}/{rest}", drive.to_lowercase())
        }
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn each_shell_writes_a_path_its_own_way() {
        let path = Path::new(r"C:\Users\Rod\.anvil\plugins\teacher");
        for (shell, expected) in [
            (
                &["wsl.exe", "-e", "bash", "-lc"][..],
                "/mnt/c/Users/Rod/.anvil/plugins/teacher",
            ),
            (
                &[r"C:\Program Files\Git\bin\bash.exe", "-lc"],
                "C:/Users/Rod/.anvil/plugins/teacher",
            ),
            (&["cmd", "/C"], r"C:\Users\Rod\.anvil\plugins\teacher"),
        ] {
            let shell: Vec<String> = shell.iter().map(|word| word.to_string()).collect();
            assert_eq!(shell_path(&shell, path), expected);
        }
    }
}
