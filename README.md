# Anvil

A desktop coding agent built for small local LLMs (7B to 32B) running on your own GPU.
Rust core, egui desktop app, llama.cpp's `llama-server` for inference.

**Status:** Milestone 1 (streaming chat from the command line) done. See
[LEARNING.md](LEARNING.md) for what we learned and decided.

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

## Layout

```
anvil.toml             all configuration: server, budgets, one profile per model
crates/anvil-config    reads and checks anvil.toml
crates/anvil-llm       streaming chat client for OpenAI-compatible servers
crates/anvil-cli       the `anvil` command
.cargo/                Cargo settings (short build-output path, see LEARNING.md decision 8)
scripts/               start the server, smoke test
exercises/             small learning programs, one per milestone
LEARNING.md            concepts, decisions and numbers, one entry per milestone
```

Still to come: `anvil-tools`, `anvil-context`, `anvil-agent`, `anvil-sandbox`, `anvil-gui`.
