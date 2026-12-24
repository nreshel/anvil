//! Loads and checks `anvil.toml`, Anvil's single configuration file.
//!
//! The file is parsed straight into the structs below by serde. Two layers of
//! checking keep bad settings out:
//! 1. **Types.** `port: u16` rejects `port = "eighty"`, and `#[serde(deny_unknown_fields)]`
//!    turns a typo such as `temprature` into an error naming the line, instead of a
//!    setting that is silently ignored.
//! 2. **Rules** the types can't express (ranges, settings that depend on each other)
//!    live in [`Config::problems`], which reports every problem at once.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

/// The file name Anvil looks for.
pub const FILE_NAME: &str = "anvil.toml";

/// Allowed values for `reasoning_effort`, from least to most thinking. A model
/// knows only some of them: `anvil profiles` shows which, and so does the
/// window's thinking slider.
///
/// "off" and "on" are for models with a switch. "none" is off too, for models
/// whose own word for it is that.
pub const REASONING_EFFORTS: [&str; 10] = [
    "off", "none", "on", "minimal", "low", "medium", "high", "xhigh", "ultra", "max",
];

/// A load's time limit when a profile has no `load_timeout_secs`.
const LOAD_TIMEOUT_SECS: u64 = 60;

/// KV-cache types llama-server accepts (from `llama-server --help`, build b13056).
const CACHE_TYPES: [&str; 10] = [
    "f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1",
];
/// Cache types that work without flash attention.
const FULL_PRECISION: [&str; 3] = ["f32", "f16", "bf16"];

/// The whole `anvil.toml`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Name of the profile used when none is chosen on the command line.
    pub profile: String,
    pub server: ServerConfig,
    pub context: ContextConfig,
    pub tools: ToolsConfig,
    pub agent: AgentConfig,
    pub sandbox: SandboxConfig,
    /// Left out: no routing, every task uses `profile`.
    pub route: Option<RouteConfig>,
    /// All model profiles by name. A `BTreeMap` keeps them sorted, so listings are stable.
    pub profiles: BTreeMap<String, Profile>,
    /// How setup's models run, once [`Config::with_setup`] has added them.
    /// Never in a file.
    #[serde(skip)]
    pub setup: Option<Box<Setup>>,
}

/// What the models from setup passed their test with. Yours may need another
/// llama.cpp, or have room for more.
#[derive(Debug, Clone)]
pub struct Setup {
    pub server: ServerConfig,
    pub context: ContextConfig,
    pub reply_max_tokens: u32,
}

/// `[server]`: how to launch llama-server. Shared by every llama-server profile.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub binary: PathBuf,
    pub host: String,
    pub port: u16,
    pub flash_attn: bool,
    pub parallel: u32,
    /// `#[serde(default)]`: may be left out; then it's an empty string.
    #[serde(default)]
    pub extra_args: String,
    /// Keep what a model has read in a file while it's closed, so its next
    /// prompt that starts the same isn't read again from the start.
    #[serde(default = "yes")]
    pub keep_prompt: bool,
}

impl ServerConfig {
    /// Where it answers: what a profile's `base_url` has to say.
    pub fn url(&self) -> String {
        format!("http://{}:{}/v1", self.host, self.port)
    }
}

/// `[context]`: how Anvil spends its token budget.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    pub budget_tokens: u32,
    /// The repo map's share of the budget (Milestone 5). 0 turns the map off.
    pub repo_map_tokens: u32,
    /// Bigger files are left out of the map: usually generated or minified.
    pub map_max_file_bytes: u64,
    /// Longer signatures are cut in the map.
    pub map_signature_chars: usize,
}

/// `[tools]`: limits for the five tools (Milestone 3). The limits keep one tool
/// result from eating the context budget; the model asks again for more.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolsConfig {
    /// read_file shows at most this many lines per call.
    pub read_max_lines: usize,
    /// Longer lines are cut, in every tool's output.
    pub max_line_chars: usize,
    pub list_max_entries: usize,
    pub search_max_matches: usize,
    /// edit's last fallback: how similar (0.5 to 1.0) a fuzzy match must be.
    pub fuzzy_min_similarity: f64,
    /// The words that run a command line; the command is added as one more argument.
    pub shell: Vec<String>,
    pub command_timeout_secs: u64,
    /// Output kept per stream (stdout and stderr): its first and last half.
    pub command_max_output_bytes: usize,
    /// A command kept running while a task runs commands (Milestone 10), so a
    /// WSL shell doesn't shut down between them. Left out: none.
    #[serde(default)]
    pub keep_alive: Vec<String>,
}

