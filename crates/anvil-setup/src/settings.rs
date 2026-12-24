//! From anvil.toml to the settings each crate takes.

use std::path::PathBuf;
use std::time::Duration;

use anvil_agent::{Approval, MapSettings, Router, Settings};
use anvil_config::{
    BackendKind, Config, ContextConfig, Profile, StructuredOutput, ToolsConfig, sampling_problems,
};
use anvil_llm::{Dialect, LlmError, OpenAiClient, Sampling, Strategy};

#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("invalid option: {0}")]
    Invalid(String),
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("profile '{0}' uses {1}, not llama-server: start that server yourself")]
    NotLlamaServer(String, &'static str),
    #[error("[profiles.{0}] needs model_path to start llama-server")]
    NoModelPath(String),
}

/// Logs to stderr. `verbose`: 0 warnings and errors, 1 (`-v`) debug logs, 2
/// (`-vv`) trace logs too, with every prompt and reply in full.
pub fn init_logging(verbose: u8) {
    use std::io::IsTerminal;
    use tracing::Level;
    use tracing_subscriber::{filter::Targets, prelude::*};
    let level = match verbose {
        0 => Level::WARN,
        1 => Level::DEBUG,
        _ => Level::TRACE,
    };
    // Our crates (their names all start with "anvil") at `level`; the libraries
    // below them (the HTTP client, the window toolkit...) at debug at most:
    // their trace logs would bury the prompts.
    let filter = Targets::new()
        .with_default(level.min(Level::DEBUG))
        .with_target("anvil", level);
    let output = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal());
    // `try_init` returns an error instead of panicking if logging was set up already.
    let _ = tracing_subscriber::registry()
        .with(output)
        .with(filter)
        .try_init();
}

/// A client for the profile's server and model.
pub fn client_for(profile: &Profile) -> Result<OpenAiClient, SetupError> {
    let dialect = match profile.backend {
        BackendKind::LlamaServer => Dialect::LlamaServer,
        BackendKind::Ollama => Dialect::Ollama,
    };
    Ok(OpenAiClient::new(
        &profile.base_url,
        &profile.model,
        dialect,
    )?)
}

/// The profile's sampling settings, with overrides (command-line flags, the
/// window's settings) on top.
pub fn sampling_for(
    profile: &Profile,
    temperature: Option<f32>,
    top_p: Option<f32>,
    reasoning_effort: Option<&str>,
) -> Result<Sampling, SetupError> {
    // Overrides follow the same rules as the config file.
    let problems = sampling_problems(temperature, top_p, reasoning_effort);
    if !problems.is_empty() {
        return Err(SetupError::Invalid(problems.join("; ")));
    }
    // `Option::or` keeps the first `Some`: an override wins over the profile.
    Ok(Sampling {
        temperature: temperature.or(profile.temperature),
        top_p: top_p.or(profile.top_p),
        reasoning_effort: reasoning_effort
            .map(str::to_string)
            .or_else(|| profile.reasoning_effort.clone()),
    })
}

/// The strategy a profile asks for in anvil.toml (`structured_output`).
pub fn profile_strategy(profile: &Profile) -> Strategy {
    match profile.structured_output {
        StructuredOutput::Schema => Strategy::Schema,
        StructuredOutput::Tools => Strategy::Tools,
    }
}

/// Which build folder commands use: `{build}` in `[tools] shell` becomes
/// "main", "sandbox" or "eval" (Milestones 7 and 8; see anvil.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    Main,
    Sandbox,
    Eval,
}

/// anvil.toml's `[tools]` section as the tools crate's settings.
pub fn tool_settings(config: &ToolsConfig, build: Build) -> anvil_tools::Settings {
    let name = match build {
        Build::Main => "main",
        Build::Sandbox => "sandbox",
        Build::Eval => "eval",
    };
    anvil_tools::Settings {
        read_max_lines: config.read_max_lines,
        max_line_chars: config.max_line_chars,
        list_max_entries: config.list_max_entries,
        search_max_matches: config.search_max_matches,
        fuzzy_min_similarity: config.fuzzy_min_similarity,
        shell: config
            .shell
            .iter()
            .map(|word| word.replace("{build}", name))
            .collect(),
        command_timeout: Duration::from_secs(config.command_timeout_secs),
        command_max_output_bytes: config.command_max_output_bytes,
        keep_alive: config.keep_alive.clone(),
    }
}

/// The repo map's settings from `[context]`.
pub fn map_settings(context: &ContextConfig) -> MapSettings {
    MapSettings {
        max_file_bytes: context.map_max_file_bytes,
        max_signature_chars: context.map_signature_chars,
    }
}

