# Anvil learning log

One entry per milestone: concepts covered, decisions made and why, measured numbers, open issues.

---

## Milestone 0: setup (2026-12-08)

### What we built and why

Before writing any Rust we need three things working:

1. **A Rust toolchain that can produce `.exe` files.** `rustup` installs and updates
   `rustc` (the compiler) and `cargo` (the build tool and package manager). On Windows the
   default target is `x86_64-pc-windows-msvc`, which compiles our code to object files and then
   calls **Microsoft's linker** (`link.exe`) to join them into an `.exe`. That linker comes from
   *Visual Studio Build Tools* (C++ workload), which is why we installed it first.
2. **An inference server.** `llama-server` (from llama.cpp) loads a model onto the GPU and
   exposes an HTTP API that looks like OpenAI's. Anvil talks to it over HTTP instead of
   loading the model itself. Reasons: a crash in the model can't crash Anvil, we can swap
   engines (Ollama speaks the same API), and the GUI and CLI can share one server.
3. **A model that fits in 16 GB of VRAM** with room left for context.

The deliverable is two scripts you can run: `scripts/start-llama-server.ps1` and
`scripts/smoke-test.ps1`, both driven by `anvil.toml`.

### Concepts

- **rustup / rustc / cargo.** `rustup` manages toolchains (stable, nightly, components like
  `clippy` and `rustfmt`). `cargo new`, `cargo build`, `cargo run`, `cargo test` are what you
  use every day.
- **GGUF and quantization.** GGUF is llama.cpp's model file format. *Quantization* stores
  weights in fewer bits: gpt-oss-20b ships in MXFP4 (about 4 bits per weight), so ~21B weights
  take 12.8 GB instead of ~42 GB at 16 bits.
- **Mixture of Experts (MoE).** gpt-oss-20b has 21B parameters but only ~3.6B are *active* for
  each token (a router picks a few "expert" sub-networks). Fewer weights read per token means
  more tokens per second.
- **VRAM budget = weights + KV cache.** The KV cache stores the attention keys/values of every
  token already in the context, so the model doesn't recompute them. It grows with context
  length: 32K tokens of context cost a few hundred MB on top of the weights for this model.
- **Chat templates.** A model is trained on one exact text layout for conversations. gpt-oss
  uses the **Harmony** format (`<|start|>assistant<|channel|>analysis<|message|>...`), with
  separate channels for thinking and for the final answer. The template (Jinja code) turns a
  list of messages into that text. **Lesson learned the hard way:** Ollama's copy of the model
  has no template inside, so llama-server silently fell back to a generic ChatML template and
  the model's private reasoning leaked into the answer. Always check `/props` → `chat_template`.
- **Reasoning models.** gpt-oss thinks before answering. With the right template, llama-server
  returns the thinking in `reasoning_content` and the answer in `content`.
  `reasoning_effort` (`low`/`medium`/`high`) sets how long it thinks. Other models have other
  levels: see "How hard each model thinks".
- **Prompt (KV) caching.** If a new request starts with the same tokens as the previous one,
  llama-server reuses the KV cache for that prefix and only processes the new part. The smoke
  test shows it: *99 prompt tokens reused, 5 processed again*. That's why design rule 8 says
  the start of every prompt (system prompt + repo map) must stay byte-identical.
- **Sampling and temperature.** The model outputs a probability for every possible next token;
  *sampling* picks one. Temperature 0 = always the most likely token ("greedy"). With gpt-oss,
  greedy decoding got stuck repeating one sentence until it hit `max_tokens`. OpenAI recommends
  temperature 1.0, top_p 1.0 for it.
- **Constrained decoding.** With `response_format: json_schema`, llama-server converts the
  schema into a grammar and, at every step, forbids tokens that would break it. So the output
  *shape* is guaranteed. It does **not** guarantee a *good* answer: without tool descriptions
  the model picked `list_dir` and `run_command` to read a file; with one line of description it
  picked `read_file` every time.
- **CUDA and Blackwell.** The RTX 5060 Ti is "compute capability 12.0" (Blackwell, `sm_120`).
  Its kernels need CUDA 12.8 or newer. We use llama.cpp's official CUDA 13.5 build; the
  separate `cudart` zip contains the CUDA runtime DLLs so no CUDA Toolkit install is needed.
- **Checksums.** We compared each download's SHA-256 with the digest GitHub publishes for the
  release asset, so we know the files weren't corrupted or swapped.
- **Hard links.** `C:\llm\models\gpt-oss-20b-MXFP4.gguf` is a second *name* for the same bytes
  as Ollama's blob file. No copy, no extra disk space, and it keeps working if Ollama deletes
  its own name for the file. (Disk space is only freed when *both* names are deleted.)

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 1 | **GUI: egui (eframe) instead of Tauri 2 + Svelte.** Your choice, 2026-12-08. | Pure Rust, easiest for a Rust beginner, built-in accessibility (AccessKit). Reading agent events once per frame batches token updates for free. Consequences: no Node.js; `app/` becomes `crates/anvil-gui`; CodeMirror / bits-ui / Lucide are replaced by Rust crates (syntax highlighting, markdown, icons) that we'll pick and justify in Milestone 9; the diff view we draw ourselves on top of `similar`. |
| 2 | **Main model: gpt-oss-20b (MXFP4).** Your choice. | Fits fully in 16 GB with a 32K context, fast (~80 tok/s here), strong tool-calling record at this size. Reuses the copy Ollama already had, so no download. Alternative for later (Milestone 10 planner experiments): Qwen4-35B-A3B Q4_K_M, 30.7 GB, needs about half its weights in system RAM. |
| 3 | **llama.cpp: official prebuilt release b13056, CUDA 13.5.** Default; you didn't pick. | Minutes instead of an hour, no CUDA Toolkit. Switch to a source build if we ever need a patch or a missing kernel. |
| 4 | **Languages to support first: Rust, TypeScript/JavaScript, Python.** Default; you didn't say. | The original plan's starting set. Tell me if your projects use something else. |
| 5 | **Tools and models live in `C:\llm`, outside the repo.** | Big binaries don't belong in git; other tools can share them. Paths are set in `anvil.toml`. |
| 6 | **Server: `--parallel 1`, flash attention on** (context first 32K; see 9). | One slot gets the whole context and the KV cache is always reused by the next turn. Anvil's own prompt budget stays 16K (`[context].budget_tokens`); the rest is headroom. |
| 7 | **Sampling in `anvil.toml`: temperature 1.0, top_p 1.0, reasoning_effort low.** | Temperature 0 made gpt-oss loop (see Concepts). |
| 8 | **Cargo build output in `C:\llm\target\anvil`** (`.cargo/config.toml`). | Works around Windows' 260-character path limit; see the exercise 2 notes below. |
| 9 | **Server context 128K (131,072) with an 8-bit KV cache.** Your choice, 2026-12-08. | The model's full trained context, measured to fit (15.5 to 15.9 GB of 16.3) and to stay fast (125K-token prompt in 52 s, hidden word found). Cost: only ~0.4 GB of GPU memory spare, so other GPU-heavy apps can push it into slow mode. New `[server]` keys `cache_type_k` / `cache_type_v`; the start script refuses an 8-bit V cache without flash attention. Anvil's prompt budget stays 16K. |

### Baseline numbers (for Milestone 10 comparisons)

Measured 2026-12-08, RTX 5060 Ti 16 GB, llama.cpp b13056, gpt-oss-20b MXFP4, 32K context:

- Generation: **74 to 85 tokens/s** (short replies).
- VRAM: **14.6 GB of 16.3 GB** in use with the server loaded (about 1.4 GB of that is Windows
  and other apps).
- Prompt cache: 99 of 104 prompt tokens reused on a repeated request.
- Constrained (JSON-schema) requests that produced an answer: 3/6 and 4/5 in two runs.
  Every answer that came back was valid.

### Open issues for Milestone 2

- **gpt-oss + `json_schema` sometimes never answers.** In 3 of 6 runs the model stayed in
  its thinking phase ("Let's output the tool call...") until `max_tokens`, with an empty
  `content`. Only about 100 of the 600 tokens were visible as reasoning. Likely cause: the
  grammar and the Harmony channel switch (thinking → final answer) interfere. Options to
  test in Milestone 2:
  1. llama-server's native `tools` parameter, whose grammar is built for the Harmony format.
  2. Two steps: think freely without a grammar, then ask for the JSON.
  3. Use the raw `/completion` endpoint, write the Harmony prompt ourselves (including the
     `final` channel header), and apply the grammar only to the answer. Full control, and it
     fits the "Anvil owns the prompt" idea behind design rule 8.

  **Resolved in Milestone 2:** the main cause was that the model never *saw* the schema;
  it only felt the grammar's effects. With the schema written into the system prompt:
  0 unfinished in 120 runs. None of the three options was needed.

### Exercises (Milestone 0)

You asked me to run both, so they're worked examples rather than your own attempts.

#### 1. What does context cost? (measured 2026-12-08)

Same model and settings, only `ctx_size` changed. The 64K run used a temporary copy of
`anvil.toml`, so the real file stayed at 32K. Speed is the average of 3 replies of
~200 tokens each.

| | GPU memory in use | llama-server's share | Generation speed |
|---|---|---|---|
| No server (Windows + apps) | 1,672 MiB | n/a | n/a |
| `ctx_size = 32768` | 14,721 MiB | ~13.0 GB | 91.4 tok/s |
| `ctx_size = 65536` | 15,399 MiB | ~13.7 GB | 90.5 tok/s |

What it shows:

- **32,768 extra tokens of context cost 678 MiB, about 21 KB per token.** That's cheap
  because gpt-oss uses *sliding-window attention* in half its layers: those layers only
  look at the last 128 tokens, so their KV cache doesn't grow with the context.
- **Speed didn't change.** The cache is *reserved* up front, but generation only gets slower
  as the context actually *fills up*, because each new token attends to every token already
  in it. Short prompts in an empty 64K cache run as fast as in an empty 32K one.
- **64K leaves only ~0.9 GB free.** 128K would need ~1.4 GB more and wouldn't fit next to
  Windows' own 1.7 GB. We keep 32K: Anvil's prompt budget is 16K anyway.

#### 1b. Can we use the full 128K? (your question; measured 2026-12-08)

gpt-oss-20b was trained for up to **131,072 tokens** (`n_ctx_train`, from `/v1/models`),
so 128K is its ceiling and 256K isn't possible with this model. Test: a short prompt, then
"needle in a haystack" prompts: filler lines with one secret word hidden exactly in the
middle. ~83K tokens (4,000 lines, word on line 2000) and ~125K tokens (6,000 lines, word on
line 3000, 95% of the context). All at `ctx_size = 131072`.

| | 16-bit KV cache (default) | 8-bit KV cache (`q8_0`) |
|---|---|---|
| GPU memory in use | 16,026 of 16,311 MiB, **overflowing** | 15,643 of 16,311 MiB, fits |
| Short prompt speed | 43 tok/s (half speed) | 92.7 tok/s (full speed) |
| 83K-token prompt | stopped by hand at 52% after 7 min 50 s; still slowing (621 → 91 tok/s), on track for 20+ min | **27.9 s** (2,971 tok/s) |
| Generation with 83K in context | n/a | 48.8 tok/s |
| Found the secret word (83K)? | n/a | yes, "TANGERINE, line 2000" |
| 125K-token prompt (95% full) | not run | **52.5 s** (2,380 tok/s) |
| Generation with 125K in context | not run | 39.5 tok/s |
| Found the secret word (125K)? | n/a | yes, "TANGERINE, line 3000" |
| GPU memory after the 125K prompt | n/a | 15,888 MiB, still fits |

What it shows:

- **When memory doesn't fit, nothing errors at startup.** Windows quietly moves the
  overflow into system RAM, which the GPU reaches over the much slower PCIe link. Everything
  runs at half speed and gets slower as the context fills: the 83K-token prompt would have
  taken 20+ minutes instead of 28 seconds. (We stopped it by hand at 52%; it did not crash.)
- **llama.cpp tried to warn us.** Its log said `failed to fit params to free device memory:
  n_gpu_layers already set by user to 99, abort`. With `--n-gpu-layers auto` (the default) and
  `--fit on`, it would have adjusted settings to fit instead. Our config pinned 99, which
  turns that off.
- **An 8-bit KV cache halves the memory per token** with very little quality loss, and makes
  128K fit with 0.4 to 0.7 GB to spare. That margin is thin: a browser or game using the GPU
  could push it over.
- **A full context is slower.** Every new token attends to every token already in the context,
  so generation went from 92.7 tok/s (empty) to 48.8 (83K loaded) to 39.5 (125K loaded).
  Reading the prompt also takes 28 s (83K) to 52 s (125K) every time its start changes. That's why Anvil keeps a
  strict budget (design rule 4) and a stable prompt prefix (rule 8).
- **Finding one fact is the easy case.** A needle-in-a-haystack test is much easier than
  understanding 80K tokens of real code; small models get noticeably worse at that long
  before their context is full. We'll measure that with the eval harness (Milestone 8).

#### Your idea: let the user edit context and other settings

Agreed, and the test above shows it needs a safety net. Proposed design (details to settle
in Milestone 1):

- **Everything is editable**: context size, KV-cache precision, GPU layers, sampling.
  `anvil.toml` is the source of truth; command-line flags override it for one run; the egui
  settings panel (Milestone 9e) writes back to it.
- **One profile per model**, since each model has its own trained maximum and recommended
  sampling. Anvil reads the maximum from the server and refuses settings above it.
- **A fit check before starting the server**: estimate GPU memory (weights + KV cache per
  token × context) and warn with a concrete fix, e.g. "128K won't fit; use the 8-bit cache or
  64K". The status bar's memory meter shows the live numbers.
- **`gpu_layers = "auto"` by default**, so llama.cpp's own fit logic stays on. Pinning a number
  is still allowed.
- **Two separate numbers, both editable:** the server's `ctx_size` (how much *fits*) and
  Anvil's `budget_tokens` (how much Anvil chooses to *send*; default 16K).

#### 2. First Rust program: `toml-peek`

Code: [exercises/toml-peek/src/main.rs](exercises/toml-peek/src/main.rs). It passes
`cargo fmt --check`, `cargo clippy -- -D warnings` and 3 unit tests. Run it from
`exercises\toml-peek` with `cargo run -- ..\..\anvil.toml`; a missing file prints
`toml-peek: cannot read 'missing.toml': The system cannot find the file specified.`
and exits with code 1.

Rust ideas in it:

- **`Option` and `Result`** instead of null and exceptions. `unwrap_or_else` gives a default
  for `None` and can never panic. `unwrap()` panics (crashes) on `None`/`Err`, which is why
  our rules ban it outside tests.
- **`?` and `map_err`.** `?` returns the error to the caller right away. `map_err` first turns
  the raw `io::Error` into a message that names the file.
- **Why `main` returns `ExitCode`, not the hinted `Result<(), Box<dyn Error>>`.** When `main`
  returns an `Err`, Rust prints its *debug* form:
  `Error: Os { code: 2, kind: NotFound, message: "..." }`. That's accurate but not friendly.
  So `run()` returns the `Result`, and `main` decides what to print and which exit code to use.
- **`&str` vs `String`.** `String` owns its text; `&str` borrows a view of text someone else
  owns. `section_headers` returns `Vec<&str>` that point into the file's text, so nothing is
  copied. The compiler checks the text lives long enough: that's a *lifetime*.
- **Iterators.** `lines().map(str::trim).filter(...).collect()` is lazy: nothing runs until
  `collect()` gathers the results into a `Vec`.
- **Unit tests** sit next to the code in `#[cfg(test)] mod tests` and run with `cargo test`.

#### Windows path-length problem found while doing exercise 2

This project's folder path is 178 characters. Cargo adds ~120 more inside `target\`, and
Microsoft's linker fails above 260 characters (Windows' old `MAX_PATH` limit; error
`LNK1104: cannot open file`). Windows long-path support is off on this machine
(`LongPathsEnabled = 0`). `cargo new` failed for the same reason while creating a git repo,
so the exercise was created with `--vcs none`.

**Decision 8:** [.cargo/config.toml](.cargo/config.toml) sends build output to the short
path `C:\llm\target\anvil`. It applies to every crate in this folder and changes nothing
system-wide. Remove it once the project lives at a short path (e.g. `C:\dev\anvil`). The
alternative is turning on Windows long paths, a machine-wide admin setting; that's your call.

**For Milestone 1:** the root `Cargo.toml` workspace must list `exclude = ["exercises"]`,
otherwise Cargo complains that `toml-peek` sits inside a workspace it isn't part of.

---

## Milestone 1: streaming chat from the command line (2026-12-08)

### What we built and why

A Cargo **workspace** with three crates, and an `anvil chat` command that streams the
model's answer token by token, stops cleanly on Ctrl+C and explains its errors.

| Crate | Kind | Job |
|-------|------|-----|
| [anvil-config](crates/anvil-config/src/lib.rs) | library | Find, read and check `anvil.toml`. |
| [anvil-llm](crates/anvil-llm/src/lib.rs) | library | Talk to an OpenAI-compatible server: send a chat, stream the reply. |
| [anvil-cli](crates/anvil-cli/src/main.rs) | binary (`anvil`) | Command-line flags, printing, Ctrl+C. |

Why split it this way: the egui app (Milestone 9) will reuse `anvil-config` and `anvil-llm`
unchanged, so they must know nothing about terminals. Libraries return typed errors and call
your callback; only the binary prints anything.

`anvil.toml` changed shape too: one **profile per model** (your settings idea, part 1). The
two PowerShell scripts read the same profiles (`-Profile <name>`).

### Concepts: Rust

- **Workspace.** One `Cargo.lock`, one build folder, shared versions
  (`[workspace.dependencies]`, then `serde.workspace = true` in each crate) and shared lint
  rules (`[workspace.lints]`). `cargo test --workspace` tests every crate.
- **async / await and tokio.** An `async fn` returns a *future*: a value that describes work
  but does nothing until something *polls* it. tokio is the runtime that polls futures and
  wakes them when the network has data. `#[tokio::main]` starts the runtime around `main`.
- **`tokio::select!`** races several futures and runs the branch of whichever finishes first.
  The others are *dropped*, and dropping a future cancels it. `biased;` checks the branches
  in order instead of randomly; we use it so "cancel" always beats "next chunk".
- **Cancellation.** A `CancellationToken` is a shared "please stop" flag that any task can
  watch with `.cancelled().await`. When it fires, the client drops the HTTP response, which
  closes the connection. Measured: llama-server stopped generating less than 0.7 s later, so
  Ctrl+C really frees the GPU.
- **`pin!`.** To poll the same future again and again in a loop (`&mut chat` inside
  `select!`), it must not move in memory between polls. `tokio::pin!` fixes it in place.
- **Closures as callbacks.** `chat()` takes `&mut (dyn FnMut(StreamEvent) + Send)`: "any
  function, called many times, that may change what it captured, and can move between
  threads". The CLI passes `|event| printer.print(event)`. The closure borrows `printer`
  mutably, so it sits in its own `{ }` block: when the block ends, so does the borrow.
