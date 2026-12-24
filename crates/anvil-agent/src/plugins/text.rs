//! The text of a plugin's files: a skill's head, and the places in its body
//! that are filled in.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::{MAX_TEXT, Skill};

/// A text file, if it's there and not huge. With "\n" line endings, whatever it
/// has: Windows editors and git write "\r\n", and `split` looks for "---\n".
pub(crate) fn read(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_TEXT {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Some(text.replace("\r\n", "\n"))
}

/// What's in a folder, sorted.
pub(super) fn children(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut paths: Vec<_> = entries.map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

/// A name a plugin can have: up to 64 small letters, digits, `.` and `-`.
/// Others are turned into one ("My Plugin" is "my-plugin"); None if nothing
/// is left, or Windows keeps the name for itself ("con").
pub(crate) fn slug(name: &str) -> Option<String> {
    let mut slug = String::new();
    for c in name.trim().to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' {
            c
        } else {
            '-'
        };
        // One at a time: no "a--b", no "..".
        if !(matches!(c, '-' | '.') && slug.ends_with(['-', '.'])) {
            slug.push(c);
        }
    }
    let slug: String = slug.trim_matches(['-', '.']).chars().take(64).collect();
    let slug = slug.trim_end_matches(['-', '.']).to_string();
    let device = slug.split('.').next().unwrap_or_default();
    let reserved = ["con", "prn", "aux", "nul"].contains(&device)
        || ["com", "lpt"].iter().any(|start| {
            device
                .strip_prefix(start)
                .is_some_and(|rest| rest.len() == 1 && rest.chars().all(|c| c.is_ascii_digit()))
        });
    (!slug.is_empty() && !reserved).then_some(slug)
}

/// The head of a Markdown file (`key: value` lines between two `---`) and its
/// body. Only the part of YAML that skills use: quotes, and a value that goes
/// on over the next lines.
pub(crate) fn split(text: &str) -> (BTreeMap<String, String>, &str) {
    let mut head = BTreeMap::new();
    let Some(rest) = text.strip_prefix("---\n") else {
        return (head, text);
    };
    let Some(end) = rest.find("\n---") else {
        return (head, text);
    };
    let body = rest[end + 4..]
        .split_once('\n')
        .map_or("", |(_, body)| body);
    let mut last: Option<String> = None;
    for line in rest[..end].lines() {
        // Indented: more of the value above.
        if line.starts_with([' ', '\t']) {
            if let Some(value) = last.as_ref().and_then(|key| head.get_mut(key)) {
                let value: &mut String = value;
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(line.trim());
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        // `>` and `|` only say that the text starts on the next line.
        let starts_below = matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+");
        let value = if starts_below { "" } else { value };
        head.insert(key.trim().to_string(), value.to_string());
        last = Some(key.trim().to_string());
    }
    for value in head.values_mut() {
        for quote in ['"', '\''] {
            let inner = value
                .strip_prefix(quote)
                .and_then(|v| v.strip_suffix(quote));
            if let Some(inner) = inner {
                *value = inner.to_string();
                break;
            }
        }
    }
    (head, body)
}

/// A skill from its file's text. `own` is its name if it doesn't say one.
pub(super) fn skill(text: &str, own: &str) -> Skill {
    let (head, body) = split(text);
    let get = |key: &str| head.get(key).cloned().unwrap_or_default();
    let mut description = get("description");
    if description.is_empty() {
        let mut lines = body.lines().map(str::trim);
        let first = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
        description = first.unwrap_or_default().to_string();
    }
    let when = get("when_to_use");
    if !when.is_empty() {
        description = format!("{description} {when}");
    }
    let name = get("name");
    // A name is one word: that's how it's typed.
    let usable = !name.is_empty() && !name.contains(char::is_whitespace);
    Skill {
        name: if usable { name } else { own.to_string() },
        description,
        hint: get("argument-hint"),
        path: String::new(),
        files: Vec::new(),
        offered: get("disable-model-invocation") != "true",
        typed: get("user-invocable") != "false",
    }
}

static ARGUMENT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\$ARGUMENTS\[(\d+)\]|\$ARGUMENTS|\$(\d)\b").ok());

/// Puts what you typed after a command's name where its text asks for it.
pub(super) fn arguments(text: &str, typed: &str) -> String {
    let typed = typed.trim();
    let asks = text.contains("$ARGUMENTS");
    let words = shlex::split(typed)
        .unwrap_or_else(|| typed.split_whitespace().map(str::to_string).collect());
    let word = |index: usize| words.get(index).cloned().unwrap_or_default();
    // `$1` is the first word in older commands, the second in newer ones,
    // which start at `$0`.
    let first = usize::from(!text.contains("$0"));
    let mut used = asks;
    let filled = match &*ARGUMENT {
        Some(pattern) => pattern.replace_all(text, |found: &Captures<'_>| {
            let number = |group: usize| found.get(group)?.as_str().parse::<usize>().ok();
            if let Some(index) = number(1) {
                word(index)
            } else if let Some(index) = number(2) {
                // Nothing typed: more likely `awk '{print $1}'` than a word of
                // yours, so it stays.
                if typed.is_empty() {
                    return found[0].to_string();
                }
                used = true;
                index.checked_sub(first).map(word).unwrap_or_default()
            } else {
                typed.to_string()
            }
        }),
        None => text.into(),
    };
    if used || typed.is_empty() {
        filled.into_owned()
    } else {
        format!("{}\n\nFor this: {typed}", filled.trim_end())
    }
}