/// `[agent]`: how the agent loop runs (Milestone 4).
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Most actions in one run before the agent stops and asks you.
    pub max_steps: u32,
    /// The same call this many times in a row means the model is stuck.
    pub max_repeats: u32,
    /// Extra tries when a reply comes back empty or unusable.
    pub max_retries: u32,
    /// Failed checks in a row, without fewer problems, before you're asked
    /// whether to go on (Milestone 6).
    pub max_fix_attempts: u32,
    /// Most problems from one failed check that go back to the model.
    pub check_max_errors: usize,
    /// Most tokens per model reply, reasoning included.
    pub reply_max_tokens: u32,
    pub approval: Approval,
    /// Commands that run without asking in "auto" mode, besides the verify
    /// command (Milestone 7). A command line must start with one of these and
    /// be a single plain command.
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    /// Checks the work after each edit and before "done". Empty: no check.
    #[serde(default)]
    pub verify_command: String,
    /// After each edit, the errors the language's server finds in the file
    /// (rust-analyzer, pyright, typescript-language-server), where it's installed.
    #[serde(default = "yes")]
    pub diagnostics: bool,
}

fn yes() -> bool {
    true
}

/// `[sandbox]`: a git worktree per task (Milestone 7).
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SandboxConfig {
    /// Work in a sandbox when the project is in a git repository.
    pub enabled: bool,
    /// Where the sandboxes' folders go. A relative path is from anvil.toml's folder.
    pub dir: PathBuf,
    /// What may run without asking in a sandbox (`[agent] approval` is for
    /// working in your project directly).
    pub approval: Approval,
}

/// `[route]`: which model works on a task, chosen once per task.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    /// The profile for questions and small chores. It also sorts the tasks.
    pub everyday: String,
    /// The profile for coding tasks.
    pub coding: String,
}

/// What the agent may do without asking. In the file: "ask", "auto" or "full".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Approval {
    /// Ask before every edit and command.
    Ask,
    /// Edits run on their own; other commands still ask.
    Auto,
    /// Nothing asks. The model can run any command in your project.
    Full,
}

/// Which kind of server a profile talks to. In the file: `"llama-server"` or `"ollama"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    LlamaServer,
    Ollama,
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BackendKind::LlamaServer => "llama-server",
            BackendKind::Ollama => "ollama",
        })
    }
}

/// How a profile's model is made to give structured replies (Milestone 2).
/// In the file: `"schema"` or `"tools"`. `anvil probe` measures which is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StructuredOutput {
    /// A JSON-schema grammar over the whole reply, with the schema in the prompt.
    #[default]
    Schema,
    /// The server's native tool calling.
    Tools,
}

/// `[profiles.<name>]`: one model on one backend, with its settings.
///
/// `Option<T>` fields may be left out of the file; serde then fills in `None`.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub backend: BackendKind,
    pub base_url: String,
    pub model: String,
    // llama-server only: what the start script loads.
    pub model_path: Option<PathBuf>,
    pub chat_template_file: Option<PathBuf>,
    pub gpu_layers: Option<u32>,
    pub ctx_size: Option<u32>,
    pub cache_type_k: Option<String>,
    pub cache_type_v: Option<String>,
    /// Leaves a mixture's experts in the model's file, for the processor to read.
    /// On a Mac that takes far less memory, and is a little slower.
    pub experts_in_file: Option<bool>,
    /// Tokens of a prompt read at once (`--batch-size`, `--ubatch-size`). More
    /// reads a long prompt faster on a GPU, and takes more of its memory. Left
    /// out: llama.cpp's own, 2048 and 512.
    pub batch_size: Option<u32>,
    pub ubatch_size: Option<u32>,
    /// Multi-token prediction: how many tokens the model guesses ahead, which
    /// it then checks at once. Faster, with the same answers. Left out: none.
    pub mtp_tokens: Option<u32>,
    /// The file that guesses, for a model that doesn't have it built in.
    pub mtp_file: Option<PathBuf>,
    /// The file that lets the model see pictures (its projector, `--mmproj`).
    /// Left out: it reads text only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj_file: Option<PathBuf>,
    // Sampling.
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub reasoning_effort: Option<String>,
    /// The router (Milestone 10): another effort for the plan, and for the
    /// steps after a failed check. Left out: `reasoning_effort`.
    pub plan_reasoning_effort: Option<String>,
    pub fix_reasoning_effort: Option<String>,
    /// Left out: `Schema`. `#[serde(default)]` fills in `StructuredOutput::default()`.
    #[serde(default)]
    pub structured_output: StructuredOutput,
    // Loading the model, when Anvil does it (routing, the window's Load button).
    /// Free RAM loading needs, in GB. With less, Anvil doesn't start the load.
    pub min_free_ram_gb: Option<f64>,
    /// A load not ready after this long is stopped. Left out: 60.
    pub load_timeout_secs: Option<u64>,
    /// Setup added it, so it runs with [`Config::setup`]. Never in a file.
    #[serde(skip)]
    pub from_setup: bool,
}