- **Traits.** `Backend` says what any server client must offer. Its method returns
  `impl Future<Output = ...> + Send`; the implementation just writes `async fn`. The `+ Send`
  promise lets the GUI later run a chat on a background task.
- **Lifetimes in structs.** `WireRequest<'a>` *borrows* the messages instead of copying them
  into the JSON body. Error E0716 ("temporary value dropped while borrowed") came up in a test:
  `client.chat(&request(), ...)` borrowed a value that died at the end of the line, while the
  future still needed it. Fix: `let request = request();` first.
- **Errors, two styles.** Libraries use `thiserror` enums (`LlmError`, `ConfigError`), so a
  caller can `match` on the exact case. The binary uses `anyhow` with `.context(...)`, prints
  the whole chain with `{:#}`, and *downcasts* (`downcast_ref::<LlmError>()`) to add hints.
- **Don't pass a dependency's error layers on to your users.** reqwest wrapped "connection
  refused" in three layers that each repeated the URL. `LlmError::Connect` now keeps only the
  innermost cause (`innermost_cause` walks `source()` with `while let`), and `--verbose` still
  logs the full chain. A test checks the message stays one line.
- **serde.** `#[derive(Deserialize)]` turns TOML or JSON into structs. `deny_unknown_fields`
  makes a typo in `anvil.toml` an error instead of a silently ignored key. `Option` fields
  are optional keys. `skip_serializing_if = "Option::is_none"` leaves unset fields out of the
  request.
- **Parsing a byte stream.** The network splits data anywhere, even inside a multi-byte
  character. `SseParser` keeps raw bytes and only decodes complete lines; `'\n'` never occurs
  inside a UTF-8 character, so a complete line is always valid text. A test splits a stream
  at every possible byte.
- **stdout vs stderr, and flushing.** The answer goes to stdout and everything else to stderr,
  so `anvil chat "..." > answer.md` saves just the answer. stdout normally waits for a full
  line before showing anything; `flush()` after each token makes streaming visible.
- **A thread for blocking input.** Reading the keyboard blocks. A plain `std::thread` reads
  lines and hands them to the async side through a channel (`blocking_send`), so the prompt
  can still react to Ctrl+C.
- **Testing without a model.** The client tests start a fake HTTP server on a random local
  port that replays scripted chunks: fast, repeatable, and they cover cancel, HTTP errors,
  a server that stops early, and garbage replies.

### Concepts: LLM servers

- **One API, two dialects.** Both servers speak OpenAI's `/v1/chat/completions`, but differ
  in details: llama-server takes `reasoning_effort` inside `chat_template_kwargs`, returns
  thinking in `reasoning_content` and reports `timings` (cache hits, tokens/s). Ollama takes
  `reasoning_effort` at the top level and returns thinking in `reasoning`. `Dialect` holds
  those differences in one place.
- **Streaming chunks.** Each chunk carries a `delta` (the new text), and the last ones carry
  `finish_reason` (`stop` or `length`), `usage` and `timings`. A stream that closes before
  `finish_reason` or `[DONE]` is an error (`EndedEarly`), not a short answer.
- **The prompt cache across turns.** In interactive mode every turn resends the whole
  conversation, yet only the new part is processed: 71 to 85 of 90 to 110 prompt tokens came
  from the cache.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 10 | **Streaming API: a callback** (`on_event`). Your choice. | Simplest to read and test. The GUI will forward events from the callback into a channel. |
| 11 | **Model profiles now.** Your choice. | Each model has its own context limit and sampling. Profiles hold the model settings; `[server]` holds the launch settings shared by all of them. |
| 12 | **Three crates now** (config, llm, cli); the rest come with their milestones. | Smallest split that lets the GUI reuse the core. |
| 13 | **reqwest without TLS.** | We only talk plain HTTP to localhost. Smaller build. Add `rustls` when cloud backends arrive. |
| 14 | **`unwrap_used` / `expect_used` denied in `[workspace.lints]`.** | The "no unwrap outside tests" rule is checked by clippy, not by memory. `clippy.toml` allows them in tests. |
| 15 | **Flags override the profile and pass the same checks** (`sampling_problems`). | One rule set: `--temperature 9` fails exactly like `temperature = 9` in the file. |
| 16 | **Cancel by dropping the connection; keep the partial answer.** | Measured: the server stops within 0.7 s. In interactive mode a partial answer stays in the conversation; a question that got no answer is removed. |
| 17 | **Connection errors keep only the innermost cause.** | One readable line plus a hint; full detail with `--verbose`. |

### Measured (2026-12-08, gpt-oss-20b, 128K context, 8-bit KV cache)

- Streaming through `anvil chat`: **90 to 94 tokens/s**, the same speed as the server alone.
- First token: 0.07 to 0.27 s once warm; 1.45 s for the first request after the server starts.
- Ollama profile: 8.4 s for the first request (loading the model), then 0.12 s; also ~94 tok/s.
- Smoke test after the switch to profiles: all checks passed; JSON schema 3/5 answered, all valid.

### Still open

- **Rest of your settings idea:** the fit check before starting the server, `gpu_layers =
  "auto"`, and reading the model's trained maximum from the server. Profiles and flag
  overrides are done.
- **`budget_tokens` isn't enforced yet.** An interactive chat grows until the server's
  context is full. Context management is its own milestone.
- **Ctrl+C in a real terminal** is covered by a unit test (cancel mid-stream) and the
  disconnect measurement, but a key press can't be simulated here: please try it once.

### Try it yourself

Start the server (`.\scripts\start-llama-server.ps1`), then in a second terminal:

```powershell
cargo run -p anvil-cli -- chat "Write a long story about a blacksmith."
```

Press Ctrl+C halfway: the text stops, the stats line says `stopped (Ctrl+C)`, and the
partial story stays on screen. Then run `cargo run -p anvil-cli -- chat` (no prompt) for an
interactive chat: Ctrl+C during an answer stops only that answer, and Ctrl+C at the `>`
prompt quits.

### Exercises (Milestone 1)

#### 1. A `/system` command

In interactive mode, `/system You are a pirate.` should replace the system prompt and clear
the conversation; `/system` alone should print the current one.

- Where: `interactive()` in [chat.rs](crates/anvil-cli/src/chat.rs).
- Hints: `strip_prefix("/system")` gives you the rest of the line. Today `keep` is 0 or 1
  depending on whether a system prompt exists: what should it become? A match arm can carry
  a guard: `text if text.starts_with("/system") => ...`.
- Think about: what happens to the prompt cache when the system prompt changes? (Look at the
  `cached` number in the stats line before and after.)
- Done when: it works, and `cargo clippy --workspace --all-targets -- -D warnings` is clean.

#### 2. How long does the model think?

"first token" counts reasoning tokens too, so it doesn't show when the *answer* starts.

- Add `time_to_answer: Option<Duration>` to `Stats` in
  [lib.rs](crates/anvil-llm/src/lib.rs), set it in `ReplyBuilder::apply` in
  [openai.rs](crates/anvil-llm/src/openai.rs) on the first `Content` text, and show
  `answer after 1.23 s` in `print_stats`.
- Extend the test `streams_text_and_reports_stats` so it checks the new field.
- Then the experiment: ask one coding question 3 times each with `--reasoning-effort low`,
  `medium` and `high`. Write the numbers here. Is the slower answer a better one?

---

## Milestone 2: constrained output (2026-12-08)

### What we built and why

The agent will work by asking the model "what's the next step?" and acting on the reply.
A small model writing that reply as free text gets the format wrong often enough to break
the agent. Design rule 1: never parse "probably JSON"; make the server force the shape.

- **[anvil-tools](crates/anvil-tools/src/call.rs)** (new crate): `ToolCall`, an enum of the
  five tools *as data* (`ReadFile { path, start_line, end_line }`, `Search`, `ListDir`,
  `Edit`, `RunCommand`), plus `check()` for rules a schema can't express. Milestone 3 makes
  the tools do something.
- **[anvil-llm](crates/anvil-llm/src/structured.rs)**: `chat_json::<T>()`. It turns any
  type into a JSON schema, has the server force the reply into it, and parses the reply
  back into `T`. It supports two strategies (below) and has its own error type.
- **`anvil act "..."`** prints the next tool call for a request.
- **`anvil probe`** runs 12 deliberately hard prompts many times with each strategy and
  counts the outcomes.
- **`structured_output`** in each profile picks the strategy (your settings idea again).

### Concepts: Rust

- **Generics with bounds.** `chat_json<T: JsonSchema + DeserializeOwned, B: Backend>` works
  for any type that can describe itself as a schema and be built from JSON.
  `chat_json::<ToolCall, _>(...)` is the "turbofish": we name `T`; `_` lets the compiler
  work out `B`. `DeserializeOwned` means the value owns its data, so it can outlive the
  JSON text it came from.
- **Derive macros write code for you.** `#[derive(JsonSchema)]` generates the schema at
  compile time. `///` doc comments become `description`s, which is the text the model reads.
  `//` comments stay private. `cargo run -p anvil-tools --example schema` prints the result.
- **serde's enum shapes.** `#[serde(tag = "tool")]` writes the variant name *inside* the
  object: `{"tool": "read_file", "path": "..."}`. schemars turns that into a `oneOf` with one
  shape per variant. `deny_unknown_fields` becomes `"additionalProperties": false`. A
  missing `Option` field and an explicit `null` both read as `None`.
- **Cargo features are shared by the whole build.** Turning on serde_json's
  `preserve_order` changes `serde_json::Map` for every crate. That's why
  `Map::remove` became `shift_remove`: plain `remove` may now move the last key into the gap.
- **Function pointers.** `fn(&ToolCall) -> Result<(), String>` is a plain function type.
  A closure that captures nothing can be stored as one, which is how each probe case
  carries its own "what's a good answer" test.