/// anvil.toml's approval policy as the agent's.
pub fn approval(approval: anvil_config::Approval) -> Approval {
    match approval {
        anvil_config::Approval::Ask => Approval::Ask,
        anvil_config::Approval::Auto => Approval::Auto,
        anvil_config::Approval::Full => Approval::Full,
    }
}

/// The agent's settings as anvil.toml has them. Callers change what their
/// own options override (a flag, a setting in the window).
pub fn agent_settings(
    config: &Config,
    profile: &Profile,
    reasoning_effort: Option<&str>,
) -> Result<Settings, SetupError> {
    let agent = &config.agent;
    let context = config.context_for(profile);
    let verify = agent.verify_command.trim();
    Ok(Settings {
        max_steps: agent.max_steps,
        max_repeats: agent.max_repeats,
        max_retries: agent.max_retries,
        max_fix_attempts: agent.max_fix_attempts,
        check_max_errors: agent.check_max_errors,
        reply_max_tokens: config.reply_max_tokens_for(profile),
        // `as usize`: u32 always fits in usize on the 64-bit systems we build for.
        budget_tokens: context.budget_tokens as usize,
        repo_map_tokens: context.repo_map_tokens as usize,
        map: map_settings(context),
        approval: approval(agent.approval),
        allowed_commands: agent.allowed_commands.clone(),
        // `bool::then`: Some(...) if true, None if false.
        verify_command: (!verify.is_empty()).then(|| verify.to_string()),
        strategy: profile_strategy(profile),
        sampling: sampling_for(profile, None, None, reasoning_effort)?,
        router: Router {
            plan: profile.plan_reasoning_effort.clone(),
            fix: profile.fix_reasoning_effort.clone(),
        },
        write_answer: true,
    })
}

/// How the model says, at the end of a reply, that the user wants something done
/// that takes another mode. The window offers the switch instead of showing it.
pub const SWITCH_MODE: &str = "[switch to Agent]";

/// What the model is told in a conversation. Without the part about plugins, it
/// takes "add it to Anvil" for some other product of that name.
const CONVERSATION: &str = "\
You are Anvil, a local conversational assistant: an app on the user's computer that runs a model \
there. Answer the user's message directly.

\"Anvil\" always means this app, not a website or another product. This is its Chat mode: you only \
write text, and can't see or change files, run commands or install anything, so never say you did.

Anvil has plugins: folders with skills, which are how-tos in Markdown that the model follows when a \
task needs them. The ones the user turned on are at the end of this message, if any: follow them here \
too. Agent mode can write one and add it to Anvil. Users can also add one themselves: Plugins (bottom left), Add plugin.

There are two kinds of messages:
1. A question, or text or code to read here. Answer it, and stop there: don't suggest another mode. \
(If they ask about modes, answer that like any question.)
2. An order to do something on this computer: make, change or run files in the project, or add a \
plugin to Anvil or to you. Don't write it out. Say in one sentence what Agent mode would do, then \
end with a line that has only this on it, which becomes a button: [switch to Agent]

Examples:
\"How do I rename a file in git?\" is kind 1: explain `git mv`, nothing after it.
\"Show me a loop in Rust\" is kind 1: show it, nothing after it.
\"Rename a.py to b.py\" is kind 2: \"Agent would rename a.py to b.py.\n[switch to Agent]\"
\"Add a plugin to yourself for recipes\" is kind 2: \"Agent would write a recipe skill and add it \
to Anvil.\n[switch to Agent]\"";

/// A direct conversation with no project tools. Used by the desktop Chat mode
/// and its first-run trial.
pub fn conversation_request(
    profile: &Profile,
    max_tokens: u32,
    mut messages: Vec<anvil_llm::Message>,
) -> Result<anvil_llm::ChatRequest, SetupError> {
    messages.insert(0, anvil_llm::Message::system(CONVERSATION));
    Ok(anvil_llm::ChatRequest {
        messages,
        max_tokens: Some(max_tokens),
        sampling: sampling_for(profile, None, None, None)?,
        ..Default::default()
    })
}

/// The unified llama.cpp executable exposes the HTTP server as a subcommand.
pub(crate) fn server_subcommand(binary: &std::path::Path) -> Option<&'static str> {
    binary
        .file_stem()
        .is_some_and(|n| n.eq_ignore_ascii_case("llama"))
        .then_some("serve")
}

/// How to start llama-server for a profile: the program and its arguments.
/// The same arguments `scripts/start-llama-server.ps1` builds (the window's
/// status bar starts the server with them).
pub fn server_command(
    config: &Config,
    name: &str,
    profile: &Profile,
) -> Result<(PathBuf, Vec<String>), SetupError> {
    // This crate's tests compare whole command lines: the same on every
    // computer they run on.
    let cores = if cfg!(test) {
        None
    } else {
        crate::cores::here()
    };
    server_command_on(config, name, profile, cores)
}