impl Profile {
    /// How long loading this model may take before it's stopped.
    pub fn load_timeout(&self) -> Duration {
        Duration::from_secs(self.load_timeout_secs.unwrap_or(LOAD_TIMEOUT_SECS))
    }
}

/// Everything that can go wrong while finding, reading or checking the file.
///
/// The `#[source]` errors are not repeated in the message: printing the whole
/// chain (anyhow's `{:#}`) shows them once, after a colon.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("no {FILE_NAME} found in {} or any folder above it", .start.display())]
    NotFound { start: PathBuf },

    #[error("cannot read {}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{} is not valid", .path.display())]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("{} has {} problem(s):\n{}", .path.display(), .problems.len(), bullets(.problems))]
    Invalid {
        path: PathBuf,
        problems: Vec<String>,
    },

    #[error("there is no profile named '{name}' (available: {})", .available.join(", "))]
    UnknownProfile {
        name: String,
        available: Vec<String>,
    },
}

/// Checks sampling settings. Shared by the config file and the command-line
/// overrides (`anvil chat --temperature ...`), so both follow the same rules.
pub fn sampling_problems(
    temperature: Option<f32>,
    top_p: Option<f32>,
    reasoning_effort: Option<&str>,
) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(t) = temperature
        && !(0.0..=2.0).contains(&t)
    {
        problems.push(format!("temperature = {t} must be between 0.0 and 2.0"));
    }
    if let Some(t) = top_p {
        // Written this way so NaN also counts as invalid.
        let valid = t > 0.0 && t <= 1.0;
        if !valid {
            problems.push(format!("top_p = {t} must be above 0.0 and at most 1.0"));
        }
    }
    if let Some(effort) = reasoning_effort
        && !REASONING_EFFORTS.contains(&effort)
    {
        problems.push(format!(
            "reasoning_effort = \"{effort}\" must be one of: {}",
            REASONING_EFFORTS.join(", ")
        ));
    }
    problems
}

impl ToolsConfig {
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let limits = [
            ("read_max_lines", self.read_max_lines),
            ("max_line_chars", self.max_line_chars),
            ("list_max_entries", self.list_max_entries),
            ("search_max_matches", self.search_max_matches),
            ("command_max_output_bytes", self.command_max_output_bytes),
        ];
        for (key, value) in limits {
            if value == 0 {
                problems.push(format!("[tools] {key} must be more than 0"));
            }
        }
        if self.command_timeout_secs == 0 {
            problems.push("[tools] command_timeout_secs must be more than 0".to_string());
        }
        // Below 0.5, "similar" means almost anything. NaN is in no range, so it's caught too.
        let similarity = self.fuzzy_min_similarity;
        if !(0.5..=1.0).contains(&similarity) {
            problems.push(format!(
                "[tools] fuzzy_min_similarity = {similarity} must be between 0.5 and 1.0"
            ));
        }
        // `first()` is `None` for an empty list, so an empty list counts as blank too.
        if self
            .shell
            .first()
            .is_none_or(|program| program.trim().is_empty())
        {
            problems
                .push("[tools] shell must name a program, e.g. [\"bash\", \"-lc\"]".to_string());
        }
        problems
    }
}

impl AgentConfig {
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.max_steps == 0 {
            problems.push("[agent] max_steps must be more than 0".to_string());
        }
        // 1 would stop at the first call: nothing is a repeat yet.
        if self.max_repeats < 2 {
            problems.push("[agent] max_repeats must be 2 or more".to_string());
        }
        if self.reply_max_tokens == 0 {
            problems.push("[agent] reply_max_tokens must be more than 0".to_string());
        }
        if self.max_fix_attempts == 0 {
            problems.push("[agent] max_fix_attempts must be more than 0".to_string());
        }
        if self.check_max_errors == 0 {
            problems.push("[agent] check_max_errors must be more than 0".to_string());
        }
        problems
    }
}