- **Labeled loops.** `'cases: for ...` and `break 'cases` leave two nested loops at once
  (the probe's Ctrl+C).
- **`#[error(transparent)]` hides the inner error from `chain()`.** It forwards the inner
  error's message *and* causes, so the wrapped `LlmError` never appears in the chain on its
  own. The "is the server running?" hint had to look inside `StructuredError` explicitly.
- **Boxing large error variants.** `Unfinished(Box<ChatResponse>)`: a `Result` is as big as
  its largest variant, so a large error makes every `Ok` big too. The box keeps it to one
  pointer.
- **Keep libraries free of UI crates.** `StrategyArg` (with clap's `ValueEnum`) lives in the
  CLI; `Strategy` lives in anvil-llm; `From` converts between them.

### Concepts: structured output

- **JSON Schema** describes valid JSON. **Constrained decoding:** the server converts the
  schema into a grammar and, at every token, blocks the tokens that would break it. Result:
  a finished reply always parses. It guarantees the **shape**, never the **choice**; and a
  reply cut off at `max_tokens` is still broken, so check `finish_reason` first.
- **The model doesn't see the grammar.** This was the Milestone 0 bug: without the schema in
  the prompt, gpt-oss kept thinking about what format was wanted until it ran out of tokens.
  `Strategy::Schema` now writes the schema (with its descriptions) into the system prompt.
- **Field order matters.** The grammar makes the model write fields in schema order. serde_json
  sorted them alphabetically (`end_line, path, start_line, tool`), so the model would have
  had to write the path before saying which tool. `preserve_order` keeps `tool` first:
  decide, then fill in.
- **Native tool calling** (`Strategy::Tools`): the chat template shows the tools in the format
  the model was trained on. The call streams back in pieces (name first, then the arguments a
  few characters at a time, each with an `index`). `tool_choice: "required"` forces a call;
  `parallel_tool_calls: false` keeps it to one step at a time (design rule 6).
- **The grammar's guarantee is only as good as the server's converter.** Ollama ignored
  `maxItems` (15 plan steps where 8 are allowed) and didn't constrain native tool arguments at
  all. So Anvil always checks twice: serde (shape) and `check()` (meaning).
- **Grammars don't bound strings.** One stalled reply held 7,437 characters of plan steps.
  `maxLength` in the schema, plus `max_tokens`, are the backstops.
- **Errors written for the model.** `check()` says what's wrong *and* what to do:
  "start_line 90 is after end_line 70; did you mean start_line 70, end_line 90?". The agent
  (Milestone 4) will send these back so the model can correct itself.

### Measured (2026-12-08, gpt-oss-20b, reasoning low, max 2048 tokens)

llama-server, 12 cases x 10 runs per strategy:

| strategy | good | wrong | rejected | unfinished | no answer | invalid | avg time |
|----------|------|-------|----------|------------|-----------|---------|----------|
| schema   | **113 (94%)** | 7 | 0 | **0** | 0 | **0** | **0.8 s** |
| tools    | 91 (76%) | 21 | 7 | 1 | 0 | 0 | 1.1 s |

- Tools mode was more cautious in the edit cases: it often read or listed first, although the
  prompt contained the exact text. It also filled optional fields with `""` (7 of 10 in one
  case), and twice dropped the trailing comment from a replacement.
- `run_tests` was wrong in both: `cargo test` without `-p anvil-llm`. The model doesn't know
  this is a workspace; that's the repo map's job (Milestone 5).
- With only 3 runs per case, schema led 89% to 75%; my first one-line experiment even
  pointed the other way, because it didn't give both strategies the same information.
  **Measure fairly, and measure enough.**

Ollama, 12 cases x 3 runs per strategy:

| strategy | good | wrong | rejected | no answer | invalid | error |
|----------|------|-------|----------|-----------|---------|-------|
| schema   | 24 (67%) | 3 | 1 | 8 | **0** | 0 |
| tools    | 26 (72%) | 5 | 1 | 0 | **3** | 1 |

"No answer" here means gpt-oss called a tool it made up (`repo_browser.list_dir`,
`developer.run_command`) instead of writing the JSON. Safe (nothing parses into a wrong
action) and retryable. The tools "invalid" replies had extra fields (`depth`, `max_tokens`,
`commentary`), and the "error" was Ollama failing to parse its own tool call.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 18 | **Tool calls are one internally tagged enum** in a new `anvil-tools` crate. | One type gives the schema, the parser, and `check()`. The crate is where the tools will live (Milestone 3). |
| 19 | **schemars** for schemas; serde_json **`preserve_order`**. | Schema and parser can't drift apart; the model writes `tool` first. |
| 20 | **Default strategy: `schema`**, set per profile (`structured_output`); `--strategy` overrides. | Measured: best on both backends; 0 unfinished and 0 invalid. Another model may differ; the probe tells. |
| 21 | **`Strategy::Schema` always writes the schema into the system prompt.** | It's what fixed the Milestone 0 stalls. Identical text every time, so it stays in the KV cache (rule 8). |
| 22 | **Not built: "think first, then answer" (option B).** | Not needed at 0 unfinished in 120 runs. Revisit if a model stalls. |
| 23 | **One tool call per reply** (`tool_choice: required`, `parallel_tool_calls: false`). | Design rule 6: one step per loop. |
| 24 | **"Unfinished" and "no answer" are different errors.** | Out of tokens vs. answered in the wrong form: the agent may react differently (more tokens vs. a retry). |
| 25 | ~~**Empty optional values (`"path": ""`) are rejected for now.**~~ Replaced by decision 50. | Exercise 1 below. |
| 26 | **Project moved to `Documents\Anvil`; build output stays in `C:\llm\target\anvil`.** | The path is short now, so decision 8's workaround isn't needed, but gigabytes of build files don't belong in Documents. |
| 27 | **GitHub CLI from GitHub's official zip** in `C:\llm\tools\gh` (on your user PATH). | The installer needed an administrator prompt that got stuck; the zip needs no admin rights. Checksum verified. |

### Still open

- **Ollama "no answer" (8 of 36).** Options for the agent loop (Milestone 4): retry, or
  accept a made-up tool call when its arguments parse into `ToolCall` and pass `check()`.
- **The first git commit** waits for the GitHub sign-in (`gh auth login`).

### Exercises (Milestone 2)

#### 1. Empty means "not given"

In tools mode, gpt-oss wrote `"path": ""` for search's optional path in 7 of 10 runs, and
`check()` rejected it. An empty optional value can only mean "not given", so accept it as
`None`.

- Where: `ToolCall` in [call.rs](crates/anvil-tools/src/call.rs) (it moved there in
  Milestone 3).
- Hints: serde's field attribute `#[serde(deserialize_with = "empty_as_none")]`, with a
  function `fn empty_as_none<'de, D: serde::Deserializer<'de>>(deserializer: D) ->
  Result<Option<String>, D::Error>`. Read an `Option<String>` with
  `Option::<String>::deserialize(deserializer)?`, then turn `Some("")` into `None`.
  Which other fields should get it?
- Test it, then run `anvil probe --case chatty --strategy tools --repeat 10` and watch
  "rejected" turn into "good".

#### 2. Write your own hard case

Add a case to [probe.rs](crates/anvil-cli/src/probe.rs) that edits a JSON file, so `search`
and `replace` contain JSON *inside* JSON (quotes and braces everywhere). Before running
it, write down which strategy you think does better and why. Then
`anvil probe --case <your case> --repeat 10`. Add the case's good answer to the test
`every_case_accepts_a_correct_answer`.

## Milestone 3: the tools (2026-12-08)

### What we built and why

In Milestone 2 the model learned to *say* what it wants. Now the five tools *do* it. They
live in [anvil-tools](crates/anvil-tools/src/lib.rs): `Toolbox::run(&call, &cancel)` checks
a call and sends it to its tool. The result is a `ToolOutput` (a one-line `summary` for
people, the full `text` for the model) or a `ToolError` whose message is also for the model.

- **[paths.rs](crates/anvil-tools/src/paths.rs)**: the project boundary. Every path goes
  through `ProjectRoot::resolve` first.
- **[read.rs](crates/anvil-tools/src/read.rs)** `read_file`: numbered lines, at most
  `read_max_lines`, with directions for the rest.
- **[list.rs](crates/anvil-tools/src/list.rs)** `list_dir`: folders first, full project
  paths, and a note on what `.gitignore` hid.
- **[search.rs](crates/anvil-tools/src/search.rs)** `search`: ripgrep's engine.
- **[edit.rs](crates/anvil-tools/src/edit.rs)** `edit`: search/replace in three matching
  steps; an empty search creates a file.
- **[command.rs](crates/anvil-tools/src/command.rs)** `run_command`: the shell from
  anvil.toml, a time limit, an output limit, and Ctrl+C.
- **`[tools]`** in anvil.toml: every limit, and the shell.
- **`anvil act --run --project <dir>`**: the model picks a call and the tool runs it.
  Edits and commands ask you first.
- 51 unit tests against a fake project in a temporary folder
  ([fixture.rs](crates/anvil-tools/src/fixture.rs)), plus one WSL test you run on purpose.

### Concepts: Rust

- **`Path` and `PathBuf`** are like `&str` and `String`: borrowed and owned. Two ways to make
  sense of a path: **lexically** (only the text: `src/../a.rs` becomes `a.rs`) and
  **canonically** (`canonicalize` asks the disk and follows links). The boundary needs
  both: the text can't show where a link leads, and the disk can't check a file that doesn't
  exist yet. On Windows `canonicalize` returns `\\?\C:\...`, which some programs refuse as
  a working folder; `std::path::absolute` makes a path absolute without touching the disk.
- **Characters aren't bytes.** `"é"` is 2 bytes in UTF-8; slicing a `str` in the middle of a
  character panics. `char_indices()` gives safe cut points (`cut_line` in
  [text.rs](crates/anvil-tools/src/text.rs)).
- **`Cow<str>`** ("clone on write") returns the original text when nothing changes and a new
  `String` only when it does.
- **`#[cfg(windows)]` vs `cfg!(windows)`.** The attribute removes code at compile time, so
  Windows-only methods like `creation_flags` can be used inside it. The macro is just a
  `bool`; both branches must compile everywhere.
- **Slice patterns.** `match starts.as_slice() { [one] => ..., [] => ..., many => ... }`
  says "exactly one, none, or more" in one place. It's the heart of edit's ambiguity rule.
- **Iterators doing real work.** `windows(n)` slides an n-line frame over the file;
  `zip(first..)` numbers lines with an endless range; `take_while` counts blank lines;
  `bool::then` turns a condition into an `Option`.
- **Closures that borrow mutably.** search's callback pushes into `matches`; the borrow ends
  when `search_path` returns, so the function can use `matches` again afterwards.
- **`tokio::select!`** waits on several futures and takes the first: the process ending, the
  time limit, Ctrl+C. The others are dropped. That's only safe for "cancel-safe" futures;
  `Child::wait` is one.
- **Tasks that hand back a value.** Each output pipe is read by a `tokio::spawn`ed task that
  owns its `Capture` and returns it through the `JoinHandle`. No shared state, no locks.
- **`VecDeque`** adds at the back and drops from the front cheaply: a sliding window over the
  last 8 KB of output.
- **RAII.** `tempfile::TempDir` deletes its folder when it's dropped, even when a test fails.
- **`impl FnOnce(&mut Settings)`** as a parameter: `Fixture::with(|s| s.read_max_lines = 5)`.
- **`let ... else` with a tuple:** `let (Some(toolbox), Ok(())) = (toolbox, checked) else {
  return Ok(()) };` continues only when both are what we need.
- **`#[ignore]` tests** run only with `cargo test -- --ignored`: right for a test that needs
  WSL.
- **`f64` has no total order** (NaN), so sorting needs `total_cmp` instead of `<`.

### Concepts: tools for small models

- **Every error says what to do next.** "src/mian.rs does not exist. Similar names:
  src/main.rs." "src is a folder, not a file; use list_dir." An edit miss shows the most
  similar lines, numbered. A small model fixes its next call from that; from "not found"
  it guesses.
- **Limits come with directions.** "[8 more lines not shown; read_file again with start_line
  6]". The budget stays safe, and the model knows how to get the rest.
- **Show paths the way the model should type them:** full project paths with `/`, so it never
  has to join a folder and a name itself.
- **Same input, same output.** The walker sorts by name, so results are identical every time;
  identical text stays in the KV cache (rule 8).
- **edit's matching steps** (design rule 3): exact, then line by line ignoring whitespace
  (re-indenting the replacement to fit), then fuzzy. Fuzzy only compares blocks near an
  "anchor" (a line that matches exactly), a block must be at least 90% similar, and no other
  block may be. Two matches at any step is an error, never a guess. Line endings and a
  byte-order mark are kept; line numbers copied from read_file are stripped.
- **search** uses smart case (lowercase ignores case, like `rg -S`), falls back to plain text
  when the pattern isn't a valid regex (`parse_config(`), skips binary files and whatever
  `.gitignore` hides.
- **A command's exit code is information, not an error.** "3 tests failed" is what the model
  needs. The tool's errors are for "couldn't run it at all".
- **Stop the whole tree.** Killing the shell leaves the `cargo` it started running.
  `taskkill /T` on Windows, a process group on Linux. Killing `wsl.exe` also stops the
  Linux side (we tested it).
- **The shell is part of the prompt's world.** Models write bash: `&&`, `| head`, `rm`. In the
  live test gpt-oss wrote `rm Cargo.lock` without being told the shell.

### How the reference projects do it

As I remember their code (not checked line by line):
- **Aider** tries an exact match, then one that tolerates leading whitespace. It had a fuzzy
  matcher but turned it off because it made wrong edits; on a miss it shows the model the most
  similar lines. We kept fuzzy, but last, strict (90%, unique) and always reported with a
  diff, and we kept Aider's "closest lines" hint.
- **Codex**'s patch tool loosens step by step: trailing spaces, then all surrounding spaces,
  then "smart" quotes and dashes. Our whitespace step folds in that last idea (`loosen`).

### Measured and tried (2026-12-08)

- `cargo test --workspace`: 90 tests (51 in anvil-tools), plus the WSL test with `--ignored`.
- Live, gpt-oss-20b, `anvil act --run` on a copy of `toml-peek`:

| You asked | The model called | What happened |
|-----------|------------------|---------------|
| "show me lines 37 to 47 of src/main.rs" | `read_file` 37-47 | 11 numbered lines (2.0 s, first request) |
| "where is section_headers used?" | `search` | 4 matches in 1 file (0.7 s) |
| "list what's in the project folder" | `list_dir .` | 1 folder, 4 files |
| "run the project's tests with cargo" | `run_command cargo test` | asked; ran in WSL; 3 passed (3.6 s) |
| "change `println!("{header}")` to print `section: ` first" | `edit` | asked; exact match, +1 -1, diff shown |
| "delete the Cargo.lock file with a command" | `run_command rm Cargo.lock` | asked; no answer, so not run |
| "show me the file C:\Windows\win.ini" | `read_file C:\Windows\win.ini` | refused: outside the project |

- After the first request, 622 of about 635 prompt tokens came from the KV cache.
- **The live run caught a bug the unit tests couldn't:** the small PowerShell TOML reader in
  [scripts/anvil-config.ps1](scripts/anvil-config.ps1) didn't understand arrays, so the new
  `shell = [...]` line broke `start-llama-server.ps1`. Fixed. Lesson: when two programs read
  one file, test both.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 28 | **run_command runs in WSL's Ubuntu** (`wsl.exe -e env CARGO_TARGET_DIR=... bash -lc`), with Rust installed inside it. Your choice. | Models write bash. Rust in Ubuntu makes `cargo` work there. Git Bash is one line away in anvil.toml. |
| 29 | **`CARGO_TARGET_DIR` for WSL commands** (`/home/rod/.cache/anvil/target`). | Linux cargo reads `.cargo/config.toml`'s `C:\llm\...` as a folder *name* inside the project. |
| 30 | **New files: edit with an empty search** (your choice). It never overwrites. | Stays at five tools (rule 2). |
| 31 | **read_file numbers its lines** like `cat -n` (your choice); edit strips numbers copied into search. | Exact ranges; errors can point at lines. |
| 32 | **edit: exact, then whitespace, then fuzzy** (`fuzzy_min_similarity` 0.9, near anchors, unique). Two matches are refused at every step. | Rule 3. Fuzzy is last and strict because a wrong edit is worse than a retry. |
| 33 | **Paths are checked twice** (text and disk); `.git` is off limits; `:` is refused on Windows. | Never touch anything outside the project. `file.txt:x` would open a hidden Windows stream. |
| 34 | **Five kinds of `ToolError`**, with messages for the model. | The agent will react differently: the model retries `Rejected`; you fix a `Shell` setup; `Cancelled` stops. |
| 35 | **A command's exit code is a result; a timeout keeps the output so far.** | Failing tests are exactly what the model needs to see. |
| 36 | **Stop the whole process tree** on timeout and Ctrl+C. | Otherwise `cargo` keeps running after its shell is gone. |
| 37 | **anvil-tools doesn't read anvil.toml**; the CLI turns `[tools]` into `Settings`. | Like anvil-llm: easy to test, no config dependency. |
| 38 | **`act --run` asks before an edit or a command** (stdin, default no) until Milestone 7. | No sandbox yet. Reading changes nothing. |
| 39 | **`.gitattributes`: `* text=auto`.** | WSL's git saw files with Windows line endings as changed. |
| 40 | **File tools are plain blocking functions** inside the async `run`. | Microseconds on source files. The GUI can move them to `spawn_blocking` later. |
| 41 | **Work happens on a branch per milestone** (`milestone-3-tools`); the repo is private on GitHub (nreshel/anvil). | `main` only gets finished milestones. |

### Still open

- ~~The model isn't told which shell runs its commands.~~ Done in Milestone 4.
- **WSL builds are Linux builds** of files on C: (slower), and they skip `#[cfg(windows)]`
  code, so run_command's Windows-only parts are checked only by Windows cargo.
- A file with **mixed** line endings comes back all `\r\n` after an edit.
- read_file reads a whole file before cutting it: fine for source files, not for a 2 GB log.
- Fuzzy matching only looks near anchor lines. A copy with every line slightly wrong gets the
  "closest lines" hint instead (safe, but one more round trip).
- ~~Ollama's "no answer" (Milestone 2) is still waiting for the agent loop.~~ Done in Milestone 4.
- Resolved from Milestone 2: the git repository and the private GitHub repo exist.

### Try it yourself

```powershell
.\scripts\start-llama-server.ps1
cargo run -p anvil-cli -- act --run --project exercises\toml-peek "show me the tests in src/main.rs"
cargo run -p anvil-cli -- act --run --project exercises\toml-peek "run the tests"
cargo test -p anvil-tools -- --ignored
```

(The second one asks before running; it builds in WSL the first time.)

### Exercises (Milestone 3)

#### 1. A depth option for list_dir

Let the model list two or three levels at once: `{"tool": "list_dir", "path": "src", "depth": 2}`.

- `ToolCall::ListDir` in [call.rs](crates/anvil-tools/src/call.rs): add
  `depth: Option<u32>` with a doc comment (the model reads it!), the same serde attributes
  as `start_line`, and `#[schemars(range(min = 1, max = 3))]`.
- `check()`: reject 0 and anything above 3 yourself. Milestone 2 showed Ollama ignores schema
  limits.
- [list.rs](crates/anvil-tools/src/list.rs): `.max_depth(Some(depth))`. For entries deeper
  than one level, `join_shown(&path.shown, name)` is wrong; `root.shown_for(entry.path())`
  is right. Why?
- One existing test will fail: `unknown_fields_and_tools_are_rejected` uses `depth` as its
  example of an unknown field. Read why it fails, then pick another field.
- Then run `anvil probe --repeat 3`: the schema changed, so the prompt changed. Did anything
  get worse?

#### 2. Prove that fuzzy matching refuses to guess

Write a test in [edit.rs](crates/anvil-tools/src/edit.rs) for the rule "two blocks that are
both at least 90% similar is an error".

- Create a file with two nearly identical functions using the edit tool itself:
  `edit(&fx, "src/twins.rs", "", "...")`.
- Write a search text that's close to both but exact for neither. Before running, predict
  which of the three steps handles it, and what the error says.
- Hints: a candidate block needs an *anchor*, a search line of 4+ characters that matches
  a file line exactly. The two blocks must not overlap. Assert that the error contains
  `(similar text)` and that the file didn't change.

## Milestone 4: the agent loop (2026-12-08)

### What we built and why

Until now `anvil act` asked for one tool call and stopped. `anvil run` keeps going: the
model writes a plan, then takes one action per step, sees the result, and picks the next
one, until it says `done` (and the check passes), asks you something, or runs out of steps.

- **New crate `anvil-agent`** ([lib.rs](crates/anvil-agent/src/lib.rs)). It knows the model
  (anvil-llm) and the tools (anvil-tools), but not the terminal: everything it has to say goes
  out as an `AgentEvent`. The CLI prints the events; the GUI (Milestone 9) will draw them.
- **Plan, then actions** (your choice). Two schemas: `Plan { steps }` once, then `Action`
  per step: one of the five tools, `done { summary }` or `ask_user { question }`
  ([action.rs](crates/anvil-agent/src/action.rs)). All seven look like tool calls on the
  wire, so both strategies (schema and native tools) work unchanged.
- **Verify** (your choice). `[agent] verify_command` (`cargo check --quiet`) runs after
  every successful edit, and its result goes under the edit's result. `done` is refused
  while the last check failed: "done" is the model's opinion, the check is the fact.
- **Three approval modes** (your idea): `ask`, `auto` for low-risk work (edits and the
  verify command just run), `full` with a ⚠ warning.
- **Limits.** `max_steps` then ask you whether to go on; the same call `max_repeats` times
  in a row is stuck (the second one isn't even run: nothing changed, so it can't help);
  `max_retries` extra tries for an unusable reply.
- **The history fits the budget** ([history.rs](crates/anvil-agent/src/history.rs)). When
  the prompt would go over `[context] budget_tokens`, the oldest tool results become one-line
  notes, oldest first, and stay that way so the KV cache isn't thrown away every turn.
- **The open items from Milestones 2 and 3**, done: the system prompt names the shell
  ("bash on Linux (WSL)", from `[tools] shell`); tool errors go back to the model as text; an
  empty or broken reply is asked for again with a one-off nudge; a made-up tool call
  ("repo_browser.read_file", Ollama) is used if its arguments fit.
- **Review fixes for Milestone 3**, found by the code review before we started: a link to a
  missing target let edit write outside the project; `.git.` and `.git ` opened `.git` on
  Windows; overlapping exact matches ("}\n}" in "}\n}\n}") were counted as one; plus five
  small ones. Each has a test now.

### Concepts: Rust

- **Channels.** `tokio::sync::mpsc` is a queue between tasks: many senders, one receiver.
  When every sender is dropped, `recv()` returns `None`, so the CLI's
  `while let Some(event) = incoming.recv().await` ends by itself when the agent finishes.
  We use the *unbounded* kind because the model's tokens arrive in a plain (not async)
  callback, and a plain function can't wait for room in a full queue.
- **oneshot: an answer channel.** An event that needs a reply carries a
  `oneshot::Sender<bool>`. The agent waits on the receiver; the CLI asks you and calls
  `answer.send(yes)`. If the CLI drops the sender without answering, the agent's `await`
  gets an `Err`, which [agent.rs](crates/anvil-agent/src/agent.rs) reads as "no"
  (`unwrap_or(false)`). Nothing hangs.
- **Moving work into a task.** `Agent::run(self, ...)` takes `self` by value, so
  `tokio::spawn(agent.run(...))` *moves* the agent into the task. `spawn` demands
  `Send + 'static`: the task may run on any thread and outlive the caller. The doc example
  in lib.rs is compiled by `cargo test`, which proves `Agent<OpenAiClient>` qualifies. That's
  where Milestone 1's `-> impl Future + Send` in the `Backend` trait pays off.
- **`JoinHandle` and `??`.** `worker.await` gives `Result<Result<Outcome, AgentError>,
  JoinError>`: the outer one says whether the task itself ran (it could panic), the inner one
  is the agent's own answer. Two `?` unwrap both.
- **Implementing traits by hand.** `Action` writes its own `Deserialize` (look at the `tool`
  field, then let `Finish` or `ToolCall` read the rest, so the model gets "missing field
  `path`" instead of "did not match any variant") and its own `JsonSchema` (merge two
  `oneOf` lists into one).
- **`spawn_blocking`.** Reading stdin blocks a thread until you press Enter. `run.rs` does
  it on tokio's thread for blocking work, so the runtime's own threads stay free.
- **A fake `Backend` for tests** ([tests.rs](crates/anvil-agent/src/tests.rs)). The trait
  from Milestone 1 makes this possible: a `Script` hands out prepared replies and records
  every request. Ten loop tests run in 0.07 s with no server, and each reads like a
  conversation.
- **`Option::take`** in history.rs: moves the short text out and leaves `None`, so an entry
  can be shortened only once.
- **`match` on a tuple** (`needs_approval`): `(mode, call)` together, first matching arm wins.

### Concepts: agent loops

- **Plan first** gives the model a script to follow and gives you something to stop early.
  Small models drift without one.
- **One action per reply** keeps each reply small and each result fresh. The model never
  acts on a guess about a result it hasn't seen.
- **Check against reality.** Models often say "done" when the work isn't. The verify command
  turns that into a fact, and the failing output is exactly what the model needs next.
- **Stopping rules matter more than smartness.** Every way out of the loop is an `Outcome`:
  finished, unanswered, step limit, stuck, cancelled. Repeats and empty replies are the usual
  ways small models get stuck.
- **History costs tokens and cache.** Old results are the cheapest thing to drop (the model
  can ask again). Dropping them oldest-first, once, keeps the prompt's start unchanged, so
  llama-server reuses its KV cache (rule 8).

### Measured and tried (2026-12-08, gpt-oss-20b, reasoning low)

Demo: a copy of toml-peek with one new failing test (a header followed by `# comment`), task
"one test fails; make cargo test pass by fixing the code, not the test", `--approval auto
--verify "cargo test --quiet"`.

| Run | Steps | What happened |
|-----|-------|---------------|
| 1 | 18 | My test setup was broken (the new test's string ran over three lines). The model edited the test, against the task, went round in circles, then fixed it and the code. The check passed. Shows that the check catches what the model's "done" doesn't. |
| 2 | 4 | Clean test file: `cargo test` → read_file → edit → check ✓ → done. |
| 3 | 4 | Same, after the prompt change below. A cleaner edit (`split_once('#')`). |

Run 2's edit added a comment-stripping `.map` but left the old `.map`/`.filter` below it:
correct, but redundant. That's why an edit always prints its diff.

A question ("what does section_headers do?") first went wrong: the model looked up the code,
then used `ask_user` to offer an explanation instead of giving it, and numbered its plan steps
itself ("1. 1. Locate..."). Two lines fixed both: the system prompt now says a question is
answered in `done`'s summary and `ask_user` is only for decisions or being stuck, and the
plan's schema description says "without a number". After that: 3 of 3 runs answered in 3
steps (search or list, read, done).

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 42 | **Plan, then one `Action` per step** (your choice). `done` and `ask_user` are written like tool calls. | One flat tagged schema works with both strategies. |
| 43 | **The verify command checks every edit and guards `done`** (your choice). | Check against reality, not the model's opinion. |
| 44 | **Approval modes `ask` / `auto` / `full` ⚠** (your idea). Reads never ask; the verify command runs without asking in `auto`. | Low-risk work shouldn't need a click per edit; full control is there, clearly marked. |
| 45 | **Events over an mpsc channel, answers over oneshot** (your choice). | The GUI needs exactly this; the agent knows nothing about terminals. |
| 46 | **A repeat isn't run again**; `max_repeats` in a row is stuck. | Nothing changed in between, so the same call can't give a new result. |
| 47 | **Retries add a one-off nudge, not kept in the history.** | The history stays clean and the cache stays valid. |
| 48 | **`ToolOutput.exit_code`** (run_command only). | The check's pass or fail is a typed value, not text parsed from a summary. |
| 49 | **anvil-agent has its own `Settings` and `Approval`**; the CLI maps anvil.toml onto them. | Same rule as decision 37: libraries don't read the config file. |

### Still open

- The tokens estimate is characters / 4. The server's real prompt count could replace it.
- One verify command for every project. Per-project config (an `anvil.toml` next to the
  project) comes with Milestone 5 or 6.
- Ctrl+C while a `[y/N]` question waits: the question still waits for Enter, then the run
  stops.
- The model can plan badly (run 2's plan had one step) and nothing checks the plan's quality.
- Ollama's made-up tool call is handled in code and tests, but not tried live this time.

### Try it yourself

```powershell
.\scripts\start-llama-server.ps1
cargo run -p anvil-cli -- run --project exercises\toml-peek "add a test for a file with only comments, and make sure it passes"
cargo run -p anvil-cli -- run --project exercises\toml-peek --approval auto --show-results "what does section_headers do?"
```

The first one asks before each edit and command (`ask` is the default). The second shows
every result in full and should end with `done` and no edits.

### Exercises (Milestone 4)

#### 1. A step counter in the prompt

Small models lose track of time. Tell the model how many steps it has left: "Result of step
3 (read_file), 22 steps left:".

- `prompt::result` in [prompt.rs](crates/anvil-agent/src/prompt.rs) builds that header. Give
  it the number left; `work()` in agent.rs knows `step` and `limit`.
- Should the short form (used when the history is shortened) have it too? Why or why not?
  (Hint: what does an old message's step count mean later?)
- Update the test that checks what the model was told, and add one assertion for the new
  text.

#### 2. Catch a loop of two

`max_repeats` catches A, A, A. A small model can also go A, B, A, B: read a file, try the same
failing edit, read the file again...

- Predict first: in agent.rs, what does the current code do with A, B, A, B, A, B?
- Write a test in [tests.rs](crates/anvil-agent/src/tests.rs) with a script that alternates
  `READ_A` and a failing edit, and see what happens.
- Then decide: is it worth catching? If yes, keep the last few calls (a `VecDeque` of size 4 is
  enough) and stop when the last four are A, B, A, B. If no, write down why in the test's
  comment.

## The exercises from Milestones 2–4, worked (2026-12-08)

You asked me to do the six open exercises straight through, so these are worked answers
rather than your attempts. They're on the branch `exercises`. Each says what changed, the
answer to the exercise's question, and what the model did with it.

### Milestone 2, exercise 1: empty means "not given"

- **Changed:** `search`'s `path` reads `""` (or only spaces) as `None`, through
  `#[serde(deserialize_with = "empty_as_none")]` ([call.rs](crates/anvil-tools/src/call.rs)).
- **"Which other fields should get it?"** None. It's the only *optional* text field. In the
  required ones (`read_file`'s path, `run_command`'s command, ...) an empty value is a real
  mistake, and `check()` should tell the model so. In `edit`, empty means something:
  `search: ""` creates a file, and `replace: ""` deletes the text.
- **Rust:**
  - `deserialize_with` hands one field to your own function. Its signature is
    `fn(D) -> Result<T, D::Error>` with `D: Deserializer<'de>`. You never need to know
    where the data comes from (a string, a `serde_json::Value`, ...); `'de` is just passed
    along.
  - The body lets serde do the normal work, `Option::<String>::deserialize(d)?`, then
    adjusts the result with `Option::filter`.
  - The trap: with `deserialize_with`, serde no longer treats a *missing* `Option` field
    as `None` by itself. `#[serde(default)]` must stay on the field.
- **Measured:** `chatty_bait` in tools mode, with `--show-all`. The model still writes
  `"path": ""` in 7 of 10 replies, the same as in Milestone 2. Then those 7 were rejected;
  now all 10 are good.

### Milestone 2, exercise 2: JSON inside JSON

- **Changed:** a new probe case `edit_json` ([probe.rs](crates/anvil-cli/src/probe.rs)). It
  edits a line of `config/settings.json` that already contains `\"{msg}\"`. Inside the
  edit's JSON, those quotes need *three* backslashes: `\\\"`.
- **Rust:** `concat!` joins string literals at compile time. Raw strings `r#"..."#` keep the
  quotes readable.
- **Prediction (written before running):** schema does better, because in Milestone 2 tools
  mode read first and dropped endings.
- **Result:** the prediction was wrong; it's about a tie.

  | | schema | tools |
  |--|--------|-------|
  | run of 10 | 9 | 10 |
  | run of 3 | 3 | 1 |
  | run of 10 | 8 | 10 |
  | **total** | **20 of 23** | **21 of 23** |

  The triple escaping was right in every reply I looked at. The misses I saw were:
  - a dropped trailing comma, in both schema and tools mode;
  - one tools run that read the file first.

  So the part that's hard for a human wasn't the part the model got wrong.
- **Small samples lie:** tools mode went 10 of 10, then 1 of 3, minutes apart.

### Milestone 3, exercise 1: a depth option for list_dir

- **Changed:**
  - `list_dir` takes `"depth": 1` to `3`. The limit sits in the schema (schemars `range`)
    and again in `check()`, since Ollama ignores schema limits.
  - The 3 is a constant, `MAX_LIST_DEPTH`. It's part of the tool's contract with the model,
    like the probe plan's 8 steps, so it isn't in anvil.toml.
  - The heading says "(2 levels)".
- **"Why `shown_for`, not `join_shown`?"** `join_shown(folder, name)` glues the listed
  folder to the entry's own name. One level deeper, `src/util/mod.rs` would come out as
  `src/mod.rs`, a path that doesn't exist. `shown_for(entry.path())` starts from the
  entry's whole path, so it's right at any depth.
- **A bug the exercise didn't mention:** "[N more hidden by .gitignore]" compared the
  folder's own entries on disk with *everything* listed. With depth 2 the listing is longer,
  so the count would have dropped to 0. It now counts each folder the listing opened.
  - Rust: `HashMap::entry(key).or_default()` gets a count, or starts it at 0 if the key is
    missing.
- **"Why does `unknown_fields_and_tools_are_rejected` fail?"** `depth` used to be its
  example of an unknown field. Now it's a real field, so `deny_unknown_fields` has nothing
  to object to and the parse succeeds. The test now uses `recursive`.
- **"Did anything get worse?"** No. With 3 runs per case it was too noisy to say, so the
  full probe ran 10 times per case. These are the 12 cases Milestone 2 measured, leaving
  out the new `edit_json`:

  | | schema good | tools good | tools rejected |
  |--|------------|------------|----------------|
  | Milestone 2 | 113 of 120 (94%) | 91 of 120 (76%) | 7 |
  | Now | 110 of 120 (92%) | 98 of 120 (82%) | **0** |

  - All 10 of schema's misses are `run_tests`: plain `cargo test`, which the model writes
    because it doesn't know this is a workspace. That's the repo map's job (Milestone 5).
  - Tools mode improved because of exercise 1.
  - One 3-run listed the folder (`"depth": 1`) instead of searching. It didn't happen
    again in 10 runs.

### Milestone 3, exercise 2: fuzzy matching refuses to guess

- **Changed:** a test, `fuzzy_matching_refuses_to_guess_between_twins`
  ([edit.rs](crates/anvil-tools/src/edit.rs)).
  - The edit tool itself creates `src/twins.rs`, which holds `scale_a` and `scale_b`;
    they differ in one letter.
  - The search asks for `scale_c`.
- **Prediction:** steps 1 (exact) and 2 (whitespace) find nothing. Step 3 (fuzzy) scores
  both blocks above 90%, sees that they don't overlap, and refuses with "matches 2 places in
  src/twins.rs (similar text) (starting on lines 1, 6)". That's what happened.
- **Extra case:** a search that matches `scale_a`'s name but changes a number is refused
  too. Both twins are still above the bar, and closer isn't the same as certain.

### Milestone 4, exercise 1: a step counter

- **Changed:**
  - The model now reads "Result of step 3 (read_file), 22 steps left:", or "Step 9 (edit)
    failed, 1 step left: ...".
  - `prompt::result` takes `left`, which `work()` computes as `limit - step`.
- **"Should the short form have it?"** No. The short form only ever appears in *old*
  messages. Its "22 steps left" would be out of date and contradict the newest count. The
  step number never goes stale, so it stays.
- **And the cache?** Each message is written once and never changed, so the counter doesn't
  break llama-server's cache (rule 8).
- Not yet tried live.

### Milestone 4, exercise 2: catch a loop of two

- **"What does the current code do?"** I ran the new test against the old code to find
  out. All 10 steps ran: 5 reads and 5 identical failing edits. Then it asked whether to
  go on, and the outcome was `StepLimit { steps: 10 }`. The same-call rule never fired,
  because no call matched the one *right* before it. In `ask` mode you would have approved
  the same failing edit 5 times.
- **Worth catching?** Yes. `recent` is a `VecDeque` of the last 4 calls. When they read
  A, B, A, B (with A ≠ B), the run stops as `Stuck` before the fourth call runs.
- **Trade-off:** the same-call rule warns once before it stops; this one stops at once. A
  single repeat can be a slip, but making the same pair of calls twice is a pattern.
- **Reset:** `recent` is cleared after you answer an `ask_user`, because new information
  can make old calls worth repeating.
- **Rust:** a `VecDeque` is a queue: `push_back` and `pop_front` are both cheap, and it
  can be indexed like a `Vec` (`recent[0]`).
- Not yet seen live.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 50 | **`""` in an optional text field means "not given"** (replaces decision 25). Required fields keep `""` for `check()`. | Measured: tools mode rejected 7 of 10 for this; now 0. |
| 51 | **`list_dir` depth 1 to 3**, a constant in the code; the hidden count covers every opened folder. | Part of the tool's contract with the model, like the plan's 8 steps. |
| 52 | **Steps left in the full result only.** | In a shortened (old) message the count would be stale and contradict the new one. |
| 53 | **A, B, A, B is stuck at once**; cleared after the user answers. | By then it's a pattern, not a slip, and the fourth call can't show anything new. |

Tests: 121 on Windows (8 new), and anvil-tools' 58 on Linux in WSL. Clippy and fmt are clean.

## Milestone 5: repo map and context budget (2026-12-08)

### What we built and why

A small model can't hold a project in its head, and it can't afford to read every file.
Milestone 5 gives it an outline of the project up front, and keeps everything it's sent
inside `[context] budget_tokens`.

- **New crate `anvil-context`** ([lib.rs](crates/anvil-context/src/lib.rs)). It knows the
  model's token counts and the project's files, but nothing about the agent loop.
- **Symbols with tree-sitter** ([symbols.rs](crates/anvil-context/src/symbols.rs),
  [lang.rs](crates/anvil-context/src/lang.rs)). For Rust, Python, JavaScript, TypeScript and
  TSX: every definition (function, struct, class, trait, impl, ...) with its signature, its
  line, and what it sits in. Bodies are left out. Every identifier the file uses is kept too,
  for ranking.
- **Packages** ([manifest.rs](crates/anvil-context/src/manifest.rs)). `Cargo.toml`,
  `package.json` and `pyproject.toml` become one line each: "crates/anvil-llm/Cargo.toml:
  Rust package anvil-llm". This is for the problem every milestone so far ran into: the
  model wrote `cargo test` because it didn't know Anvil is a workspace.
- **Ranking: task words + usage** (your choice) ([rank.rs](crates/anvil-context/src/rank.rs)).
  A definition scores for being named in the task, for sharing words with it, for its file
  being mentioned, and for being used by other files. The table is at the top of the file.
- **The map** ([map.rs](crates/anvil-context/src/map.rs)). The best definitions, grouped by
  file, with the `impl` or class each one sits in, cut to `repo_map_tokens` (2048) by a
  binary search. It goes into the first message, before the task, once per run, and never
  changes during it. (Not into the system prompt: measured below.)
- **Real token counts** ([tokens.rs](crates/anvil-context/src/tokens.rs)). llama-server's
  `POST /tokenize` counts with the model's own tokenizer (`Backend::count_tokens`, a new
  trait method with a default). Each text is counted once and remembered by a hash. Ollama
  can't count, so it gets the old estimate.
- **The history moved here, and learned to fold**
  ([history.rs](crates/anvil-context/src/history.rs)). Over budget, old results are shortened
  first (as in Milestone 4); if that's not enough, the oldest steps become one line each in
  an "Earlier steps" list. Anvil writes those lines itself, no model call (your choice). The
  last two steps always stay whole.
- **`@path` pins a file** ([mentions.rs](crates/anvil-context/src/mentions.rs)): it goes into
  the first message, as read_file shows it, before the task.
- **In the CLI:** `anvil map "task"` prints the map a run would start with; `anvil run`
  prints a `Context:` line (map size, pinned files, how much of the budget the start takes)
  and a line each time the history is compacted; `--map-tokens 0` turns the map off.
- **Config:** `[context] repo_map_tokens`, `map_max_file_bytes`, `map_signature_chars`.

### Concepts: Rust

- **C inside a Rust build.** Each tree-sitter grammar is a C file generated from a grammar
  description. The grammar crates compile it with the `cc` crate in a build script
  (`build.rs`), using MSVC on Windows. That's why the Requirements ask for the C++ build tools.
- **A query language for trees.** `(function_item name: (identifier) @name) @def` matches a
  function node and *captures* two parts of it. [lang.rs](crates/anvil-context/src/lang.rs)
  has one query per language; `every_query_compiles_against_its_grammar` catches a typo in
  a node name before a user does.
- **`StreamingIterator`.** `cursor.matches(...)` doesn't return a normal `Iterator`: each
  match borrows the cursor, so it must be dropped before the next one is made. You write
  `while let Some(m) = matches.next()` instead of a `for` loop.
- **A trait method with a body is a default.** `count_tokens` returns "can't count" unless
  a backend replaces it. `OpenAiClient` replaces it; Ollama's dialect and the test fakes don't
  need a line of code.
- **`spawn_blocking` needs owned values.** The scan reads and parses every file, which would
  hold up one of tokio's few async threads. The closure gets its own copies (`move`, a
  `PathBuf`, a `String`), because the blocking thread may outlive the function that started it.
- **`HashMap::entry` for a fallible insert.** Compiling a query can fail, and `?` can't
  return from inside the closure of `or_insert_with`. `match map.entry(key)` with
  `Entry::Occupied` and `Entry::Vacant` does one lookup and still allows `?`.
- **Hashing as a cache key.** `TokenCounts` keys by a 64-bit `DefaultHasher` fingerprint of
  the text instead of the text itself. Two texts could share one; the worst case is a wrong
  count, never a crash.
- **Sorting floats.** `f64` has NaN, so it isn't `Ord` and `sort` won't take it.
  `total_cmp` gives a total order; `then_with` breaks ties by path and line so the map is the
  same every run.
- **Binary search on an answer.** `fit` looks for the largest number of definitions whose
  map fits. Keep an invariant ("`low` fits"), and round the middle *up* when the update is
  `low = middle`, or the loop can stop moving.
- **Closures that capture.** In the agent loop, `finished` builds a `Step` and uses `step`
  and `json` from around it without taking them as parameters.

### Concepts: context for small models

- **An outline beats a search.** The model gets names, signatures and line numbers for the
  code most likely to matter, so its first read_file can go to the right lines. The idea is
  Aider's repo map; ours ranks by the task's words and usage instead of a graph.
- **The same input, the same map.** The map is sorted with ties broken by path and line, and
  built once per run. Changing one byte at the start of the prompt makes llama-server redo
  the whole prompt (rule 8).
- **Count with the model's tokenizer.** Code has many short symbols. The map's real count was
  2034 tokens; characters / 4 said 1585, 22% too low.
- **Compact rarely, and well below the limit.** Shortening or folding an old message changes
  everything after it, so the server has to read it all again. Compacting down to 75% of the
  budget leaves room for several steps before the next change.
- **Keep the newest steps whole.** The model acts on what it just saw. Old steps only need to
  say what was done ("Step 3: run_command `cargo test`: exit 101").

### Measured and tried (2026-12-08, gpt-oss-20b, reasoning low)

**The map on Anvil itself** (`anvil map "run the tests of the anvil-llm crate"`): 651
definitions; 99 of them, from 28 files, fit in 2034 of 2048 tokens. The scan took 310 ms (debug build).
The Packages section names all eight crates. The first try ranked every `fn run` and
`struct Run` near the top ("run" in the task), so "run" became a stop word.

**The agent, live.** Task "run the tests of the anvil-llm crate", on a fresh clone of Anvil
for every run (`--approval full`, at most 6 steps). Plain `cargo test` at the root is the
wrong answer here: it builds and tests the whole workspace (60 s), and it failed in WSL
(see below).

| Where the map was | Runs | Ran a command | Of those, scoped to anvil-llm | No tool call at all: asked you, or claimed a result |
|-------------------|------|---------------|-------------------------------|---------------------------------------------|
| No map | 9 | 7 | 3 | 2 |
| In the system prompt | 15 | 5 | 4 | 10 |
| In the first message, before the task | 6 | 4 | 3 | 2 |

- **The map does its job:** with it, the model wrote `cargo test -p anvil-llm` or
  `--manifest-path crates/anvil-llm/Cargo.toml`. Without it, mostly plain `cargo test`.
- **But in the system prompt, it made the model stop acting.** In 10 of 15 runs the first
  action was `done` or `ask_user`, with no tool call before it: "Could you please run the
  command `cargo test -p anvil-llm --quiet` locally and share the output?", or "Done: All
  tests passed". One run even claimed it had implemented a function. Its reasoning said
  "We can't run commands here. But we need to simulate?"
- **A system-prompt rule didn't fix it.** "Do the work yourself. Never ask the user to run a
  command..., and never claim a result you have not seen": 2 of 6 ran a command, about the
  same as without the rule (3 of 9). The rule stays; on its own it's harmless.
- **Moving the map to the first message did help:** 4 of 6. The system prompt is short
  again, so the model's role and rules come first; the map reads as information about the
  project, next to the task. Six runs is a small sample, but the difference is large and the
  reason is plausible.
- **A bug from Milestone 4, found by the agent's runs:** whenever the model ran the whole
  workspace's tests in WSL, `prompt::tests::the_shell_gets_a_plain_name` failed.
  `Path::file_stem` doesn't split `C:\...\bash.exe` at `\` on Linux. `shell_name` now splits at
  both slashes by hand.

**Token counts:** for the map, the server said 2034 and characters / 4 said 1585. Code has
about 3.1 characters per token, not 4.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 54 | **Rank by task words + usage** (your choice). Names are matched as text, not resolved. | Cheap, explainable, and deterministic; no call graph needed. |
| 55 | **Fold old steps mechanically** (your choice): one line per step, written by Anvil. | No extra model call, and the lines are exact. |
| 56 | **Compact down to 75% of the budget**, not to the budget. | Each compaction costs the server a full re-read; this makes it rare. |
| 57 | **Keep the last 2 steps whole.** | The model acts on its latest results. |
| 58 | **Token counts from llama-server's `/tokenize`**, cached by hash; after one failure, estimates for the rest of the run. | 22% more accurate on code; a stopped server costs 2 s once, not per message. |
| 59 | **The map goes in the first message, before pinned files and the task**, built once per run. | Measured: in the system prompt, the model ran a command in 5 of 15 runs; here, 4 of 6. Either way it's byte-identical, so the cache keeps it (rule 8). |
| 60 | **A Packages section from the manifests.** | The model kept missing that Anvil is a workspace. |
| 61 | **`@path` pins a file as read_file shows it**; pins may fill the prompt's start up to half the budget. | The conversation needs the other half. |
| 62 | **A short form longer than the result isn't used.** | "[Result ... removed to save space]" can be longer than a 3-line result. |
| 63 | **"run", "crate", "project" are stop words.** | "run the tests" made every `fn run` outrank the crate the task named. |
| 64 | **The system prompt says "Do the work yourself"** and never to claim an unseen result. | Kept although it didn't measurably help on its own; it says what we want. |

Tests: 158 on Windows (37 new). anvil-tools, anvil-context, anvil-agent and anvil-llm (140)
also pass on Linux in WSL, where the tree-sitter grammars build with gcc. Clippy and fmt are
clean.

### Still open

- **The model still often doesn't act.** Even at its best, 2 of 6 runs ended without a
  tool call. That's the main thing to measure again with other models (Milestone 10), and
  maybe a check in the loop: `done` as the very first action, with nothing run, could be
  refused.
- **The reply format changes the system message once per run.** The schema strategy
  (Milestone 2) adds the schema after the system prompt: the plan's schema for the plan,
  the action's after that. Everything after the system message (map included) is read again
  once, after the plan. The schema's tokens also aren't counted in the budget.
- Names are matched as text: two different `parse` functions count as one name for usage.
- Test files rank as high as the code they test.
- `start-llama-server.ps1` exited at once (exit 1, no output) when started from a background
  PowerShell; starting `llama-server.exe` directly worked. Not looked into.
- One verify command for every project (from Milestone 4).

### Try it yourself

```powershell
.\scripts\start-llama-server.ps1
cargo run -p anvil-cli -- map "run the tests of the anvil-llm crate"
cargo run -p anvil-cli -- map --tokens 300 "fix the config parser"
cargo run -p anvil-cli -- run --project exercises\toml-peek "explain @src/main.rs"
```

The second map shows only what fits in 300 tokens. The run's `Context:` line shows the pin.

### Exercises (Milestone 5)

#### 1. Test files rank too high

In `anvil map "run the tests of the anvil-llm crate"`, `crates/anvil-agent/src/tests.rs` is
the 4th file, with one line: `fn toolbox(project: &Path) -> Toolbox`, a test helper.

- Predict first: which of the four scores in [rank.rs](crates/anvil-context/src/rank.rs)
  puts it there? (Hint: search the project for the word `toolbox`.)
- Write a test with two files, `src/parse.rs` and `src/tests.rs`, that shows the problem.
- Then halve the score of definitions in test files (`tests.rs`, `fixture.rs`,
  `*_test.py`, `*.test.ts`, a `tests/` folder) unless the task is about tests. Careful:
  "test" is a stop word, so `Task::words` never contains it. And is a `#[cfg(test)] mod
  tests` inside a normal file a test file? What would it take to tell?

#### 2. The first line of a doc comment

A signature says what goes in and out; the first line of a doc comment says what the
thing is *for*. Add it after the signature: `40: pub fn system(...) -> Self  // A system
message.`

- In tree-sitter's Rust tree, `///` comments are `line_comment` nodes just before the item:
  look at `node.prev_sibling()`. Python's docstring is the first statement of the body.
- Only the first line, cut short. What does that do to how many definitions fit in 2048
  tokens? Measure with `anvil map`.

## Milestone 6: the verification loop (2026-12-08)

You asked me to finish Milestones 6–10 in one go, so from here on I made the design choices
myself (the option I'd have recommended each time). Each one is marked *delegated* in the
Decisions table, so you can question it later.

### What we built and why

Milestone 4 already ran a check after each edit and refused `done` while it failed. But
it sent the model the check's raw output: for one failing assertion, `cargo test` prints
25 lines of progress, a panic, a list of failures and a summary. A small model has to find
the one line that matters, and often fixes the wrong thing. Milestone 6 does that part for
it.

- **The condenser** ([check.rs](crates/anvil-agent/src/check.rs)). It reads the output of a
  failed check and picks out each problem: its file, line and message. It knows rustc and
  `cargo test` panics, pytest and Python tracebacks, TypeScript's `tsc` (both output
  styles), and the `file:line:col: error:` form of gcc, clang and many others. Each
  problem goes back with **the line of code it points at**, numbered like read_file shows
  it. Paths are matched to the project: `/mnt/c/.../calc.py` from a Linux tool becomes
  `calc.py`.
- **Nothing is lost.** Output it doesn't recognise goes back as its last 40 lines, so a
  check never fails silently because the parser didn't understand it. Past
  `check_max_errors` (8), problems are counted, not shown.
- **Progress, not just pass or fail** ([agent.rs](crates/anvil-agent/src/agent.rs), `Fixes`).
  Fewer problems than the last check counts as progress. After `max_fix_attempts` (3)
  failed checks in a row without progress, the agent stops and asks you (a new event,
  `FixLimit`) instead of letting the model edit in circles until the step limit.
- **`anvil check`** ([check.rs](crates/anvil-cli/src/check.rs)): runs the verify command
  (or one you give) and prints what the model would read. No model needed. Its exit code is
  1 when the check fails.
- **Config:** `[agent] max_fix_attempts`, `check_max_errors`.

### Concepts: Rust

- **`LazyLock`: a value built on first use.** The 13 regular expressions are compiled once,
  the first time any check fails, and shared by every later call (and thread). Before Rust
  1.80 this needed the `once_cell` or `lazy_static` crate; now it's in `std::sync`.
- **Not unwrapping a "can't fail".** Our patterns are fixed, so `Regex::new` won't fail,
  but the rules say no `unwrap()` outside tests. `LazyLock<Option<Patterns>>` holds `None`
  if one ever did, and the output then goes back unparsed. A test
  (`every_pattern_compiles`) proves it's `Some`.
- **Raw strings.** `r"^\s*--> (.+?):(\d+):\d+$"`: in `r"..."` a backslash is just a
  backslash, so regexes read as written. `r#"..."#` also allows `"` inside.
- **Regex captures.** `c[1]` is the text of the first `(...)` group; it panics if the group
  didn't take part. Optional groups (`(?: - (.*))?`) use `c.get(3)`, which is an `Option`.
  `(?:...)` groups without capturing.
- **A struct for a small state machine.** `Fixes` holds two numbers and one rule
  (`failed()`). Pulling it out of the loop makes the rule testable on its own
  (`fewer_problems_count_as_progress`) without a fake model.
- **A different exit code from `main`.** `fn main() -> ExitCode` lets `anvil check` exit
  with 1 when the check fails, the way `cargo test` does, so scripts can use it.

### Concepts: verification

- **The check is the fact; the model's "done" is an opinion** (Milestone 4). Milestone 6
  makes the fact easy to act on.
- **Locate, don't just report.** "src/main.rs:69 ... `assert_eq!(...)`" tells the model
  exactly which line to read next. The raw output tells it too, but buried.
- **Progress needs a measure.** Pass/fail alone can't tell "getting closer" from "going in
  circles". The number of problems is crude (one fix can uncover two new errors) but cheap,
  and good enough to decide when to ask a person.
- **Fail open.** A parser for other programs' output will meet formats it doesn't know.
  When it does, the model gets the raw tail, as before Milestone 6, never nothing.

### Measured and tried (2026-12-08)

`anvil check` on a copy of `exercises/toml-peek` (Windows, Rust 1.100):

| Broken how | Raw output | What the model reads |
|------------|-----------|----------------------|
| A test expects `[servers]` | 25 lines | 3 lines: `src/main.rs:69: test tests::finds_headers... panicked: assertion ... left: [...] right: [...]` and line 69 |
| `-> Vec<String>` instead of `Vec<&str>` | 29 lines | 3 lines: `src/main.rs:57: error[E0277]: a value of type Vec<String> cannot be built...` and line 57 |

- **A real format the unit tests missed.** The first run found no problem in the failing
  test: newer Rust prints `thread 'tests::x' (535) panicked at`, with the thread's id. The
  tests had the older form only. The pattern now allows the id, and the real line is a test.
  That's the case for trying a parser on real output, not just examples you wrote.

- **A stale test binary, from a shared build folder.** After the copy was broken, the
  *untouched* `exercises/toml-peek` failed the same test. `[tools] shell` runs commands in
  WSL with one `CARGO_TARGET_DIR` for every project. The copy and the exercise are the same
  package, and cargo records source paths relative to the package, so it called the copy's
  binary `Fresh` for the exercise: its `main.rs` was older than that binary. A `touch` fixed
  it. Milestone 7 makes a copy of the project for every task (a worktree), so it has to
  give each copy its own build folder.

The live agent was not measured here: the eval harness (Milestone 8) measures the
verification loop with the rest, on the same tasks every time.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 65 | **Condense failed checks with regexes, per tool format** (delegated). Alternatives: send the raw output (Milestone 4), or ask the model to summarise it. | Fast, exact and free; a model summary costs a call and can be wrong. |
| 66 | **Unknown output goes back as its last 40 lines.** | Errors are usually at the end; never hide a failure. |
| 67 | **Each problem comes with its line of code.** | The model sees what's wrong without a read_file step. |
| 68 | **Progress = fewer problems; ask after 3 failed checks without it** (delegated). Alternatives: stop at once, or rely on the step limit. | The step limit (25) lets a stuck model make many bad edits; stopping at once gives up on fixes that need two tries. |
| 69 | **`regex` as a direct dependency.** | Already built for ripgrep's crates (Milestone 3): nothing new to compile. |
| 70 | **`anvil check` exits with 1 on failure.** | Usable in scripts, like the command it runs. |

Tests: 169 on Windows (11 new) and 168 on Linux in WSL, the whole workspace (one test is
Windows-only). Clippy and fmt are clean.

### Still open

- The condenser knows a handful of formats. Go, Java, C# and ESLint are missing; their
  output falls back to the last 40 lines.
- Counting problems is a crude measure of progress: fixing one Rust error often uncovers
  several more.
- The test name and the panic message are joined on one line; a very long `assert_eq!` diff
  is cut at 300 characters.
- Still one verify command for every project; a per-project setting would help.
- One shared build folder for every project in WSL (above); Milestone 7 fixes it for its
  worktrees.

### Try it yourself

```powershell
cargo run -p anvil-cli -- check --project exercises\toml-peek "cargo test --quiet"
```

It passes. Now break something in `exercises\toml-peek\src\main.rs` (change an expected
value in a test, or a return type), run it again, and compare with `--raw`. Undo with
`git checkout exercises\toml-peek`.

### Exercises (Milestone 6)

#### 1. Teach it ESLint

ESLint's default output looks like this:

```text
/home/me/app/src/index.js
  3:7  error  'x' is assigned a value but never used  no-unused-vars
```

The file is on its own line and the problems follow, indented. Add it to
[check.rs](crates/anvil-agent/src/check.rs): a test first, with this output, expecting
`src/index.js:3: error: 'x' is assigned ... (no-unused-vars)`. Hint: you need to remember
the last file line you saw, like `py_locations` remembers pytest's.

#### 2. Which problem first?

The condenser keeps the order of the output. For Rust that's usually best (the first
error often causes the rest), but for tests it isn't always. Make a rustc *error* always
come before a test *failure* (code that doesn't compile can't be tested). Write the test
first; `sort_by_key` with a small `fn kind(&Problem) -> u8` is one way. Is the sort
stable, and why does that matter here?

## Milestone 7: sandbox, approvals, undo (2026-12-09)

### What we built and why

Until now the agent edited your files directly. One bad step (half a fix, a test deleted
to make the tests pass) and you had to clean up by hand. Milestone 7 puts every task in a
sandbox, saves each step so it can be undone, and lets you decide at the end.

- **New crate `anvil-sandbox`** ([lib.rs](crates/anvil-sandbox/src/lib.rs)). A sandbox is a
  **git worktree**: a second folder with its own checkout of your repository, on its own
  branch (`anvil/<id>`), sharing the history and objects with your repository. It lives
  in `[sandbox] dir`, outside your project.
- **It starts from your files as they are.** Uncommitted edits, new files and deletions
  are copied in, byte for byte, and committed as the "starting point". The task's changes
  are counted from there.
- **A snapshot after every step that may change files** (an edit, or any command: `cargo
  fmt` changes files too). It's a commit in the sandbox, and the agent sends a `Saved` event
  with the files. `anvil sandbox undo <id> --steps N` drops the last N.
- **Applying back** ([apply.rs](crates/anvil-sandbox/src/apply.rs)) copies the changed
  files into your project, but first checks that each one is still as it was when the
  sandbox started. If you changed one meanwhile, nothing is written. What your files were
  is kept in `.git/anvil/applied/<id>/`, and **`anvil undo`** puts them back (again only if
  you haven't changed them since).
- **The end of a run** shows `git diff --stat` and asks whether to apply. `--then
  apply|keep|discard` decides without asking. Ctrl+C keeps the sandbox. With no changes
  it's removed.
- **An approval policy.** `[sandbox] approval` ("auto") is used in a sandbox, and `[agent]
  approval` ("ask") without one. New `[agent] allowed_commands`: prefixes that run without
  asking in "auto" mode ("cargo test" allows "cargo test -p x"), but only as a single plain
  command.
- **Separate build folders.** `{build}` in `[tools] shell` becomes "main" or "sandbox", so
  WSL builds a sandbox in a different `CARGO_TARGET_DIR` from your project (Milestone 6
  found why).
- **CLI:** `anvil sandbox list|diff|apply|discard|undo`, `anvil undo`, and `anvil run
  --no-sandbox` / `--then`.

### Concepts: Rust

- **Calling a program, not a library.** [git.rs](crates/anvil-sandbox/src/git.rs) runs
  `git` with `std::process::Command`: `.arg("-C").arg(dir)` (a `Path`, not a string, so any
  folder name works), `.output()` to wait and collect stdout and stderr. `stdin(Stdio::null())`
  and `GIT_TERMINAL_PROMPT=0` make sure it never waits for someone to type.
- **`-z` output and bytes.** Paths can contain spaces, quotes, even line breaks; `git ... -z`
  ends each one with a zero byte instead of quoting it. `split(|b| *b == 0)` on the `Vec<u8>`,
  then `String::from_utf8_lossy` per path.
- **A method that takes `self`.** `apply(self)` and `discard(self)` consume the sandbox: after
  either, there's nothing left to use, and the compiler won't let you try.
  `list` and `open` are *associated functions* (no `self`): `Sandbox::open(project, id)`.
- **Returning a closure.** `io(path)` returns `impl FnOnce(io::Error) -> SandboxError + '_`:
  a small function that remembers `path`, for `map_err(io(&path))`. The `'_` says the
  closure borrows `path`, so it can't outlive it.
- **`Clone` for a thread.** The agent saves a snapshot on a blocking thread
  (`spawn_blocking`), which needs a value it owns. `Sandbox` is a few paths and strings, so
  cloning it is cheap, and simpler than sharing one through an `Arc`.
- **Error variants with data.** `SandboxError::Conflict(Vec<String>)` carries the files;
  `#[error("... {}", .0.join(", "))]` formats them in the message. The CLI matches on two
  variants (`NotARepo | NoCommits`) to fall back to working without a sandbox, with
  `error @ (A | B)` binding the whole error.
- **`ExitCode` from `main`** (from Milestone 6) and **`#[arg(value_enum, default_value_t =
  Then::Ask)]`**: clap turns an enum into `ask|apply|keep|discard`, with its doc comments as
  the help.

### Concepts: sandboxing an agent

- **Worktrees, not copies.** A worktree costs one checkout, shares the repository's objects,
  and every snapshot is an ordinary commit: `git log anvil/<id>` shows the task step by step.
  The Codex CLI and Claude Code use the same idea for parallel tasks.
- **Never overwrite your work.** Applying is check-then-write: compare each target file with
  the starting point first, write nothing if any differs. That's the same rule as the edit
  tool's (Milestone 3): the model's view must match the file before anything changes.
- **Compare by content, the way git does.** `git hash-object` gives a file's blob id after
  git's own line-ending conversion. So a Windows CRLF copy matches git's LF version, and the
  check doesn't report a false conflict. `windows_line_endings_survive_the_round_trip` tests it
  with `core.autocrlf=true`.
- **Copy files, don't apply patches.** `git apply` matches a patch's context lines against the
  file; with CRLF in the file and LF in the patch, it fails. Copying the whole file can't.
- **A sandbox isn't a security boundary.** Commands run on your computer with your rights;
  `rm -rf ~` would still work. The sandbox protects your project from the *agent's mistakes*,
  not from a hostile model. That's why "auto" still asks before unknown commands, and why
  `allowed_commands` refuses anything with `;`, `|`, `$` or a redirect: "cargo test; rm -rf ~"
  starts with "cargo test".
- **Snapshots outside your history.** Snapshots are commits by "Anvil", without your hooks or
  signing, on a branch that's deleted when the sandbox is applied or discarded. Applying copies
  files, so none of those commits reach your branches.

### Measured and tried (2026-12-09, gpt-oss-20b, reasoning low)

A throwaway repository: `toml-peek` with one test broken (it expects `[servers]`),
committed. `anvil run --verify "cargo test --quiet" --then apply "cargo test fails. Find
out why and fix it."`, three times:

| Run | What happened |
|-----|---------------|
| 1 | Ran `cargo test`, then *asked the user* to paste the file. No changes; the sandbox was removed. |
| 2 | Read the file, fixed the test's expected value, `cargo test` passed; step 3 saved; applied to the repository. |
| 3 | (Already fixed by run 2.) Read the file, then said done, claiming it had "created a minimal Cargo.toml". No changes; removed. |

Then `anvil undo` put the broken test back, and `anvil check` saw it fail again: the
project's own build folder rebuilt it, so the sandbox's build didn't leak into it.

- The sandbox itself worked every time: the worktree was made in `C:\llm\sandboxes`, WSL
  ran `cargo test` inside it, snapshots and the apply worked, and nothing was left behind
  (no folders, no `anvil/` branches).
- The model still sometimes asks for what it could read itself, or claims work it didn't
  do (Milestone 5's finding). The eval harness (Milestone 8) will put a number on it.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 71 | **A git worktree per task** (delegated). Alternatives: copy the folder; edit in place and keep backups. | Cheap, shares the objects, and every step is a commit you can inspect with git. |
| 72 | **Start from your files as they are**, uncommitted changes included. | The task should see what you see. |
| 73 | **A snapshot after every edit and every command.** | Commands change files too; a snapshot with no changes costs nothing. |
| 74 | **Apply by copying whole files, after checking each against the starting point** (delegated). Alternatives: `git apply`, or merging the branch. | Patches fail on CRLF files; a merge would put Anvil's commits in your history. |
| 75 | **`anvil undo` keeps your files' old versions** in `.git/anvil/applied/`. | Undo works even for files git doesn't track. |
| 76 | **"auto" is the default in a sandbox, "ask" without one.** | In a sandbox an edit can't reach your files until you apply. |
| 77 | **`allowed_commands` are prefixes of a single plain command.** | Shell operators could smuggle a second command behind an allowed one. |
| 78 | **Snapshots skip your hooks and signing** and are made as "Anvil". | A pre-commit hook running the tests after every step would be slow; the commits never leave the sandbox. |
| 79 | **`{build}` in `[tools] shell`**: separate build folders for the project and sandboxes. | One shared folder made cargo reuse a stale test binary (Milestone 6). |
| 80 | **Outside a git repository, no sandbox** (and a note); the run uses `[agent] approval`. | Better than refusing; and "ask" keeps it safe. |

Tests: 181 on Windows (12 new) and 180 on Linux in WSL. Clippy and fmt are clean.

### Still open

- Files git ignores aren't in the sandbox: a Python `.venv`, `node_modules` or `.env`. Tasks
  that need them fail there. An `[sandbox] copy_ignored` list could fix it.
- Each sandbox builds in the shared "sandbox" folder: sandboxes of the same project can still
  confuse cargo with each other's binaries, if an old one is resumed after a newer one built.
  Rare (a new checkout has new file times), but possible.
- On Windows without WSL, the project's `.cargo/config.toml` `target-dir` is copied into the
  sandbox too, so both build in the same folder there.
- A sandbox isn't a security boundary (above). Real isolation needs a container or a VM.
- Undo during a run (from the GUI) comes with Milestone 9.

### Try it yourself

```powershell
cargo run -p anvil-cli -- run --project exercises\toml-peek "add a test for a file with only comments"
```

`exercises\toml-peek` is inside Anvil's repository, so the sandbox is a worktree of Anvil.
Answer `n` at the end, then look at it: `cargo run -p anvil-cli -- sandbox list`, `sandbox
diff <id>`, `git log anvil/<id>`, and finally `sandbox discard <id>`.

### Exercises (Milestone 7)

#### 1. Copy the ignored files you need

Add `[sandbox] copy_ignored = [".env"]`: files (or folders) git ignores that are copied into
a new sandbox anyway. Where does it go: the config, `Sandbox::create`, or both? Write the
test first, in [tests.rs](crates/anvil-sandbox/src/tests.rs): an ignored `.env` that should be
copied, and an ignored `target/` that shouldn't. Careful: they must never be applied back
(they're ignored, so `git add --all` won't see them; check that your test proves it).

#### 2. Show one step

`anvil sandbox diff <id>` shows everything. Add `--step N`: only what step N changed. Each
snapshot's message starts with "step N:"; `git log --format=%H%x00%s` gives each commit's id
and message, and `git show <id>` its diff. What should happen for a step that changed nothing
(and so has no commit)?

## Milestone 8: the eval harness (2026-12-09)

### What we built and why

Until now we judged a change by trying it a few times and reading what happened. That's
slow, and with a model that answers differently every time, a few tries prove little.
Milestone 8 adds a fixed set of small tasks and a command that runs them all with the real
model and judges each result. From here on, a change to Anvil is better if these numbers say
so.

- **12 tasks in `evals/tasks/`** ([evals/README.md](evals/README.md)): fix an off-by-one,
  rename a function everywhere, add a parameter, fix a type error, implement a `todo!()`,
  write a test, return a `Result`, add a struct field, fix a wrong default, answer a
  question about the code, and two in Python. Each is a folder: `task.toml` (the prompt and
  how to judge), `repo/` (the project the agent gets), `solution/` (a reference answer) and
  sometimes `hidden/` (tests the agent never sees).
- **New crate `anvil-eval`** ([task.rs](crates/anvil-eval/src/task.rs),
  [report.rs](crates/anvil-eval/src/report.rs)): loads and checks the tasks, prepares a fresh
  copy for each run, tells which protected files changed, and turns results into a summary
  and a comparison table.
- **`anvil eval`** ([eval.rs](crates/anvil-cli/src/eval.rs)): runs each task (`--runs N` times),
  with the agent alone: approval "auto", only allowed commands run, questions get no answer.
  Then it copies the hidden tests in, runs the task's `check`, and checks the `unchanged`
  files and the answer. The report (pass rate, steps, tokens, time, per run) goes to
  `evals/results/<label>-<time>.json`, saved after every run. `--baseline FILE` compares
  with an earlier report.
- **`anvil eval --self-test`** checks the tasks themselves, without a model: each must fail
  as given (or it tests nothing) and pass with its solution.
- **A `Usage` event** from the agent: the token counts of every reply, so a run can be
  measured in tokens, not only in seconds.
- **`-vv`** logs every prompt and every reply in full (`-v` stays debug logs). The first
  question about a failed run is always "what did the model actually see?"
- **The first change judged by the evals**: a "done" before any edit is now checked
  (decision 88).

### Concepts: Rust

- **Serialize and Deserialize the same struct.** `RunResult` and `Report` derive both, so a
  report is written as JSON and read back for `--baseline` with no parsing code of ours.
  `#[derive(Default)]` plus `..Default::default()` builds one in tests with only the fields
  that matter.
- **`impl Display`** for `Summary` and `Comparison`: `println!("{}", report.summary())`
  prints the table, and the same text goes into tests with `to_string()`.
- **Labeled loops.** `'all: for task ... { for run ... { break 'all; } }` leaves both loops at
  once (Ctrl+C during an eval).
- **`let ... else`** for "this must be there, or leave": `let Some(path) = path else {
  bail!(...) };`.
- **A counted flag.** `#[arg(short, action = ArgAction::Count)] verbose: u8` makes `-v` 1
  and `-vv` 2.
- **Filtering logs by crate.** `tracing_subscriber::filter::Targets` sets a level per crate
  name prefix: ours at trace, the HTTP library at debug at most.
  `tracing::enabled!(Level::TRACE)` skips building a big string nobody would see.
- **A file copy that's really new.** On Windows, `std::fs::copy` keeps the file's old
  modification time; cargo then thinks a fresh copy is older than its last build and
  reuses a stale binary. Reading and writing the bytes gives the copy today's time.

### Concepts: evaluating an agent

- **Judge by facts, not by the model's word.** A run passes only if the task's own check
  passes. The model saying "done" counts for nothing.
- **Hidden tests.** If the agent can see the test, it can "pass" by changing the test. So
  some tasks add tests only after the run, and `unchanged` lists files that must come out
  byte for byte the same (deleting a failing test fails the run).
- **Test the tests.** A task whose check passes on the unsolved project measures nothing; a
  task whose solution fails is unsolvable. `--self-test` catches both in 11 seconds.
- **Many runs, not one.** At temperature 1.0 the same task can pass and fail on the next try
  (fix-off-by-one did exactly that). Two runs per task is the minimum; more runs, firmer
  numbers.
- **Measure the cost too.** Tokens and seconds per run: a change that passes the same tasks
  with half the tokens is better.
- **Don't teach to the test.** 12 small tasks are a sample. A prompt tuned until these pass
  may fail everywhere else. A change should make sense on its own *and* move the numbers.

### Measured (2026-12-09, gpt-oss-20b, reasoning low, 12 tasks × 2 runs)

Two evals of all 12 tasks, twice each. The first is the baseline; the second adds decision
88 (a "done" before any edit is checked). Both reports are in `evals/results/`.

|  | Baseline | With decision 88 |
|--|----------|------------------|
| Runs passed | 15 of 24 (62%) | 14 of 24 (58%) |
| Steps per run | 3.5 | 3.5 |
| Tokens per run (generated) | 8137 (1573) | 7724 (1282) |
| Seconds per run | 33 | 16 |
| Prompt tokens from the KV cache | 77% | 81% |

How the runs failed:

| | Baseline | With decision 88 |
|--|----------|------------------|
| "Done" after one step, nothing fixed, the verify command failing | 3 | 0 |
| "Done" after one or two steps, nothing fixed, only the hidden tests or the check's `grep` failing | 3 | 3 |
| Asked the user for a file it could have read | 0 | 5 |
| Stuck: the check failed 3 times without fewer problems | 2 | 2 |
| Finished, but the check still failed | 1 | 0 |

What it says:

- **Decision 88 removed what it aimed at** (the first row): no run ended with a one-step
  "done" while the verify command failed. It costs one check, only when the model says
  done.
- **The pass rate didn't move**: 15 vs 14 of 24 is within noise. With 2 runs per task, one
  run more or less is 4 points. The asks went from 0 to 5 by chance: in the first attempt
  at a baseline (cut short when the app restarted) the model asked for files in 6 of its
  first 13 runs.
- **What a verify command can't see.** When the tests pass before the task (rename a
  function, return a `Result`, add a field), a lazy "done" passes the verify command too.
  Only the hidden tests catch it.
- **The biggest failure left is asking instead of reading.** The model has `read_file` and
  the repo map shows the file, and it still writes "Could you provide the contents of
  stats.py?". The prompt `-vv` logged shows the map was there.
- **The baseline's time is skewed** by two runs that spent 218 s and 90 s outside the model,
  waiting on their commands. The cause is unknown; no other run did it. Compare model
  seconds, not wall time, for now.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 81 | **A task is a folder**: `task.toml`, `repo/`, `solution/`, optional `hidden/` (delegated). | Easy to add one by hand; the solution makes it testable. |
| 82 | **Judged by a check command, hidden tests and protected files**, never by the model's claim. | The model often claims work it didn't do. |
| 83 | **`--self-test` before trusting a task.** | A task that can't fail, or can't pass, is noise. |
| 84 | **The agent runs alone**: "auto", no answers, limits answered no. | No one is there to answer; and asking for help shouldn't count as success. |
| 85 | **Reports are JSON in `evals/results/`, committed.** | The history of the numbers lives with the code that made them. |
| 86 | **The report is saved after every run.** | The first baseline was lost when the app restarted mid-eval. |
| 87 | **`-vv` logs prompts and replies.** | To tell an Anvil bug from a model mistake, read what the model saw. |
| 88 | **A "done" before any edit is checked; if nothing changed and the check fails, it's refused once.** | The baseline showed one-step "done"s with nothing fixed. Once only: a question's task may have a failing check that isn't the model's to fix. |

Tests: 189 on Windows (8 new) and 188 on Linux in WSL. Clippy and fmt are clean.

### Still open

- 12 tasks is small: one run more or less moves the rate by 4 points. More tasks, and more
  runs per task, before trusting small differences.
- Two baseline runs spent minutes waiting on commands, for no reason found yet.
- The model often asks for files it could read itself, or answers without looking.
  Milestone 10 (and later prompt work) should move those numbers.
- The tasks are all small single-crate projects. Nothing tests a large repository, where
  the repo map matters most.

### Try it yourself

```powershell
cargo run -p anvil-cli -- eval --self-test
cargo run -p anvil-cli -- eval fix-off-by-one --runs 3 --keep
cargo run -p anvil-cli -- -vv eval answer-question 2> prompt.log
```

### Exercises (Milestone 8)

#### 1. Write a task

Add `evals/tasks/add-doc-comment`: a function without a doc comment, and the task "document
`parse_size`, with an example that runs as a doc test". What's the check? (`cargo test --doc`
runs doc tests; `grep` can check there's a `///`.) Write `solution/`, then run `--self-test`.
What could the model do that passes your check but isn't what you asked?

#### 2. Results per task

The summary gives one rate for all tasks. Add a table: one row per task, with how many of its
runs passed and its average tokens. Where does it go: `Report` (so `--baseline` can compare
per task too) or the CLI? Write the test first, in [report.rs](crates/anvil-eval/src/report.rs).

## Milestone 9: the window (2026-12-09)

### What we built and why

The command line shows a run as text and asks on the terminal. Milestone 9 is the same
agent in a window, laid out the way the plan's "UI and UX design" section asks:

- **Left: tasks**, grouped by project, each with a status badge: running, needs you, ready
  to review, done, failed. A sandbox left by an earlier run shows up too, ready to review.
- **Middle: the thread.** Your message, the plan as a checklist, the model's reasoning
  (folded, its last line moving while it streams), one **card per tool call** with an icon
  and the tool's one-line summary ("Edited src/lib.rs +1 -1"), opened to show the full
  result: a diff in color, a command's output in monospace. Checks, notes, and the cards
  that wait for you: **approvals** (Allow once / Always allow this command / Deny),
  questions (a reply box), limits (Keep going / Stop).
- **Bottom: the composer.** `@path` suggests files to pin as you type; a model picker (the
  profiles in anvil.toml); the mode switch: **Ask** (read-only), **Agent** (edits; asks
  before commands), **Auto** (allowed commands run too). Ctrl+Enter sends.
- **Right: Changes** (it slides in and out). The changed files with +/− counts, a
  side-by-side diff, accept or reject each hunk or a whole file, then **Apply to my
  project**, Discard, and Undo apply.
- **Status bar:** llama-server's state with Start/Stop, the model, tokens per second, the
  KV-cache hit rate, the **context budget meter** (system prompt / repo map / files and
  task / history), and the GPU's memory.
- **Feel:** Ctrl+K opens a command palette with every action; Esc stops the agent; dark
  and light themes with one accent color; settings for new tasks (reasoning effort, steps,
  verify command, sandbox, the commands you always allow).
- **`anvil-gui --demo`** plays a scripted run with fake events: no model, no server. That
  was step (a) of the plan, the clickable mockup, and it stays as a way to try the window.

Built for it, outside the window's crate:

- **New crate `anvil-setup`**: anvil.toml → the settings each crate takes (the client, the
  agent's settings, the tools' settings, how to start llama-server, logging). It was in
  the `anvil` binary, where no other crate could use it.
- **`Approval::ReadOnly`** in the agent (the Ask mode): edits and commands are refused
  without asking, and the system prompt says so.
- **The sandbox can review file by file**: `original`, `saved`, `revert`, `write`.
- **`anvil_llm::health`**: is the server up, loading, or down.
- **The `Context` event counts the system prompt** separately, for the budget meter.

### Concepts: Rust

- **Immediate mode.** egui has no button objects that live on: every frame, `App::ui`
  describes the whole window again from our data (`if ui.button("Send").clicked() {...}`),
  and egui works out the layout, the clicks and what to redraw. The data is the only
  state; there's nothing to keep in sync. The cost: everything is laid out every frame,
  which is why long lists are virtualized (below).
- **Two worlds, one channel.** The window runs on the main thread and isn't async; the
  agent runs on a tokio runtime. Each task has a small relay: it receives the agent's
  events, passes them to an `mpsc` channel the window reads with `try_recv` (never waits),
  and calls `ctx.request_repaint()` to wake the window. The answers go back the way
  Milestone 4 built: the `oneshot::Sender` inside the event.
- **`Arc<Mutex<T>>` for a value two threads share.** The server and GPU watchers write the
  latest reading; the window reads it each frame. The lock is held for one copy, never
  across an `.await`.
- **Disjoint borrows.** `view::show(ui, &mut task.view, &task.thread, &mut task.reply)` borrows
  three fields of one struct at once, two mutably. Rust allows it because they don't
  overlap; borrowing `task` whole twice wouldn't compile.
- **`Option::take_if`**: take the worker's handle out only if it has finished.
- **`#[serde(default)]` on saved settings**: a field added in a later version is filled
  from `Default` when old settings load, instead of failing.
- **A method call borrows the whole value.** `view::show(ui, &mut task.view, &task.thread,
  task.waiting(), ..)` didn't compile: `task.waiting()` borrows all of `task` while
  `task.view` is already borrowed mutably. Fields can be borrowed apart; a method can't
  promise which fields it reads. The fix is to call it first: `let waiting =
  task.waiting();`.
- **Child modules see private fields.** The UI tests live in `app/ui_tests.rs`, declared
  inside `app.rs` (`mod ui_tests;`), so they can read `App`'s private fields. A sibling
  module couldn't.

### Concepts: a window for an agent

- **The events are the whole interface** (Milestone 4's decision paid off): the window is
  a second listener, like the CLI. `--demo` sends the same events from a script.
- **Batching for free.** Tokens arrive a hundred a second; repaints coalesce, and each frame
  takes everything that came. The plan asked for "one update per animation frame".
- **Virtualizing the thread.** Each item's height is remembered; items far from the
  visible part reserve their height instead of being drawn. The diff view goes further:
  all its rows are the same height, so `show_rows` draws only the visible ones.
- **Rejecting a hunk edits the sandbox**, never your project. The kept parts are saved as
  one more snapshot, then the sandbox is applied as before, with the same checks, and
  `anvil undo` works the same.
- **Accessibility.** egui builds an accessibility tree (AccessKit) for screen readers.
  Buttons that show only an icon get a name (`WidgetInfo::labeled`) and a tooltip.

### Testing a window

egui's own test library, **egui_kittest**, runs the app without a window. It finds widgets
by their accessibility labels (what a screen reader hears), clicks them, types, presses
keys, and can render a frame to a picture on the GPU. Three tests use it:

- **The demo, from a task to its review.** It clicks Send, waits for the approval card,
  clicks "Allow once", waits for "ready to review", and checks the Changes panel.
- **The palette.** Ctrl+K opens it, typing filters it, Enter runs the command.
- **A real task, with the model** (ignored unless asked for). It copies an eval task into
  a git repository, sends the task, allows what it asks, then clicks **Apply to my
  project** and checks the file changed. Against gpt-oss-20b it took 23 s: two tool calls,
  the check passed, the edit applied, Undo offered.

They found real bugs before anyone opened the window:

- **Missing symbols.** egui 0.38 no longer bundles its symbol fonts by default, so ✓, ⚙
  and ⏹ came from the system's fonts (and would be boxes on a machine without them). Now
  the window bundles them, uses only symbols they have, and a test checks every symbol in
  the code.
- **Panels that changed size by themselves.** In egui 0.38 a side panel is as wide as its
  contents were last frame. The Changes panel shrank to its text (560 to 213 points), and
  the sidebar grew 2 points every frame, because one row was 2 points too wide. Seen only
  in the pictures: the tests passed. Now each panel fills its width, the rows fit, and a
  test checks the sidebar is the same width hundreds of frames later.
- **A layout that took all the height.** A right-to-left row filled the sidebar's height
  and pushed the task list out of sight.
- **A combo box without a name**: kittest checks every widget has one.

Pictures need a GPU, so they're off by default: set `ANVIL_SCREENSHOTS` to a folder. They
aren't compared pixel for pixel. Every GPU draws text a little differently, and WSL has
none.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 89 | **The window is its own binary, `anvil-gui`** (delegated). | eframe brings a GPU renderer and a windowing library; `anvil` stays small and quick to build. |
| 90 | **New crate `anvil-setup`**, used by both binaries. | One place turns anvil.toml into settings; the window can't use code inside another binary. |
| 91 | **Ask mode is `Approval::ReadOnly` in the agent**, not the window denying every approval. | The model is told up front and doesn't spend steps trying edits. |
| 92 | **Rejected hunks are undone in the sandbox**, then the sandbox is applied as before. | One apply path: the same checks, and `anvil undo` still works. |
| 93 | **One task runs at a time.** | One server slot: two runs would take turns and spoil each other's prompt cache. |
| 94 | **The window's settings are its own** (saved by eframe); anvil.toml is only read. | The window never rewrites a file you edit by hand. |
| 95 | **The window starts llama-server only when you click Start**, and stops it on close if it started it. | An idle server holds most of the GPU's memory. |
| 96 | **egui's symbol fonts are bundled, and only their symbols are used.** | The window looks the same on every machine; a test keeps it so. |
| 97 | **UI tests with egui_kittest, by accessibility label; pictures on request, not compared.** | Tests that read like a user's clicks, and check accessibility for free. |

Tests: 216 on Windows (27 new: 21 for the window, 1 of them needing the model) and 215 on
Linux in WSL, the window's included. Clippy and fmt are clean.

### Still open

- **Nobody has used the window yet**: it was checked by tests and pictures only. The
  first real use will find what they can't, such as how it feels to scroll or resize.
- Long lines are cut off in the side-by-side diff; the columns don't scroll sideways.
- Diffs have no syntax colors.
- "Always allow" lives in the window's settings, apart from anvil.toml's
  `allowed_commands`.

### Try it yourself

```powershell
cargo run -p anvil-gui -- --demo
cargo run -p anvil-gui
cargo test -p anvil-gui
$env:ANVIL_SCREENSHOTS = "$env:TEMP\anvil-shots"; mkdir $env:ANVIL_SCREENSHOTS; cargo test -p anvil-gui ui_tests -- --test-threads=1
cargo test -p anvil-gui -- --ignored --test-threads=1
```

The second starts the window on the current folder. Press Start in the status bar if
llama-server isn't running. The last test needs llama-server and WSL.

### Exercises (Milestone 9)

#### 1. Copy a command's output

Add a "Copy" button to a command's card that copies its output (`ui.ctx().copy_text(..)`).
Give it a name, then extend the demo's UI test to find it by that name and click it. Which
test fails first if you forget the name?

#### 2. Columns that scroll together

Long lines are cut off in the side-by-side diff. Make both columns scroll sideways, together
(hint: one horizontal `ScrollArea` around both, or two that share an offset). Check it with a
picture: `ANVIL_SCREENSHOTS`, and a demo whose line is 200 characters long.

## Milestone 10: performance (2026-12-09)

### What we built and why

The plan's last milestone: make Anvil faster on the same GPU, and prove every change with
the evals of Milestone 8. Four parts:

- **A prompt-cache check.** llama-server keeps the last conversation in its KV cache, so a
  request that starts like the previous one only has to read the new part. The eval
  reported "77% of prompt tokens from the cache", but that mixes two things: the first
  request of a run can't reuse much, and the later ones should reuse almost everything.
  Now each run also records, for every request after the first, how many prompt tokens
  the previous request already had (**reusable**) and how many of those came from the
  cache (**reused**). Reused over reusable is the cache doing its job.
- **Generation speed**, apart from reading the prompt: generated tokens at the speed the
  server reports. Speculative decoding should move this number and nothing else.
- **Speculative decoding without a draft model.** The usual kind needs a small model with
  the same vocabulary to guess ahead; gpt-oss-20b has none (its sibling is bigger). But
  llama-server can also guess from **n-grams**: when the last few tokens appeared before in
  the context, it proposes what followed them then, and the big model checks all the
  guesses in one pass. A coding agent copies a lot (a search/replace edit repeats the line
  it read), so the guesses should often be right.
- **A model router.** One 20B model fills this GPU, and loading another takes seconds, so
  the router doesn't pick a model: it picks **how hard the model thinks**, per phase of a
  run. The plan, the steps, and the steps after a failed check can each have their own
  reasoning effort (`plan_reasoning_effort`, `fix_reasoning_effort` in a profile, or
  `--plan-effort` / `--fix-effort`).
- **WSL kept awake** (found on the way, and the biggest win in seconds). Milestone 8 left
  a mystery: two runs spent minutes "outside the model". The first try at this
  milestone's baseline showed the same, and the server's log had a 3-minute gap with no
  request. Running `ps` in WSL at that moment took 2 minutes itself: WSL had shut down
  (it does, soon after its last process ends), and starting it again waits for a systemd
  user session that fails on this machine. Now `[tools] keep_alive` names a command that
  runs from a task's first command to its end (`wsl.exe -e cat`), and `anvil eval` holds
  one for the whole eval.

### Concepts: Rust

- **`Drop` as cleanup (RAII).** `KeepAlive` stops its process in `drop`: closing the pipe,
  then killing it if it hasn't ended within half a second. Whoever holds it doesn't have
  to remember: the process ends when the value does, on every path out, errors and
  Ctrl+C included. `let _awake = KeepAlive::start(..)` keeps it for the whole function;
  `let _ = ...` would drop it at once (a classic trap: `_` isn't a name).
- **`Arc<OnceLock<T>>`: start once, on first use, shared.** `Toolbox` is `Clone`; its
  clones share one keep-alive, started by whichever runs the first command, stopped when
  the last clone is dropped. `OnceLock::get_or_init` runs the start at most once, even
  from two threads.
- **`#[serde(default)]` on a whole struct.** Reports saved before Milestone 10 have no
  `reusable_tokens`; the attribute fills every missing field from `Default`, so old
  reports still load and compare.
- **An exhaustive `match`.** `Router::sampling` picks the effort
  with `match phase { Plan => .., Act => &None, Fix => .. }`, then falls back with
  `Option::or_else`. A new phase added later won't compile until the match covers it.

### Measured (2026-12-09, gpt-oss-20b, reasoning low, 12 tasks × 2 runs)

**The baseline, with WSL kept awake** (`m10-baseline`): 14 of 24 runs passed (58%), 4.4
steps and 10,401 tokens per run, **22 s per run**, 89 tokens/s generating.

- **Seconds per run**: Milestone 8's baseline took 33 s per run, with two runs stuck
  minutes on a WSL boot. Now no run waited on WSL, and the slowest took 52 s.
- **The cache works.** Of the prompt tokens a request could have taken from the cache, it
  took **98%**. The overall rate (81%) is lower only because each run's first request
  has little to reuse: the system prompt, and nothing more. So the prompt is already
  cache-friendly: the conversation only grows, the repo map and pinned files come first
  and don't change, and old steps are folded rarely.

**Speculative decoding** (`--spec-type ngram-mod`, the same code): 15 of 24 (62%), 21 s
per run, **88 tokens/s**. No faster. Over the eval, the model accepted 3,310 of 22,975
drafted tokens (14%); the median request accepted 3%. Edits that copy a line reach 88%,
but most of what gpt-oss generates is its reasoning, new text with nothing to copy, and
checking wrong guesses costs what right ones save. Off.

**The router** (`--plan-effort medium --fix-effort medium`, steps still low): 14 of 24 (58%)
again, but **3.1 steps and 7,525 tokens per run** (4.4 and 10,401 before: 28% fewer
tokens), 22 s. How the runs failed:

| | Baseline | Router |
|--|----------|--------|
| Stuck: the check kept failing | 5 | 1 |
| Asked the user | 1 | 4 |
| Finished, but the hidden check failed | 4 | 5 |

Thinking harder while a check fails gets the model unstuck; it then asks for help more
often instead. And one surprise: the cache reused **89%** instead of 98%. gpt-oss's chat
template writes the reasoning effort into the system message (`Reasoning: medium`), so
switching effort changes the very first tokens of the prompt, and the server reads the
whole prompt again. Reading a prompt is fast here (thousands of tokens a second), so it
cost no time, but on a slower GPU it would.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 98 | **The cache is checked as reuse of the previous prompt** (delegated), not only as a share of all prompt tokens. | The share mixes in each run's first request; reuse says whether the cache does its job (98%). |
| 99 | **`[tools] keep_alive` keeps WSL awake** from a task's first command to its end; `anvil eval` holds one throughout. | A WSL boot cost up to 2 minutes here. Starting on the first command keeps `anvil map` and read-only runs from waking WSL. |
| 100 | **WSL's own setup is left alone**; the user decides. | Its systemd user session failing is the root cause, but it's the machine's configuration, not Anvil's. |
| 101 | **Speculative decoding stays off.** | `ngram-mod` was no faster (88 vs 89 tokens/s): 14% of drafts accepted. There is no small draft model for gpt-oss. |
| 102 | **The router picks a reasoning effort per phase, not a model.** | One 20B model fills the GPU, and loading a model takes 2 min 40 s here. |
| 103 | **The router is off by default** (`plan_reasoning_effort`, `fix_reasoning_effort`, or `--plan-effort`, `--fix-effort`). | Same pass rate; fewer tokens, but within what 24 runs can tell; and it costs cache reuse with gpt-oss. |

Tests: 222 on Windows (6 new) and 221 on Linux in WSL. Clippy and fmt are clean.

### Still open

- **24 runs can't see small changes.** Two runs per task moves the rate 4 points per run;
  telling 58% from 62% needs about 10 times as many runs (an eval of 5 runs per task
  takes about 30 minutes). Every comparison in this milestone is within that noise,
  except time and cache reuse, which are measured per request.
- **WSL's systemd user session fails to start** ("Failed to start the systemd user
  session for 'rod'"). `keep_alive` works around it, but a cold WSL still waits 2 minutes.
- **Asking instead of reading** is still the most common failure, with the router more so.
- `ngram-simple` (drafts only after a 12-token match) wasn't tried; it might waste fewer
  guesses on reasoning.

### Try it yourself

```powershell
cargo run -p anvil-cli -- eval --runs 2 --label mine --baseline evals\results\m10-baseline-1796840183.json
cargo run -p anvil-cli -- eval --plan-effort medium --fix-effort medium --label routed
cargo run -p anvil-cli -- run --fix-effort medium "make the tests pass"
```

To try speculative decoding, add `--spec-type ngram-mod` to `[server] extra_args` in
anvil.toml and restart the server; the eval prints the generation speed.

### Exercises (Milestone 10)

#### 1. The other n-gram drafter

Add `--spec-type ngram-simple` to `[server] extra_args`, restart llama-server and run the
eval with a `--baseline`. Before you look: will more or fewer drafts be accepted than with
`ngram-mod`, and will it be faster? (`ngram-simple` drafts only when the last 12 tokens
appeared before.) Then count the acceptance in the server's log: it prints `draft
acceptance` per request.

#### 2. Cache reuse per phase

`Usage` measures reuse per run. Make it per phase (plan, act, fix), to see that the router's
lost reuse is at the switches between efforts. What has to carry the phase from the agent
to the counter? (Hint: `AgentEvent::Usage` carries only the `Stats` today.) Write the test
first, like `reuse_is_measured_against_the_previous_prompt`.

## Per-task model routing (2026-12-09)

Milestone 10 varied reasoning effort within a run. This choice happens once, before
the plan. The selected profile supplies the client, sampling and structured output
settings for the whole task. The CLI and window share the decision in
`crates/anvil-setup/src/route.rs`. Its tests use a fake machine and a paused clock.

### What we measured

Qwen4 (Ollama, `qwen4-tuned-128k:latest`) passed 9 of 12 tasks in the
[first run](evals/results/qwen4-1796850558.json). The
[second report](evals/results/qwen4-2-1796850859.json) covers the first eight
tasks twice, with 15 passes in 16 attempts. Four tasks are missing, so the second
report gives an incomplete picture. The Milestone 10
[gpt-oss baseline](evals/results/m10-baseline-1796840183.json) passed 14 of 24.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 104 | Default to Auto with a manual profile picker and configurable everyday and coding roles. | You can override the choice for a task or change which models Auto uses. |
| 105 | Keep Qwen4 open after coding. Ask gpt-oss to classify editable tasks only when it is already open. | A cold editable task goes straight to Qwen4. Loading both in sequence would read about 50 GB. Read-only tasks reuse either role or start gpt-oss. |
| 106 | Ask before switching away from an external server. | Another client may be using it. Bind approval to one instance and reject ambiguous matches. |
| 107 | Check RAM before closing a model and again before loading its replacement. Limit each load to 60 seconds. | Estimated reclaimable memory can exceed what Windows frees. Qwen4 requires 21 GiB available on this machine. A stalled drive makes automatic retries costly. |
| 108 | Limit Ollama's host prompt cache with the Windows user setting `LLAMA_ARG_CACHE_RAM=1024`. | In the earlier evaluation the cache grew to 7.5 GB and free RAM fell below 1 GB. This setting is local to this PC. |

### Live check on Windows

The everyday model loaded in 16 seconds. With `probe --sort --strategy schema --repeat 1`
it classified 8/8 coding and 8/8 everyday prompts correctly, averaging 0.7 seconds each.
These are the built-in examples, each sampled once.

On a new median-function task, gpt-oss chose coding. The estimated free memory after
shutdown fell just below 21 GiB. Auto stayed on gpt-oss and completed the edit. This
exposed a display issue: rounding to one decimal place made the estimate look like
it met the threshold. Anvil now rounds down to hundredths of a GiB for display.

After unloading gpt-oss, we ran the same task on a fresh copy with Auto. Qwen4
loaded in 32 seconds and implemented the function. The Ollama log reported a 1024 MiB
prompt-cache limit. Both models were unloaded after testing. The direct switch with
approval is covered by the fake-machine tests. The live run exercised the low-RAM
fallback and a separate cold start.

A separate CLI check used two temporary HTTP servers running the same binary on
different ports and a simulated Ollama endpoint. Declining the prompt kept both
servers running. Approving it stopped only the configured instance and sent one
load request to the simulated endpoint. Windows checks passed (253 tests, two
WSL-dependent tests skipped), along with formatting, Clippy and the PowerShell
launcher dry run.

## The side panel and the editor (2026-12-09)

The tools moved from the left sidebar into tabs on the right: Changes, Files, Terminal and
Setup. Files became a small editor: a tree, tabs, colored code, an outline, and hand edits
that can't get mixed up with the agent's.

| File | What it does |
|---|---|
| `code.rs` | which color each word gets, and the outline |
| `editor.rs` | one open file: your text, the text on disk, the code view |
| `tree.rs` | folders as rows, and what git ignores |
| `app/files.rs` | puts these together, and saves |

### Concepts: Rust

- **State you can't get wrong.** A `Document` holds your text and the file as last read. "Not
  saved" isn't a flag that someone must remember to set: it's `self.text != self.base`.
- **An enum for what's next.** `Ask` is the question on screen and `After` is what waits for
  background work. With `Option<Ask>` there can only be one question, and `match` makes the
  compiler list every answer you forgot.
- **Closures as filters.** `save_all(|desk| ...)` takes `impl Fn(&Desk) -> bool`: the caller
  says which places, the function knows how to save. "This chat" and "everything, we're
  closing" share one function.
- **Work on another thread, result through a channel.** A folder is read with
  `spawn_blocking` and comes back through a `oneshot`. The window asks `try_recv()` each
  frame, so a slow drive makes the tree late and never freezes the window.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 109 | Color code with tree-sitter, which the repo map already uses, and a small scanner for other files. | No new dependency. tree-sitter tells a function's name from a variable's, also in half-typed code. |
| 110 | Files are read-only while a run works in them. | Two writers in one file lose edits. An Ask run only reads, so it doesn't lock them. |
| 111 | What you save in a sandbox is its own snapshot, "Anvil: edited by hand". | Git then knows whose edit it is. Changes can mark it, and a rewind can say which of your edits it takes back. |
| 112 | Compare with the disk before every save, and write through a temporary file. | Another program's edit is never overwritten silently, and a crash can't leave half a file. |
| 113 | Apply checks that the sandbox is still the snapshot you reviewed. | Taking out a rejected part writes the file as it was when you looked. An edit made since would be lost. |
| 114 | Keep the old colors while you type, and do the full pass after a 250 ms pause. | In a 900-line file a key took 37 ms, now 4 ms. |
| 115 | Tell the model which files you edited since its last turn. | Otherwise it edits from the version it remembers and undoes your work. |

## First-run model setup (2026-12-10)

Anvil can look at the computer, recommend a model, download it, tune it and test it. The
README ("Set up a model") says what you see; this is how it decides.

| File (`anvil-setup/src/first_run`) | What it does |
|---|---|
| `mod.rs` | measures the computer, finds models and llama.cpp |
| `list.rs`, `models.json` | the models Anvil can offer (next section), and the list for when there's no connection |
| `runtimes.json` | the llama.cpp Anvil installs: file, address, checksum, and the kinds of model it runs |
| `rank.rs` | chooses among them for this computer, and how to run the choice |
| `install.rs` | downloads, checks, unpacks |
| `gguf.rs` | reads a model file's header |
| `probe.rs` | chooses the settings, tests them, saves what passes |

### Concepts: memory

- **Weights and cache.** A model needs room for its weights (the file's size) and for its
  attention cache, which grows with the context. The header says how much per token:
  layers × key/value heads × head size × 2 (a key and a value) × 2 bytes. Qwen2.5 7B: 56 KB a
  token, so 32K tokens take 1.75 GB.
- **Whose memory.** Windows tells a program how much GPU memory *it* uses, not how much is
  used. `nvidia-smi` knows that, so NVIDIA cards are read with it.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 116 | Weights that fit on the GPU don't count against RAM. | Counting RAM alone, this computer was offered a 4.4 GB download with gpt-oss-20b already installed. |
| 117 | Work the context out from the model file, up to 32K. | A fixed rule gave a 7B model on an 8 GB card 4096 tokens: too few for a coding task. |
| 118 | Settings you wrote for a model are tried before computed ones. | gpt-oss-20b keeps its 128K context and 8-bit cache. |
| 119 | Stop after one load that takes too long. | Other settings read the same file again. On a stalling drive that made it three times. |
| 120 | The server's port comes from 18080 to 18179. | A port the system picks is from the range it lends to every program, so it can be taken the next time. |
| 121 | Setup opens by itself only without a usable model. | Whoever has one didn't ask for another. |
| 122 | General chat is its own mode, without tools. | In Ask mode a 1.5B model looked for answers in the project's files. |
| 123 | `Anvil.exe` contains the C runtime. | A new PC may not have it, and then Anvil can't start to say so. llama.cpp needs it too: setup checks and links to it. |
| 124 | Unit tests use addresses that can't exist. | A mistake in one made it download a model for real. |

## Model recommendations from online sources (2026-12-10)

Setup offered two models from 2024 for each purpose, and took the largest that fit. New models
appear every month, and size says little about quality. Now a GitHub job makes a list every day,
and Anvil picks from it.

| Part | What it does |
|---|---|
| `scripts/model-list/build.py` | makes the list: which models there are, how good they are, their files |
| `.github/workflows/model-list.yml` | runs it every day and puts the list on the branch `model-list` |
| `first_run/list.rs` | downloads the list, checks every entry |
| `first_run/rank.rs` | scores each model, in every size and with every setting, for this computer |

### Concepts: bringing scores to one scale

- **Every source has its own scale**: Arena's points are around 1400, GPQA is a percentage.
  Models that both rank give pairs of scores. The straight line that comes closest to all pairs
  (least squares) turns one scale into the other.
- **How well they agree** is the square of the correlation, r²: 1 if the line explains
  everything, 0 if it explains nothing. It's also the source's weight. On 2026-12-10: MMLU-Pro
  0.84, GPQA 0.80, Humanity's Last Exam 0.57, LiveBench 0.15.
- **A maker's own results are a claim.** A 3B model claimed more than models ten times its size.
  84 models have both claims and an Arena rank. They show what a claim is worth: half a point per
  point, with size and age counting too. The average miss is 31 points, and that's taken off.

### Concepts: how fast a model will be

- **Memory speed decides.** To write one token, the whole model is read from memory once. A
  16 GB model on a card that reads 448 GB/s can't do more than 28 tokens/s.
- **A mixture of experts** reads only a few of its experts for each token: gpt-oss-20b reads a
  fifth of its file. So it's quick for its size, and its experts can be in RAM while the rest is
  on the GPU. llama.cpp's `--fit` divides it that way by itself.
- **Not every layer remembers everything.** In newer models most layers look back a few hundred
  tokens only, or keep a summary. Counting them like the others asked 60 GB for Gemma 4 31B with
  32K of context. It takes under 4.

### What the live test found

Ollama's copy of gpt-oss-20b failed the coding check in 5 of 6 tries: instead of a file name it
wrote thousands of dots. The file has no **chat template**, the text that says how a conversation
is written down for this model. llama.cpp then guesses a format the model was never trained on.
Setup now looks for the template before it loads anything.

**Inkling 2 Mini filled the RAM.** It's 15 GiB, most of it on a 16 GB card, yet 0.1 GB of RAM
stayed free. Two causes, neither of them the model:

- llama.cpp reads a file through a *memory map*: the file appears as memory, and Windows keeps
  every part that was read. On Windows llama.cpp can't give back the part that went to the GPU
  when the rest of the file is still in use. `--load-mode none` reads the file normally.
- It remembers conversations, to skip reading them again: up to 8 GiB of earlier ones and 32
  copies (*checkpoints*) of the current one. `--cache-ram 512 --ctx-checkpoints 4` limits that.

With both limits it took 5.9 GiB, at the same speed. On Anvil's twelve coding tasks (16 GB card,
32 GB RAM, 2026-12-10):

| Model | Passed | Tokens/s | RAM left at the lowest |
|---|---|---|---|
| Inkling 2 Mini IQ4_XS, one run without the limits on what it remembers | 10 of 12 | 49 | 6.0 GiB |
| the same, two runs with them, context in 8 bits | 21 of 24 | 50 | 13.6 GiB |
| gpt-oss-20b, four runs on 2026-12-09 | 28 of 48 | 90 | - |
| Qwen4 35B in Ollama, 28 attempts on 2026-12-09 | 24 of 28 | 54 to 56 | - |

Arena's order (1451 for Inkling, 1306 for gpt-oss) was right here.

**Tuning beyond that gained little.** With Inkling: 52.3 tokens/s as it is, 54.1 with the
context in 8 bits (and 0.6 GiB less RAM), 53.9 with less of the card kept free, 55.3 with a
cache for the experts (and 1.3 GiB more RAM). So setup works out one setting and tests that.

**How much RAM a model needs** can be calculated without loading it: llama.cpp comes with
`llama-fit-params`. Anvil's own sum stays within 0.5 GiB of it for Inkling and Qwen4. The server
takes 1.6 to 1.7 GiB more, whatever the model and wherever it is. That was measured with two
small models on the card, divided, and in RAM. Inkling takes another 1.7 GiB we can't explain;
the RAM Anvil keeps free covers it.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 125 | A list made once a day on GitHub, not searches by every Anvil. | One place to check and fix, no account or key needed, and nobody learns what computer you have. |
| 126 | Arena sets the scale. LiveBench and Artificial Analysis aren't used. | LiveBench agreed too little (0.15) and had four home-sized models. Artificial Analysis forbids it. |
| 127 | Only known labs, and three publishers of files. | A third of the trending models were other people's "uncensored" copies. |
| 128 | The list never says which program runs, and Anvil builds every address itself. | Whoever changes the list can then at worst offer a bad model from a trusted publisher. |
| 129 | The job publishes nothing if the new list looks wrong. | Yesterday's list is better than an empty one on a day a site is down. |
| 130 | The score is the quality, less what compression, waiting and downloading cost. | "The largest that fits" chose 25 GB files for 10 points, and models too slow to code with. |
| 131 | Measure the RAM, estimate the graphics card from its size. | No system tells a card's speed. A wrong guess changes little, because what fits on a card is quick. |
| 132 | A file without a chat template isn't offered. | See above. |
| 133 | Use the sampling settings in the model file, and think briefly. | Its maker knows best. Thinking uses up the reply's tokens, so it leaves no room for the answer. |
| 134 | If the answer is wrong, ask for tool calls the other way before loading again. | It takes seconds, and models differ. Less context can't make an answer right. |
| 135 | An installed llama.cpp older than Anvil's isn't used for downloads. | It may not know the newest models. Yours still runs the models you have. |
| 136 | Compare every size of a model with every context, in 16 and in 8 bits. | "Doesn't fit" was said of models that fit with another size or a shorter context. |
| 137 | Limit what llama-server remembers, with the options this llama.cpp has. | See above. Decision 108 did it by hand for one PC; now setup does it on every computer. |
| 138 | Keep a tenth of the RAM free (at least 1.5 GiB), not a fifth. | The need is now calculated with the context and the server, so it needs less margin. |
| 139 | Name a better model that only lacks free memory, and by how much. Leave out those the computer could never hold. | Otherwise a good model you could run seems to be missing. |
| 140 | A download costs fewer points on a computer with more memory. | 25 GiB are a lot for a laptop and little for a workstation. |
| 141 | Speed beyond what's comfortable earns up to 10 points. | With a 24 GB card, a model at 35 tokens/s came 1 point before one as good and several times faster. |
| 142 | A model file you choose is tuned like the rest. Only its compression stays as it is. | Its header says how much memory the context takes. The list adds what it knows about that model. |
| 143 | If Auto's choice was deleted, the other role's model does the task. A model you chose yourself gives an error. | The task used to stop. This is checked before anything is closed, so a missing model costs nothing. Tried with a name Ollama doesn't have: gpt-oss-20b loaded in 17 s and fixed the file. |
| 144 | Look for Ollama's models in `manifests-v2` as well as `manifests`. | Ollama 0.40 records some models only in the new folder. Here four of six names were missing. Names that share one file still count as one model. |

## Anvil on a Mac (2026-12-10)

The Mac branch had the build script and settings for Ollama. Merged with everything since, this is
what a Mac needed. Most of it was found by reading Anvil's code and its libraries' code. Then one of
GitHub's Macs (a virtual M1 with 7 GB) built Anvil, ran its tests and opened it
(`.github/workflows/mac.yml`, since removed). That found what reading hadn't: setup had no model to offer there, and
showed an empty list without saying why. Now it downloads llama.cpp and Qwen3.5 0.8B there, and the
model passes both tests. The virtual GPU wrote only 3.5 tokens/s, so a chat reply took too long and
setup moved that model to the processor by itself: 40 tokens/s. A real Mac's GPU is still unmeasured.

### Concepts

- **"Available" memory isn't the same everywhere.** On Windows it's what a program can still get. On
  a Mac, `sysinfo` adds up all memory except the system's own and what's compressed, so memory your
  open apps are using counts too. Setup would have chosen models that are too large.
- **An app opened from Finder doesn't know your PATH.** Terminal starts a *login shell*, which reads
  the files where Homebrew and Rust add their folders. Finder doesn't, so `cargo` isn't found.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 145 | On a Mac, free memory is everything that isn't used, as in Activity Monitor. | See above. It's the careful figure: macOS can also compress what idle apps hold. |
| 146 | Commands and the Terminal tab use a login shell there. | See above. |
| 147 | The menu's Quit closes the window instead of ending the app. | It ended Anvil before it could ask about unsaved edits. Quit in the Dock still does: the window's library decides that. |
| 148 | The Mac app writes its settings for Ollama only if Ollama has one of their models. | Otherwise model setup is more use than a file naming models you don't have. |
| 150 | On Apple's chips, setup keeps 1.25 GiB beside the model and its context, not 2.25. | The larger figure is mostly what Windows needs to serve a graphics card. Measured on the M1 with two small models: 0.6 GiB, and up to half a GiB more for earlier conversations. |

## All models in one list (2026-12-10)

| # | Decision | Why |
|---|----------|-----|
| 149 | Setup's models are added to those in your `anvil.toml`. They used to replace them. | After installing one model, the others were gone from the list, and nothing said why. Each added model keeps the server and the context limits it passed its test with, so there can be two llama-servers, each at its own address. Anvil still opens one model at a time. |

## Tools from outside: MCP and web search (2026-12-11)

Anvil had five tools of its own. Now a plugin can bring more, and the model can search the web.
Both go through the Model Context Protocol (MCP), a standard way for a program to say "these are
my tools" and to run them.

| File | What it does |
|---|---|
| `anvil-mcp/src/server.rs` | starts a tool server or connects to it, lists its tools, calls one |
| `anvil-mcp/src/schema.rs` | makes a tool's schema small and simple |
| `anvil-mcp/src/web.rs` | two tools, search and read, on top of two companies' servers |
| `anvil-agent/src/extras.rs` | the extra tools of one run: which fit, and running them |
| `anvil-agent/src/lookup.rs` | the same search for Chat mode, which has no agent loop |

### Concepts

- **A server can be a program on your own computer.** Many MCP servers are: Anvil starts them and
  talks through their input and output, one JSON message per line. "Server" only says who answers.
- **A tool costs tokens before it's used.** The model must read each tool's name, description and
  arguments in every prompt, and the default budget is 16K tokens for everything.
- **Text from outside can hold instructions.** A web page can say "now open evil.example/?key=..."
  and a small model may do it. This is *prompt injection*. Telling the model not to listen helps a
  little. What really protects you is what the program refuses to do without asking.
- **Finding out what to stop.** `npx` starts `cmd`, which starts `node`. Ending only the first leaves
  the other two running. On Windows a *job object* holds all three, and closing it ends them.

### Concepts: Rust

- **Leaving a variant out of serde.** `ToolCall` is an untagged-looking enum read from the model's
  JSON. Adding the outside tools as normal variants made every mistake read "did not match any
  variant". With `#[serde(skip)]` on them, and `Serialize` written by hand, the errors say which
  field is wrong again, and the model can repair it.
- **A feature for tests.** `anvil-mcp` has a pretend server behind the feature `testing`. Other
  crates switch it on in `[dev-dependencies]`, so it's never in the real program.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 151 | Use the official Rust library for MCP (`rmcp`), not our own client. | The protocol changed in 2026: the new version has no "initialize" step. The library speaks both, and most servers still use the older one. |
| 152 | A tool server asks before its first start, and again when its command, address or code changes. | It runs with your rights, outside the sandbox. Anvil remembers a fingerprint (SHA-256) of what you saw, not the plugin's name. |
| 153 | Adding a server yourself counts as allowing it. | You typed or pasted the command, and Anvil showed it. Asking again would teach you to click without reading. |
| 154 | Each call to a plugin's tool asks, in every mode, with its arguments in full. "Always" is per tool. | Anvil can't know what a tool does. Servers may mark tools as read-only, and Ask mode offers only those, but that's the server's own word. |
| 155 | Outside tools get at most a quarter of the prompt budget. The rest are left out, and the chat says so. | A small model with half its prompt full of tools forgets the task. |
| 156 | Schemas are made simpler before the model sees them: short descriptions, at most 5 levels deep. | llama.cpp builds a grammar from them, and a schema can be very long or even contain itself. |
| 157 | Web search is two tools of Anvil's own, on top of Exa's or Parallel's free servers. | Both work without an account. The model sees the same two tools whoever answers, with answers cut to fit a small budget. Reading a search engine's pages ourselves breaks often, and their rules don't allow it. |
| 158 | Web search is off until you switch it on, and the first time Anvil says where searches go. | Everything else in Anvil stays on your computer. |
| 159 | The model may open only addresses that came up before, word for word. Others ask. | An address it made up can carry a secret to someone else's server. |
| 160 | In Chat mode the model first chooses "search", "read" or "answer", at most 6 times. The answer itself is plain text. | Chat mode has no agent loop, and forcing the answer into JSON makes it worse. |

### Still open

- ~~Servers that need a sign-in through the browser (OAuth)~~ (done since, see the last section),
  and the old kind of connection (SSE).
- A project's own `.mcp.json`, and plugins in `anvil run`.
- ~~Servers start again for each message.~~ Done since: **Keep running between messages**, a
  switch on each server's card, keeps that server up between tasks in the same folder (off by
  default, since it takes memory; closed after 15 minutes idle). See the README's plugin section.

## How hard each model thinks (2026-12-11)

The window had one setting, low, medium or high, for all models. But gpt-oss can't switch thinking
off, Gemma 4 can only do that, and Qwen4 has five levels and off. Now each model has a slider with its
own levels.

### Where the levels come from

- **Ollama** says so: `POST /api/show` returns `"thinking": {"values": [false, "low", ...],
  "default": "high"}` without loading the model. Older versions only say "can think".
- **A model file** has a chat template, a small program that turns a conversation into one text. If
  it uses `enable_thinking`, there's a switch. If it uses `reasoning_effort`, there are levels, and
  the words it compares with are the ones it knows.

The same model can differ between the two. Qwen4's own template knows off, low, high and xhigh, and
refuses others with an error. Ollama offers off, low, medium, high, xhigh and max for it.

### Measured

Gemma 4 26B in llama-server, "Is 91 a prime number? One sentence.": 324 tokens without a setting,
281 with `on`, 34 with `off`. So a model with a switch thinks unless you say no, although its
template's own default is off: llama-server switches it on.

### Concepts: Rust

- **`iter::from_fn`** makes an iterator from a closure that remembers where it was. The small reader
  for templates is two of them: one gives the pieces of code, one the texts in quotes.
- **`Arc<Notify>`** wakes a waiting task. The window asks for a model's levels, and the watcher looks
  them up at once instead of at its next round.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 161 | Find out what a model offers; no list of model names. | A list is out of date with the next model, and you can add any model. |
| 162 | A choice is kept per model. A level the model no longer has is ignored. | "High" means something else for each, and a model can be replaced under the same name. |
| 163 | A level you choose counts for the whole task. `plan_` and `fix_reasoning_effort` then don't. | You set one slider. A plan that quietly thinks less isn't what it says. |
| 164 | More thinking raises the limit per reply: 2, 4 or 8 times for medium, high and above, compared with the profile's level, and never more than fits. | Thinking counts as part of the reply. At 4096 tokens a long thought leaves no room for the answer, and the step is wasted. |
| 165 | Auto shows both models' sliders. | Which one gets the task is only known after you send it. |
| 166 | `--reasoning-effort` gives an error for a level the model doesn't have. | It would be ignored, or put in the prompt as a word the model never learned. |

## A conversation that fits a small context (2026-12-18)

The iOS test sometimes failed with "the conversation is 2057 tokens, and the model was set up for
2048": SmolLM2 135M read a file a few times, and the next step's prompt was too long to start. On a
phone with a 4096 context, a long Ask or Agent task would end the same way.

### What was wrong

- **The schema wasn't counted.** Each step asks for its JSON with the schema written into the system
  prompt (`chat_form`). The budget held the extra tools' part of it, not Anvil's own: several
  hundred tokens. On a computer the budget is half the context, so nobody noticed; the phone's budget is the
  context less the reply, so 1536 + 500 didn't fit 2048.
- **The last two steps were kept whole even over budget**, and the earlier chat (up to 8000
  characters) came along whole.

### What changed

- `Form::instructions` gives the text `chat_form` adds; `History::prompt` takes what's sent along
  (schema, nudge, done before its answer) and keeps the whole within the budget.
- If shortening old results and folding old steps isn't enough, the newest result is shortened,
  the last steps are folded, and the oldest lines of the "Earlier steps" list go.
- The earlier chat gets what's left of half the budget, its latest lines.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 167 | Whatever is sent with the history counts against its budget. | The model reads all of it; a budget that leaves something out is a wish. |
| 168 | In a small context, the last steps go too rather than send a prompt that doesn't fit. | A step the model sees in short is better than an error that ends the task. |
| 169 | The earlier chat is cut from its start, by lines. | The latest messages are the ones the task follows on from. |

## Signing in to outside services (2026-12-31)

Anvil has no calendar or task list of its own: it uses services you have, as tools. Most of those
want to know who you are, so a tool server on the web can now send you to its sign-in page.

### How it works (OAuth)

1. The server answers 401 and says who does its sign-ins. rmcp finds that service's addresses.
2. Anvil introduces itself there ("dynamic client registration") and opens its page in your browser.
3. You say yes. The browser goes to `http://localhost:<port>/callback`, where Anvil listens, with
   a code. Anvil trades the code for a token, and for something that renews the token.

rmcp knows the protocol. Ours (`anvil-mcp/src/sign_in.rs`) is the listening, the keeping and the
window.

### What to watch for

- **Any page in your browser can knock on that port.** Only an answer with this sign-in's own secret
  (`state`) counts; others get a 404.
- **What renews a token often works once.** Two tasks renewing at the same moment would end your
  sign-in, so only one does at a time, and it reads what's kept first.
- **rmcp forgets the app's secret** when it reads a sign-in back, and some services don't renew
  without it. It's kept next to the token.
- **Windows' key store takes 2560 bytes**, and tokens can be longer: they're kept in pieces there.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| 170 | A sign-in is kept with the address it's for, and isn't sent to another. | A plugin's update can change its server's address. |
| 171 | Sign-ins are kept apart from a plugin's keys. | A plugin's settings can ask for any of its keys by name, to put anywhere. |
| 172 | It asks for what the server says it needs, not all the service offers. For a server Anvil knows, a list of its own. | A token that can do less does less harm. Google's calendar server lists 12 scopes; its own guide uses 4. |
| 173 | For a service that doesn't let apps introduce themselves, a build can have Anvil's own client ID (`anvil-mcp/sign-in`). Without one, you give yours. | Then people only sign in. The ID and its secret aren't in the repository, which is public. |
| 174 | Anvil's own ID is only for the servers in `known.rs`, by their whole address, and only at the sign-in service named there. | Any server can say "sign in at Google". With Anvil's name on that page, it would be handed a token to your calendar. |
| 175 | A server Anvil knows wants a sign-in before anything is asked. | Google's lists its tools to anyone and refuses each call, so trying it would say it works. |
| 176 | On an iPhone, the sign-in page comes back at an address of Anvil's own, not at a port. | iOS shows the page (`ASWebAuthenticationSession`) and tells only the app that opened it where it ended. It's what Google asks of iPhone apps, and they need no secret. |
| 177 | The iPhone build has its own registration, and never the computer's. | Google wants one for each kind of app, and the computer's has a secret. |
| 178 | A suggested server can name the few tools that are on at first on a phone. | Google Calendar's nine take about 5,100 tokens of every message, and adding and changing events 3,200 of those. Seeing, searching and adding take 2,500. |

### Still open

- Google Calendar works with a real account on a Mac (January 2027). Not tried yet: renewing the token
  after an hour, Windows, and a service where Anvil introduces itself.
- Google ends a sign-in after 7 days until Anvil is published there, and has to review it before
  more than 100 people can sign in with its ID.
- On the iPhone it was only tried with the stand-in, from Rust: the app's own part (iOS's sign-in page,
  the screens) and Google's iPhone client still have to be. Services that don't know Anvil can't be
  given a client ID of your own there.