/// `server_command` on a computer with these cores.
fn server_command_on(
    config: &Config,
    name: &str,
    profile: &Profile,
    cores: Option<crate::cores::Cores>,
) -> Result<(PathBuf, Vec<String>), SetupError> {
    if profile.backend != BackendKind::LlamaServer {
        return Err(SetupError::NotLlamaServer(name.to_string(), "ollama"));
    }
    let model = profile
        .model_path
        .as_ref()
        .ok_or_else(|| SetupError::NoModelPath(name.to_string()))?;
    let server = config.server_for(profile);
    let mut args: Vec<String> = vec![
        "--model".into(),
        model.display().to_string(),
        "--host".into(),
        server.host.clone(),
        "--port".into(),
        server.port.to_string(),
        "--parallel".into(),
        server.parallel.to_string(),
        "--flash-attn".into(),
        if server.flash_attn { "on" } else { "off" }.into(),
        "--jinja".into(),
    ];
    if let Some(subcommand) = server_subcommand(&server.binary) {
        args.insert(0, subcommand.to_owned());
    }
    let mut add = |flag: &str, value: Option<String>| {
        if let Some(value) = value {
            args.push(flag.into());
            args.push(value);
        }
    };
    add("--n-gpu-layers", profile.gpu_layers.map(|n| n.to_string()));
    add("--ctx-size", profile.ctx_size.map(|n| n.to_string()));
    add("--cache-type-k", profile.cache_type_k.clone());
    add("--cache-type-v", profile.cache_type_v.clone());
    add("--batch-size", profile.batch_size.map(|n| n.to_string()));
    add("--ubatch-size", profile.ubatch_size.map(|n| n.to_string()));
    add(
        "--chat-template-file",
        profile
            .chat_template_file
            .as_ref()
            .map(|path| path.display().to_string()),
    );
    if profile.experts_in_file == Some(true) {
        // Repacked for the processor, they'd be copied into memory after all.
        args.extend(["--cpu-moe".into(), "--no-repack".into()]);
    }
    let mut add = |flag: &str, value: Option<String>| {
        if let Some(value) = value {
            args.push(flag.into());
            args.push(value);
        }
    };
    // If the file was deleted since, the model still runs, only slower.
    let file = profile.mtp_file.as_ref();
    if let Some(tokens) = profile.mtp_tokens
        && file.is_none_or(|file| file.is_file())
    {
        add("--spec-type", Some("draft-mtp".into()));
        add("--spec-draft-n-max", Some(tokens.to_string()));
        add("--model-draft", file.map(|file| file.display().to_string()));
    }
    // Deleted since, the model still reads text.
    if let Some(file) = profile.mmproj_file.as_ref().filter(|file| file.is_file()) {
        add("--mmproj", Some(file.display().to_string()));
    }
    let extra: Vec<String> = server
        .extra_args
        .split_whitespace()
        .map(str::to_string)
        .collect();
    // The performance cores, unless [server] extra_args says how many.
    let own = extra.iter().any(|arg| arg == "-t" || arg == "--threads");
    if let Some(threads) = cores.and_then(|cores| cores.threads()).filter(|_| !own) {
        add("--threads", Some(threads.to_string()));
    }
    args.extend(extra);
    Ok((server.binary.clone(), args))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
profile = "small"

[server]
binary = "llama-server"
host = "127.0.0.1"
port = 8080
flash_attn = true
parallel = 1
extra_args = "--metrics  --no-webui"

[context]
budget_tokens = 16384
repo_map_tokens = 2048
map_max_file_bytes = 262144
map_signature_chars = 160

[tools]
read_max_lines = 300
max_line_chars = 300
list_max_entries = 200
search_max_matches = 50
fuzzy_min_similarity = 0.9
shell = ["bash", "-lc"]
command_timeout_secs = 300
command_max_output_bytes = 16000

[agent]
max_steps = 25
max_repeats = 3
max_retries = 2
max_fix_attempts = 3
check_max_errors = 8
reply_max_tokens = 4096
approval = "ask"
allowed_commands = ["cargo test"]
verify_command = "cargo check"

[sandbox]
enabled = true
dir = "sandboxes"
approval = "auto"

[profiles.small]
backend = "llama-server"
base_url = "http://127.0.0.1:8080/v1"
model = "small"
model_path = "models/small.gguf"
ctx_size = 32768
cache_type_k = "q8_0"
"#;

    #[test]
    fn the_server_command_has_the_profiles_settings() {
        let config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        let (name, profile) = config.profile(None).unwrap();
        let (binary, args) = server_command(&config, name, profile).unwrap();
        assert_eq!(binary, PathBuf::from("llama-server"));
        let line = args.join(" ");
        assert!(line.starts_with("--model models"), "{line}");
        assert!(
            line.contains("--port 8080 --parallel 1 --flash-attn on --jinja"),
            "{line}"
        );
        assert!(
            line.contains("--ctx-size 32768 --cache-type-k q8_0"),
            "{line}"
        );
        // Settings the profile leaves out aren't passed at all.
        assert!(!line.contains("--n-gpu-layers"), "{line}");
        assert!(line.ends_with("--metrics --no-webui"), "{line}");
    }

    #[test]
    fn a_model_sees_pictures_with_its_projector_while_the_file_is_there() {
        let mut config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        let line = |config: &Config| {
            let (name, profile) = config.profile(None).unwrap();
            server_command(config, name, profile).unwrap().1.join(" ")
        };
        assert!(!line(&config).contains("--mmproj"));
        let file = tempfile::NamedTempFile::new().unwrap();
        config.profiles.get_mut("small").unwrap().mmproj_file = Some(file.path().into());
        assert!(line(&config).contains(&format!("--mmproj {}", file.path().display())));
        // Deleted since: the model reads text without it.
        drop(file);
        assert!(!line(&config).contains("--mmproj"));
    }

    #[test]
    fn a_model_guesses_ahead_if_its_settings_say_so() {
        let mut config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        let line = |config: &Config| {
            let (name, profile) = config.profile(None).unwrap();
            server_command(config, name, profile).unwrap().1.join(" ")
        };
        assert!(!line(&config).contains("--spec-type"));
        let ahead = "--spec-type draft-mtp --spec-draft-n-max 3";
        config.profiles.get_mut("small").unwrap().mtp_tokens = Some(3);
        assert!(line(&config).contains(ahead));
        assert!(!line(&config).contains("--model-draft"));
        let file = tempfile::NamedTempFile::new().unwrap();
        config.profiles.get_mut("small").unwrap().mtp_file = Some(file.path().into());
        let with = format!("{ahead} --model-draft {}", file.path().display());
        assert!(line(&config).contains(&with));
        config.profiles.get_mut("small").unwrap().experts_in_file = Some(true);
        assert!(line(&config).contains("--cpu-moe --no-repack"));
        // Deleted since: the model runs without it.
        drop(file);
        assert!(!line(&config).contains("--spec-type"));
    }

    #[test]
    fn a_hybrid_processor_runs_the_model_on_its_performance_cores() {
        use crate::cores::Cores;
        let mut config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        let line = |config: &Config, cores| {
            let (name, profile) = config.profile(None).unwrap();
            server_command_on(config, name, profile, cores)
                .unwrap()
                .1
                .join(" ")
        };
        let hybrid = Some(Cores {
            performance: 8,
            efficiency: 4,
        });
        assert!(line(&config, hybrid).ends_with("--threads 8 --metrics --no-webui"));
        // One kind of core, or none known: llama.cpp's own count.
        let plain = Some(Cores {
            performance: 8,
            efficiency: 0,
        });
        assert!(!line(&config, plain).contains("--threads"));
        assert!(!line(&config, None).contains("--threads"));
        // Yours, in [server] extra_args, is the one.
        config.server.extra_args = "-t 4".into();
        assert!(line(&config, hybrid).ends_with(" -t 4"));
        assert!(!line(&config, hybrid).contains("--threads"));
    }

    #[test]
    fn unified_llama_uses_the_serve_subcommand() {
        let mut config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        config.server.binary = "llama.exe".into();
        let (name, profile) = config.profile(None).unwrap();
        let (_, args) = server_command(&config, name, profile).unwrap();
        assert_eq!(args[0..2], ["serve", "--model"]);
    }

    #[test]
    fn build_folders_are_filled_in() {
        let mut tools = Config::from_toml(CONFIG, std::path::Path::new("."))
            .unwrap()
            .tools;
        tools.shell = vec!["env".into(), "TARGET=/cache/{build}".into()];
        assert_eq!(
            tool_settings(&tools, Build::Eval).shell[1],
            "TARGET=/cache/eval"
        );
        assert_eq!(
            tool_settings(&tools, Build::Main).shell[1],
            "TARGET=/cache/main"
        );
    }

    #[test]
    fn overrides_are_checked_like_the_config() {
        let config = Config::from_toml(CONFIG, std::path::Path::new(".")).unwrap();
        let (_, profile) = config.profile(None).unwrap();
        assert!(sampling_for(profile, Some(9.0), None, None).is_err());
        let sampling = sampling_for(profile, Some(0.5), None, Some("high")).unwrap();
        assert_eq!(sampling.temperature, Some(0.5));
        assert_eq!(sampling.reasoning_effort.as_deref(), Some("high"));
    }
}