fn bullets(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| format!("  - {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Config {
    /// Finds the config file: `explicit` if given, otherwise the nearest
    /// `anvil.toml` in `start` or any folder above it (like git finds `.git`).
    pub fn find(explicit: Option<&Path>, start: &Path) -> Result<PathBuf, ConfigError> {
        if let Some(path) = explicit {
            return Ok(path.to_path_buf());
        }
        // `ancestors()` yields start, its parent, the parent's parent, ... up to the root.
        start
            .ancestors()
            .map(|dir| dir.join(FILE_NAME))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| ConfigError::NotFound {
                start: start.to_path_buf(),
            })
    }

    /// Reads, parses and checks the file at `path`.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml(&text, path)
    }

    /// Parses and checks TOML text. `path` is only used in error messages.
    pub fn from_toml(text: &str, path: &Path) -> Result<Self, ConfigError> {
        let mut config: Config = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        // A relative sandbox folder is relative to anvil.toml, not to wherever
        // you happen to run anvil. (`join` keeps a full path as it is.)
        if let Some(folder) = path.parent() {
            config.sandbox.dir = folder.join(&config.sandbox.dir);
        }
        let problems = config.problems();
        if problems.is_empty() {
            Ok(config)
        } else {
            Err(ConfigError::Invalid {
                path: path.to_path_buf(),
                problems,
            })
        }
    }

    /// The profile called `name`, or the default profile when `name` is `None`.
    /// Returns the name too, because the caller usually wants to show it.
    pub fn profile(&self, name: Option<&str>) -> Result<(&str, &Profile), ConfigError> {
        let name = name.unwrap_or(&self.profile);
        self.profiles
            .get_key_value(name)
            .map(|(key, profile)| (key.as_str(), profile))
            .ok_or_else(|| ConfigError::UnknownProfile {
                name: name.to_string(),
                available: self.profiles.keys().cloned().collect(),
            })
    }

    /// These settings, with the models setup added beside their own. Those
    /// keep the server and the limits they were tested with; how commands run,
    /// what's allowed and the rest stay as they are here.
    ///
    /// A model whose file was deleted since is left out.
    pub fn with_setup(&self, setup: &Config) -> Config {
        let mut all = self.clone();
        for (name, profile) in &setup.profiles {
            let file = profile.model_path.as_ref();
            if file.is_none_or(|file| file.is_file()) {
                let mut profile = profile.clone();
                profile.from_setup = true;
                all.profiles.insert(name.clone(), profile);
            }
        }
        // Without a [route] of your own, Auto chooses between setup's two.
        let there = |route: &&RouteConfig| {
            [&route.everyday, &route.coding]
                .iter()
                .all(|name| all.profiles.contains_key(*name))
        };
        let route = self.route.as_ref().or(setup.route.as_ref());
        all.route = route.filter(there).cloned();
        all.setup = Some(Box::new(Setup {
            server: setup.server.clone(),
            context: setup.context.clone(),
            reply_max_tokens: setup.agent.reply_max_tokens,
        }));
        all
    }

    /// What setup measured, if this profile is one of its own.
    fn setup_for(&self, profile: &Profile) -> Option<&Setup> {
        self.setup.as_deref().filter(|_| profile.from_setup)
    }

    /// The llama-server that runs this profile's model.
    pub fn server_for(&self, profile: &Profile) -> &ServerConfig {
        self.setup_for(profile)
            .map_or(&self.server, |setup| &setup.server)
    }

    /// How a task with this profile's model spends its context.
    pub fn context_for(&self, profile: &Profile) -> &ContextConfig {
        self.setup_for(profile)
            .map_or(&self.context, |setup| &setup.context)
    }

    /// Most tokens per reply of this profile's model.
    pub fn reply_max_tokens_for(&self, profile: &Profile) -> u32 {
        self.setup_for(profile)
            .map_or(self.agent.reply_max_tokens, |setup| setup.reply_max_tokens)
    }

    /// Setup's llama-server, where it isn't at the address of `[server]`.
    pub fn second_server(&self) -> Option<&ServerConfig> {
        let setup = self.setup.as_deref().map(|setup| &setup.server);
        setup.filter(|server| server.url() != self.server.url())
    }

    /// Every rule the types can't express. Collects all problems instead of
    /// stopping at the first, so you can fix them in one go.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();

        if !self.profiles.contains_key(&self.profile) {
            problems.push(format!(
                "profile = \"{}\" but there is no [profiles.{}] section",
                self.profile, self.profile
            ));
        }
        if let Some(route) = &self.route {
            for (key, name) in [("everyday", &route.everyday), ("coding", &route.coding)] {
                if !self.profiles.contains_key(name) {
                    problems.push(format!(
                        "[route] {key} = \"{name}\" but there is no [profiles.{name}] section"
                    ));
                }
            }
            if route.everyday == route.coding {
                problems.push(format!(
                    "[route] everyday and coding are both \"{}\": leave [route] out to use one \
                     model for everything",
                    route.coding
                ));
            }
        }
        let context = &self.context;
        if context.budget_tokens == 0 {
            problems.push("[context] budget_tokens must be more than 0".to_string());
        }
        // The conversation needs room too: the map gets at most half.
        if context.repo_map_tokens > context.budget_tokens / 2 {
            problems.push(format!(
                "[context] repo_map_tokens ({}) must be at most half of budget_tokens ({})",
                context.repo_map_tokens, context.budget_tokens
            ));
        }
        if context.map_max_file_bytes == 0 {
            problems.push("[context] map_max_file_bytes must be more than 0".to_string());
        }
        if context.map_signature_chars < 20 {
            problems.push(format!(
                "[context] map_signature_chars ({}) must be at least 20",
                context.map_signature_chars
            ));
        }
        problems.extend(self.tools.problems());
        problems.extend(self.agent.problems());
        if self.sandbox.dir.as_os_str().is_empty() {
            problems.push("[sandbox] dir must not be empty".to_string());
        }

        for (name, p) in &self.profiles {
            let at = format!("[profiles.{name}]");

            if !(p.base_url.starts_with("http://") || p.base_url.starts_with("https://")) {
                problems.push(format!("{at} base_url must start with http:// or https://"));
            }
            for problem in sampling_problems(p.temperature, p.top_p, p.reasoning_effort.as_deref())
            {
                problems.push(format!("{at} {problem}"));
            }
            for (key, effort) in [
                ("plan_reasoning_effort", &p.plan_reasoning_effort),
                ("fix_reasoning_effort", &p.fix_reasoning_effort),
            ] {
                for problem in sampling_problems(None, None, effort.as_deref()) {
                    problems.push(format!(
                        "{at} {}",
                        problem.replacen("reasoning_effort", key, 1)
                    ));
                }
            }
            if p.load_timeout_secs == Some(0) {
                problems.push(format!("{at} load_timeout_secs must be more than 0"));
            }
            // A range check, so NaN (in no range) is caught too.
            if let Some(gb) = p.min_free_ram_gb
                && !(0.0..=4096.0).contains(&gb)
            {
                problems.push(format!("{at} min_free_ram_gb = {gb} must be 0 or more"));
            }
            if let Some(ctx) = p.ctx_size {
                if ctx == 0 {
                    problems.push(format!("{at} ctx_size must be more than 0"));
                } else if self.context_for(p).budget_tokens > ctx {
                    problems.push(format!(
                        "[context] budget_tokens ({}) is larger than {at} ctx_size ({ctx})",
                        self.context_for(p).budget_tokens
                    ));
                }
            }

            match p.backend {
                BackendKind::LlamaServer => {
                    let server = self.server_for(p);
                    let expected = format!("{}:{}", server.host, server.port);
                    if !p.base_url.contains(&expected) {
                        problems.push(format!(
                            "{at} base_url {} does not point at [server] {expected}",
                            p.base_url
                        ));
                    }
                    for (key, value) in [
                        ("cache_type_k", &p.cache_type_k),
                        ("cache_type_v", &p.cache_type_v),
                    ] {
                        if let Some(v) = value
                            && !CACHE_TYPES.contains(&v.as_str())
                        {
                            problems.push(format!(
                                "{at} {key} = \"{v}\" must be one of: {}",
                                CACHE_TYPES.join(", ")
                            ));
                        }
                    }
                    if let Some(tokens) = p.mtp_tokens
                        && !(1..=16).contains(&tokens)
                    {
                        problems.push(format!("{at} mtp_tokens = {tokens} must be 1 to 16"));
                    }
                    if p.mtp_file.is_some() && p.mtp_tokens.is_none() {
                        problems.push(format!("{at} mtp_file needs mtp_tokens, such as 3"));
                    }
                    for (key, size) in
                        [("batch_size", p.batch_size), ("ubatch_size", p.ubatch_size)]
                    {
                        if let Some(size) = size
                            && !(32..=65536).contains(&size)
                        {
                            problems.push(format!("{at} {key} = {size} must be 32 to 65536"));
                        }
                    }
                    if let (Some(batch), Some(ubatch)) = (p.batch_size, p.ubatch_size)
                        && ubatch > batch
                    {
                        problems.push(format!(
                            "{at} ubatch_size = {ubatch} can't be more than batch_size = {batch}"
                        ));
                    }
                    if let Some(v) = &p.cache_type_v
                        && !FULL_PRECISION.contains(&v.as_str())
                        && !server.flash_attn
                    {
                        problems.push(format!(
                            "{at} cache_type_v = \"{v}\" needs [server] flash_attn = true"
                        ));
                    }
                }
                BackendKind::Ollama => {
                    let llama_only = [
                        ("model_path", p.model_path.is_some()),
                        ("chat_template_file", p.chat_template_file.is_some()),
                        ("gpu_layers", p.gpu_layers.is_some()),
                        ("cache_type_k", p.cache_type_k.is_some()),
                        ("cache_type_v", p.cache_type_v.is_some()),
                        ("experts_in_file", p.experts_in_file.is_some()),
                        ("batch_size", p.batch_size.is_some()),
                        ("ubatch_size", p.ubatch_size.is_some()),
                        ("mtp_tokens", p.mtp_tokens.is_some()),
                        ("mtp_file", p.mtp_file.is_some()),
                        ("mmproj_file", p.mmproj_file.is_some()),
                    ];
                    for (key, is_set) in llama_only {
                        if is_set {
                            problems.push(format!(
                                "{at} {key} only applies to llama-server; for Ollama, set it in Ollama"
                            ));
                        }
                    }
                }
            }
        }
        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small, valid config that tests modify with `.replace()`.
    const VALID: &str = r#"
