//! Answers read aloud with the voices the system has: `say` on a Mac, and
//! Windows' own (System.Speech, through PowerShell). Nothing to download, and
//! nothing leaves the computer.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

/// Something to say, and the language it's clearly in.
pub(crate) type Passage = (String, Option<&'static str>);

#[derive(Default)]
pub(crate) struct State {
    /// Passages that weren't said to the end yet.
    waiting: usize,
    pub(super) stopped: bool,
    /// The same, for the thread that plays sound: it can't wait for a lock.
    pub(super) quiet: Arc<AtomicBool>,
    /// The program that's speaking.
    child: Option<Child>,
    problem: Option<String>,
}

/// Reads one answer. Dropping it stops at once.
pub struct Reader {
    passages: mpsc::Sender<Passage>,
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether this system has voices Anvil can use.
pub fn available() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

impl Reader {
    /// `changed` is called when it has said everything, or couldn't.
    pub fn new(changed: impl Fn() + Send + 'static) -> Self {
        Self::with(
            |passages, state, said| speak(&mut passages.iter(), state, said),
            changed,
        )
    }

    /// `speak` says what comes, until there's no more.
    pub(crate) fn with(
        speak: impl FnOnce(&mpsc::Receiver<Passage>, &Mutex<State>, &dyn Fn()) -> Result<(), String>
        + Send
        + 'static,
        changed: impl Fn() + Send + 'static,
    ) -> Self {
        let (passages, next) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            let said = || {
                let mut state = lock(&shared);
                state.waiting = state.waiting.saturating_sub(1);
                drop(state);
                changed();
            };
            let result = speak(&next, &shared, &said);
            let mut state = lock(&shared);
            if let Err(problem) = result
                && !state.stopped
            {
                state.problem = Some(problem);
            }
            state.waiting = 0;
            drop(state);
            changed();
        });
        Self { passages, state }
    }

    /// Says it after what it's saying now.
    pub fn say(&self, text: &str, language: Option<&'static str>) {
        lock(&self.state).waiting += 1;
        // One line for each passage: that's how Windows' script reads them.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.passages.send((text, language)).is_err() {
            lock(&self.state).waiting = 0;
        }
    }

    /// It has said all it was given.
    pub fn done(&self) -> bool {
        lock(&self.state).waiting == 0
    }

    pub fn problem(&self) -> Option<String> {
        lock(&self.state).problem.clone()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.stopped = true;
        state.quiet.store(true, Ordering::Relaxed);
        if let Some(child) = &mut state.child {
            let _ = child.kill();
        }
    }
}

/// Starts a program that speaks, unless it should stop already.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn start(command: &mut Command, state: &Mutex<State>) -> Result<Option<Pipes>, String> {
    let mut state = lock(state);
    if state.stopped {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Couldn't read aloud: {error}"))?;
    let pipes = child.stdin.take().zip(child.stdout.take());
    state.child = Some(child);
    Ok(pipes)
}

type Pipes = (std::process::ChildStdin, std::process::ChildStdout);

/// Waits for the program to end by itself; false if it went wrong.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn wait(state: &Mutex<State>) -> bool {
    // Its output is closed by now: it ends at once.
    let child = lock(state).child.take();
    child.is_none_or(|mut child| child.wait().is_ok_and(|status| status.success()))
}

/// Says passages with one program for all of them, which takes a line for
/// each, language first, and answers with a line when it has said it.
#[cfg_attr(not(windows), allow(dead_code))]
fn with_a_script(
    command: &mut Command,
    passages: &mut dyn Iterator<Item = Passage>,
    state: &Mutex<State>,
    said: &dyn Fn(),
) -> Result<(), String> {
    let Some((mut text, answers)) = start(command, state)? else {
        return Ok(());
    };
    let mut answers = BufReader::new(answers);
    for (passage, language) in passages {
        let line = format!("{}\t{passage}\n", language.unwrap_or_default());
        let sent = text.write_all(line.as_bytes()).and_then(|()| text.flush());
        let mut answer = String::new();
        let heard = answers.read_line(&mut answer);
        if sent.is_err() || !heard.is_ok_and(|bytes| bytes > 0) {
            wait(state);
            return Err("Windows couldn't read the answer aloud.".into());
        }
        if let Some(problem) = answer.trim().strip_prefix("problem ") {
            wait(state);
            return Err(format!("Windows couldn't read the answer aloud: {problem}"));
        }
        said();
    }
    drop(text);
    wait(state);
    Ok(())
}

