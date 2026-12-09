# Anvil

A desktop coding agent built for small local LLMs (7B to 32B) running on your own GPU.
Rust core, egui desktop app, llama.cpp's `llama-server` for inference.

**Status:** Milestone 4 (the agent loop) done. See [LEARNING.md](LEARNING.md) for
what we learned and decided.

## Requirements (Windows)

- Rust (stable, MSVC target) and Visual Studio Build Tools with the C++ workload
- An NVIDIA GPU with a recent driver
- llama.cpp `llama-server` (CUDA build) and a GGUF model, or Ollama. Paths and models are
  set in [anvil.toml](anvil.toml).

## Configuration

Everything lives in [anvil.toml](anvil.toml). Each model has a **profile**
(`[profiles.<name>]`) with its backend, URL, context size and sampling settings. The
top-level `profile = "..."` picks the default; `--profile <name>` picks another for one run.

## Run the inference server

```powershell
.\scripts\start-llama-server.ps1
```

`-Profile <name>` starts another llama-server profile; `-DryRun` prints the command without
starting it. If PowerShell blocks scripts, run `scripts\start-llama-server.cmd` instead.
Stop the server with Ctrl+C. (Ollama profiles need the Ollama app running instead.)

## Chat with the model

```powershell
cargo run -p anvil-cli -- chat "Explain Rust lifetimes in two sentences."
```

- Leave out the prompt for an interactive chat (`/clear` forgets, `/exit` quits).
- Ctrl+C stops an answer while it streams; the partial answer is kept.
- `--show-reasoning` also prints the model's thinking (dimmed).
- `--temperature`, `--top-p`, `--reasoning-effort`, `--max-tokens`, `--system` override the
  profile for one run.
- `anvil profiles` lists the profiles; `-v` prints debug logs.

The answer goes to stdout and everything else to stderr, so `anvil chat "..." > answer.md`
saves just the answer.

## Structured replies (tool calls)

```powershell
cargo run -p anvil-cli -- act "Show me lines 40 to 60 of src/config.rs"
```

prints the single next tool call the model chose, as checked JSON. The reply is forced
into the tool-call schema in one of two ways, set per profile with `structured_output`
(`"schema"` or `"tools"`) or for one run with `--strategy`.

```powershell
cargo run -p anvil-cli -- probe --repeat 10
```

runs 12 deliberately hard prompts with both ways and prints how often each one was
right, wrong, unfinished or invalid. Use it to choose `structured_output` for a new model.
`--case <part of a name>` runs only some cases; `cargo run -p anvil-tools --example schema`
prints the tool-call schema itself.

## Run the tools

```powershell
cargo run -p anvil-cli -- act --run --project C:\path\to\a\project "run the tests"
```

runs the tool call too, inside the `--project` folder (default: the current folder).
Reading, listing and searching just run; an edit or a command asks first (`[y/N]`, and
no answer means no). The five tools:

| Tool | What it does |
|------|--------------|
| `read_file` | a file's lines, numbered; at most `read_max_lines` per call |
| `list_dir` | a folder's entries (up to 3 levels deep), without what `.gitignore` hides |
| `search` | ripgrep's engine; lowercase ignores case; an invalid regex is searched as plain text |
| `edit` | replaces one piece of text: exact match, then ignoring whitespace, then fuzzy; an empty `search` creates a new file |
| `run_command` | runs the command line through `[tools] shell`, with a time and output limit |

No tool goes outside the project folder or into `.git`. The limits and the shell are in
the `[tools]` section of [anvil.toml](anvil.toml). Commands run in WSL's Ubuntu by default,
which needs its own Rust for `cargo` commands (`rustup` inside Ubuntu); a Git Bash line is
there to switch to.

## Run the agent

```powershell
cargo run -p anvil-cli -- run --project C:\path\to\a\project "make cargo test pass"
```

The agent writes a short plan, then takes one action per step: a tool call, `done`, or
`ask_user` (a question for you). Each tool result goes back to the model, errors included.
After every edit the `verify_command` runs (default `cargo check --quiet`), and `done` is
only accepted once it passes. Every step is printed; an edit always shows its diff.

What may run without asking (`--approval`, default `[agent] approval`):

| Mode | Asks before |
|------|-------------|
| `ask` | every edit and every command |
| `auto` | commands other than the verify command (edits just run) |
| `full` ⚠ | nothing: the model can run any command in the project |

It stops and asks you after `max_steps` steps, and gives up when the model repeats the
same call or can't produce a usable reply. Ctrl+C stops it. Other flags: `--verify
"<command>"` (`""` for none), `--max-steps`, `--show-reasoning`, `--show-results`. The
limits are in the `[agent]` section of [anvil.toml](anvil.toml).

## Check the server

```powershell
.\scripts\smoke-test.ps1
```

It checks health, a chat reply, tokens/sec, prompt-cache reuse and JSON-schema output.

## Develop

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test -p anvil-tools -- --ignored` also runs the test that needs WSL.

## Layout

```
anvil.toml             all configuration: server, budgets, one profile per model
crates/anvil-config    reads and checks anvil.toml
crates/anvil-llm       streaming chat client for OpenAI-compatible servers, structured replies
crates/anvil-tools     the agent's five tools: the calls and their schema, and what each one does
crates/anvil-agent     the agent loop: plan, act, verify, as a stream of events
crates/anvil-cli       the `anvil` command: run, chat, act, probe, profiles
.cargo/                Cargo settings (short build-output path, see LEARNING.md decision 8)
scripts/               start the server, smoke test
exercises/             small learning programs, one per milestone
LEARNING.md            concepts, decisions and numbers, one entry per milestone
```

Still to come: `anvil-context`, `anvil-sandbox`, `anvil-gui`.