profile = "local"

[server]
binary = 'C:\llm\llama-server.exe'
host = "127.0.0.1"
port = 8080
flash_attn = true
parallel = 1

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
allowed_commands = ["cargo test", "git status"]
verify_command = "cargo check"

[sandbox]
enabled = true
dir = 'C:\llm\sandboxes'
approval = "auto"

[profiles.local]
backend = "llama-server"
base_url = "http://127.0.0.1:8080/v1"
model = "m"
ctx_size = 32768
cache_type_v = "q8_0"
temperature = 1.0

[profiles.other]
backend = "ollama"
base_url = "http://127.0.0.1:11434/v1"
model = "m:20b"
"#;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::from_toml(text, Path::new("test.toml"))
    }

    /// What setup writes: one small model on a server of its own.
    fn setups(model: &Path) -> Config {
        let mut setup = parse(VALID).unwrap();
        setup.server.port = 18080;
        setup.server.extra_args = "--cache-ram 512".into();
        (setup.context.budget_tokens, setup.context.repo_map_tokens) = (3072, 384);
        setup.agent.reply_max_tokens = 1024;
        setup.tools.shell = vec!["powershell.exe".into()];
        let mut added = setup.profiles.remove("local").unwrap();
        (added.base_url, added.ctx_size) = (setup.server.url(), Some(4096));
        added.model_path = Some(model.to_path_buf());
        setup.profiles = [("local-coding".to_string(), added)].into();
        setup.profile = "local-coding".into();
        setup
    }

    #[test]
    fn setups_models_come_beside_your_own() {
        let yours = parse(VALID).unwrap();
        // Any file that's there.
        let all = yours.with_setup(&setups(&std::env::current_exe().unwrap()));
        let names: Vec<_> = all.profiles.keys().map(String::as_str).collect();
        assert_eq!(names, ["local", "local-coding", "other"]);
        assert_eq!(all.problems(), Vec::<String>::new());

        // Each runs as it was set up; what commands may do is up to your file.
        let (added, own) = (&all.profiles["local-coding"], &all.profiles["local"]);
        assert_eq!(all.server_for(added).extra_args, "--cache-ram 512");
        assert_eq!(
            (all.server_for(own).port, own.ctx_size),
            (8080, Some(32768))
        );
        let limits = |p| {
            (
                all.context_for(p).budget_tokens,
                all.reply_max_tokens_for(p),
            )
        };
        assert_eq!((limits(added), limits(own)), ((3072, 1024), (16384, 4096)));
        assert_eq!(all.second_server().unwrap().port, 18080);
        assert_eq!(
            (all.tools.shell, all.profile),
            (yours.tools.shell, yours.profile)
        );
    }

    #[test]
    fn a_model_from_setup_that_was_deleted_isnt_added() {
        let yours = parse(VALID).unwrap();
        let mut setup = setups(Path::new("gone.gguf"));
        let route = |everyday: &str, coding: &str| {
            let (everyday, coding) = (everyday.to_string(), coding.to_string());
            Some(RouteConfig { everyday, coding })
        };
        setup.route = route("local-chat", "local-coding");
        let all = yours.with_setup(&setup);
        assert!(!all.profiles.contains_key("local-coding"));
        // Nor does Auto choose between models that aren't there.
        assert_eq!((all.route.clone(), all.problems()), (None, Vec::new()));

        // Your own [route] stays.
        let mut yours = yours;
        yours.route = route("other", "local");
        assert_eq!(yours.with_setup(&setup).route, yours.route);
    }

    /// The anvil.toml in this repository must always load. If someone breaks it,
    /// this test fails before the app does.
    #[test]
    fn the_real_anvil_toml_is_valid() {
        let config = parse(include_str!("../../../anvil.toml")).unwrap();
        let (name, profile) = config.profile(None).unwrap();
        assert_eq!(name, "gpt-oss-20b");
        assert_eq!(profile.backend, BackendKind::LlamaServer);
    }

    #[test]
    fn valid_config_loads() {
        let config = parse(VALID).unwrap();
        assert_eq!(config.server.port, 8080);
        assert_eq!(config.server.extra_args, ""); // left out, so the default
        let (_, other) = config.profile(Some("other")).unwrap();
        assert_eq!(other.backend, BackendKind::Ollama);
        assert_eq!(other.temperature, None);
        // Left out, so the default.
        assert_eq!(other.structured_output, StructuredOutput::Schema);
    }

    #[test]
    fn structured_output_is_checked_by_name() {
        let tools = VALID.replace(
            "[profiles.other]",
            "[profiles.other]\nstructured_output = \"tools\"",
        );
        let config = parse(&tools).unwrap();
        let (_, other) = config.profile(Some("other")).unwrap();
        assert_eq!(other.structured_output, StructuredOutput::Tools);

        let typo = VALID.replace(
            "[profiles.other]",
            "[profiles.other]\nstructured_output = \"schemas\"",
        );
        let source = std::error::Error::source(&parse(&typo).unwrap_err())
            .unwrap()
            .to_string();
        // serde lists the allowed values for us.
        assert!(
            source.contains("schema") && source.contains("tools"),
            "{source}"
        );
    }

    #[test]
    fn a_typo_is_an_error_not_silently_ignored() {
        let err = parse(&VALID.replace("temperature", "temprature")).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
        // The toml error names the bad key; anyhow would print it after our message.
        let source = std::error::Error::source(&err).unwrap().to_string();
        assert!(source.contains("temprature"), "{source}");
    }

    #[test]
    fn unknown_profile_lists_the_available_ones() {
        let config = parse(VALID).unwrap();
        let err = config.profile(Some("nope")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "there is no profile named 'nope' (available: local, other)"
        );
    }

    #[test]
    fn all_problems_are_reported_together() {
        let text = VALID
            .replace("temperature = 1.0", "temperature = 5.0")
            .replace("budget_tokens = 16384", "budget_tokens = 65536")
            .replace("flash_attn = true", "flash_attn = false")
            .replace("model = \"m:20b\"", "model = \"m:20b\"\ngpu_layers = 99");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&text) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 4, "{problems:#?}");
        assert!(problems.iter().any(|p| p.contains("temperature = 5")));
        assert!(problems.iter().any(|p| p.contains("budget_tokens (65536)")));
        assert!(problems.iter().any(|p| p.contains("flash_attn = true")));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("gpu_layers only applies"))
        );
    }

    #[test]
    fn agent_settings_are_checked() {
        let config = parse(VALID).unwrap();
        assert_eq!(config.agent.approval, Approval::Ask);
        assert_eq!(config.agent.verify_command, "cargo check");

        let text = VALID
            .replace("max_steps = 25", "max_steps = 0")
            .replace("max_repeats = 3", "max_repeats = 1")
            .replace("max_fix_attempts = 3", "max_fix_attempts = 0")
            .replace("check_max_errors = 8", "check_max_errors = 0");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&text) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 4, "{problems:#?}");

        // A misspelled mode is caught by the type, with the allowed values.
        let text = VALID.replace("approval = \"ask\"", "approval = \"yolo\"");
        let Err(ConfigError::Parse { source, .. }) = parse(&text) else {
            panic!("expected a Parse error");
        };
        assert!(source.to_string().contains("ask"), "{source}");
    }

    #[test]
    fn the_router_efforts_are_checked() {
        let routed = "temperature = 1.0\nplan_reasoning_effort = \"high\"";
        let config = parse(&VALID.replace("temperature = 1.0", routed)).unwrap();
        let local = &config.profiles["local"];
        assert_eq!(local.plan_reasoning_effort.as_deref(), Some("high"));
        assert_eq!(local.fix_reasoning_effort, None);

        let typo = "temperature = 1.0\nfix_reasoning_effort = \"most\"";
        let Err(ConfigError::Invalid { problems, .. }) =
            parse(&VALID.replace("temperature = 1.0", typo))
        else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert!(problems[0].starts_with("[profiles.local] fix_reasoning_effort = \"most\""));
    }

    #[test]
    fn routing_is_off_unless_configured() {
        assert_eq!(parse(VALID).unwrap().route, None);

        let routed = VALID.replace(
            "[profiles.local]",
            "[route]\neveryday = \"local\"\ncoding = \"other\"\n\n[profiles.local]",
        );
        let route = parse(&routed).unwrap().route.unwrap();
        assert_eq!((&*route.everyday, &*route.coding), ("local", "other"));

        // A profile that isn't there, and the same one twice.
        let gone = routed.replace("coding = \"other\"", "coding = \"gone\"");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&gone) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert!(problems[0].contains("no [profiles.gone] section"));
        let twice = routed.replace("coding = \"other\"", "coding = \"local\"");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&twice) else {
            panic!("expected an Invalid error");
        };
        assert!(problems[0].contains("both \"local\""), "{problems:#?}");
    }

    #[test]
    fn load_limits_have_a_default_and_are_checked() {
        let config = parse(VALID).unwrap();
        let local = &config.profiles["local"];
        assert_eq!(local.load_timeout(), Duration::from_secs(60));

        let text = VALID.replace(
            "model = \"m:20b\"",
            "model = \"m:20b\"\nmin_free_ram_gb = 21\nload_timeout_secs = 90",
        );
        let config = parse(&text).unwrap();
        let other = &config.profiles["other"];
        assert_eq!(other.min_free_ram_gb, Some(21.0)); // 21 without a dot is fine too
        assert_eq!(other.load_timeout(), Duration::from_secs(90));

        let text = text.replace("= 21", "= -1").replace("= 90", "= 0");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&text) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 2, "{problems:#?}");
    }

    #[test]
    fn sandbox_settings_are_read() {
        let config = parse(VALID).unwrap();
        assert!(config.sandbox.enabled);
        assert_eq!(config.sandbox.approval, Approval::Auto);
        assert_eq!(config.agent.allowed_commands, ["cargo test", "git status"]);

        // A relative folder counts from anvil.toml's folder.
        let text = VALID.replace(r"dir = 'C:\llm\sandboxes'", "dir = 'sandboxes'");
        let config = Config::from_toml(&text, Path::new("project/anvil.toml")).unwrap();
        assert_eq!(config.sandbox.dir, Path::new("project").join("sandboxes"));
    }

    #[test]
    fn tool_limits_are_checked() {
        let text = VALID
            .replace("read_max_lines = 300", "read_max_lines = 0")
            .replace("fuzzy_min_similarity = 0.9", "fuzzy_min_similarity = 0.2")
            .replace("shell = [\"bash\", \"-lc\"]", "shell = []");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&text) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 3, "{problems:#?}");
        assert!(problems.iter().any(|p| p.contains("read_max_lines")));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("fuzzy_min_similarity = 0.2"))
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("shell must name a program"))
        );
    }

    #[test]
    fn context_settings_are_checked() {
        let config = parse(VALID).unwrap();
        assert_eq!(config.context.repo_map_tokens, 2048);

        let text = VALID
            .replace("repo_map_tokens = 2048", "repo_map_tokens = 9000")
            .replace("map_signature_chars = 160", "map_signature_chars = 5");
        let Err(ConfigError::Invalid { problems, .. }) = parse(&text) else {
            panic!("expected an Invalid error");
        };
        assert_eq!(problems.len(), 2, "{problems:#?}");
        assert!(problems.iter().any(|p| p.contains("at most half")));

        // 0 turns the map off: allowed.
        assert!(parse(&VALID.replace("repo_map_tokens = 2048", "repo_map_tokens = 0")).is_ok());
    }

    #[test]
    fn missing_default_profile_is_a_problem() {
        let err = parse(&VALID.replace("profile = \"local\"", "profile = \"gone\"")).unwrap_err();
        assert!(
            err.to_string().contains("no [profiles.gone] section"),
            "{err}"
        );
    }

    #[test]
    fn find_walks_up_to_the_nearest_config() {
        let root = std::env::temp_dir().join(format!("anvil-config-test-{}", std::process::id()));
        let deep = root.join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.join(FILE_NAME), VALID).unwrap();

        let found = Config::find(None, &deep);
        std::fs::remove_dir_all(&root).unwrap(); // clean up before asserting
        assert_eq!(found.unwrap(), root.join(FILE_NAME));
    }

    #[test]
    fn an_explicit_path_wins() {
        let path = Path::new("somewhere/else.toml");
        assert_eq!(Config::find(Some(path), Path::new(".")).unwrap(), path);
    }
}