/// Reads "language, tab, text" lines, and writes one when each is said.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const SCRIPT: &str = include_str!("aloud.ps1");

#[cfg_attr(not(windows), allow(dead_code))]
fn powershell(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.args(["-NoProfile", "-NonInteractive"]);
    // Its input is the script's: else PowerShell takes the lines itself.
    command.args(["-InputFormat", "None", "-Command", SCRIPT]);
    command
}

/// Says what comes with the system's own voices, until there's no more.
#[cfg(windows)]
pub(super) fn speak(
    passages: &mut dyn Iterator<Item = Passage>,
    state: &Mutex<State>,
    said: &dyn Fn(),
) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let program = Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    with_a_script(&mut powershell(&program), passages, state, said)
}

/// Says what comes with the system's own voices, until there's no more.
#[cfg(target_os = "macos")]
pub(super) fn speak(
    passages: &mut dyn Iterator<Item = Passage>,
    state: &Mutex<State>,
    said: &dyn Fn(),
) -> Result<(), String> {
    let mut voices: Option<(String, String)> = None;
    for (passage, language) in passages {
        let mut command = Command::new("/usr/bin/say");
        if let Some(language) = language {
            // Your language, and the voices there are.
            let (yours, all) = voices.get_or_insert_with(|| {
                let read = |program: &str, args: &[&str]| {
                    let output = Command::new(program).args(args).output();
                    output.map_or(String::new(), |output| {
                        String::from_utf8_lossy(&output.stdout).into_owned()
                    })
                };
                (
                    read("/usr/bin/defaults", &["read", "-g", "AppleLanguages"]),
                    read("/usr/bin/say", &["-v", "?"]),
                )
            });
            if !is_first(yours, language)
                && let Some(voice) = voice_for(all, language)
            {
                command.args(["-v", voice]);
            }
        }
        if let Some(file) = std::env::var_os("ANVIL_SAY_TO") {
            command.arg("-o").arg(file);
        }
        let Some((mut text, answers)) = start(command.args(["-f", "-"]), state)? else {
            return Ok(());
        };
        let _ = text.write_all(passage.as_bytes());
        drop(text);
        // Closed once it's done, or stopped.
        let _ = BufReader::new(answers).read_line(&mut String::new());
        let fine = wait(state);
        if lock(state).stopped {
            return Ok(());
        }
        if !fine {
            return Err("Your Mac couldn't read the answer aloud.".into());
        }
        said();
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn speak(
    _: &mut dyn Iterator<Item = Passage>,
    _: &Mutex<State>,
    _: &dyn Fn(),
) -> Result<(), String> {
    Err("Anvil can read aloud on Windows and macOS.".into())
}

/// Whether `language` is the first of a Mac's `AppleLanguages`: `say` uses a
/// voice for it by itself.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_first(languages: &str, language: &str) -> bool {
    let first = languages
        .split(['(', ')', ',', '\n', '"', ' '])
        .find(|word| !word.is_empty());
    first.is_some_and(|first| first.split('-').next() == Some(language))
}

/// The best of the voices `say -v ?` lists for `language`: one you
/// downloaded, else one that came with the Mac, and no singing bells.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn voice_for<'a>(voices: &'a str, language: &str) -> Option<&'a str> {
    /// The good ones for English, which also has the joke voices.
    const ENGLISH: [&str; 4] = ["Samantha", "Daniel", "Karen", "Moira"];
    /// Robotic, one of each for many languages.
    const ROBOTS: [&str; 8] = [
        "Eddy", "Flo", "Grandma", "Grandpa", "Reed", "Rocko", "Sandy", "Shelley",
    ];
    voices
        .lines()
        .filter_map(|line| {
            // "Bad News            en_US    # The light you see…"
            let (voice, _) = line.split_once('#')?;
            let (name, place) = voice.trim_end().rsplit_once(char::is_whitespace)?;
            let same = place.split(['_', '-']).next() == Some(language);
            same.then(|| name.trim())
        })
        .enumerate()
        .min_by_key(|(index, name)| {
            let first = name.split(' ').next().unwrap_or(name);
            let rank = if name.contains("(Premium)") {
                0
            } else if name.contains("(Enhanced)") {
                1
            } else if ROBOTS.contains(&first) {
                4
            } else if language != "en" || ENGLISH.contains(&first) {
                2
            } else {
                5
            };
            (rank, *index)
        })
        .map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(60), "not {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn passages_are_said_one_after_another() {
        let all = Arc::new(Mutex::new(Vec::new()));
        let heard = all.clone();
        let reader = Reader::with(
            move |passages, _, said| {
                while let Ok(passage) = passages.recv() {
                    heard.lock().unwrap().push(passage);
                    said();
                }
                Ok(())
            },
            || {},
        );
        assert!(reader.done());
        reader.say("One\nline.", None);
        reader.say("Twee.", Some("nl"));
        until("said", || reader.done());
        let expected = [
            ("One line.".to_string(), None),
            ("Twee.".into(), Some("nl")),
        ];
        assert_eq!(*all.lock().unwrap(), expected);
        assert_eq!(reader.problem(), None);
    }

    #[test]
    fn a_problem_ends_it() {
        let reader = Reader::with(|_, _, _| Err("no voice".into()), || {});
        until("told", || reader.problem().is_some());
        reader.say("Hello.", None);
        until("done", || reader.done());
    }

    #[test]
    fn a_mac_reads_in_a_voice_of_that_language() {
        let voices = "Albert              en_US    # Hello! My name is Albert.\n\
                      Bad News            en_US    # Hello! My name is Bad News.\n\
                      Daniel              en_GB    # Hello! My name is Daniel.\n\
                      Eddy (French (France)) fr_FR    # Bonjour !\n\
                      Thomas              fr_FR    # Bonjour !\n\
                      Xander              nl_NL    # Hallo!\n\
                      Claire (Enhanced)   nl_NL    # Hallo!\n";
        assert_eq!(voice_for(voices, "en"), Some("Daniel"));
        assert_eq!(voice_for(voices, "fr"), Some("Thomas"));
        assert_eq!(voice_for(voices, "nl"), Some("Claire (Enhanced)"));
        assert_eq!(voice_for(voices, "de"), None);
        let yours = "(\n    \"en-CA\",\n    \"nl-NL\"\n)\n";
        assert!(is_first(yours, "en"));
        assert!(!is_first(yours, "nl"));
    }

    /// The script itself, with whatever `ANVIL_POWERSHELL` names. Without a
    /// sound: it stands in for Windows' voices there.
    #[test]
    #[ignore = "needs PowerShell"]
    fn the_script_says_each_line() {
        let program = std::env::var_os("ANVIL_POWERSHELL").unwrap();
        let reader = Reader::with(
            move |passages, state, said| {
                let mut command = powershell(Path::new(&program));
                command.env("ANVIL_SAY_TO", "pretend");
                with_a_script(&mut command, &mut passages.iter(), state, said)
            },
            || {},
        );
        reader.say("Déjà vu.", Some("fr"));
        reader.say("Hello.", None);
        until("said", || reader.done());
        assert_eq!(reader.problem(), None);
        // Stopping ends the program too.
        let state = reader.state.clone();
        drop(reader);
        until("stopped", || lock(&state).child.is_none());
    }

    /// With the system's own voices, into nothing.
    #[test]
    #[cfg(windows)]
    fn windows_says_it() {
        let reader = Reader::with(
            |passages, state, said| {
                let root = std::env::var_os("SystemRoot").unwrap();
                let program =
                    Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
                let mut command = powershell(&program);
                command.env("ANVIL_SAY_TO", "nowhere");
                with_a_script(&mut command, &mut passages.iter(), state, said)
            },
            || {},
        );
        reader.say("Hello there.", Some("en"));
        reader.say("Déjà vu.", Some("fr"));
        until("said", || reader.done());
        assert_eq!(reader.problem(), None);
    }

    /// With the Mac's own voices, into a file.
    #[test]
    #[cfg(target_os = "macos")]
    fn a_mac_says_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("said.aiff");
        let voices = Command::new("/usr/bin/say")
            .args(["-v", "?"])
            .output()
            .unwrap();
        let voices = String::from_utf8_lossy(&voices.stdout).into_owned();
        let voice = voice_for(&voices, "en").unwrap();
        let state = Mutex::new(State::default());
        let mut command = Command::new("/usr/bin/say");
        command.args(["-v", voice, "-f", "-", "-o"]).arg(&file);
        let (mut text, _answers) = start(&mut command, &state).unwrap().unwrap();
        text.write_all("Hello there.".as_bytes()).unwrap();
        drop(text);
        assert!(wait(&state));
        assert!(file.metadata().unwrap().len() > 1000);
    }
}
