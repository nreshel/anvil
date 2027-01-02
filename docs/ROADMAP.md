# Anvil roadmap

What to add next, why, and in what order. Written 2026-12-15, after fixing the model list
job and widening setup's tuning. Each item says roughly how large it is: **S** (a day or
two), **M** (about a week), **L** (several weeks).

## Done in this round

- **The model list job** (`.github/workflows/model-list.yml`, `scripts/model-list/build.py`):
  - **It crashed on one bad model.** A single model whose file couldn't be read or had an
    unusual header stopped the whole job, so Anvil kept the previous day's list. Now that model
    is left out and the rest is published. The checks in `problems()` still stop a list that
    lost too many models.
  - **It missed models because of names.** Arena calls a model "Mistral Small 3.2 (2506)" while
    Hugging Face says "Mistral-Small-3.2-24B-Instruct-2506". A name with a release number now
    also matches without its size, but only when exactly one model fits.
  - **It dropped models nobody had scored.** About 120 models a day were dropped this way,
    many of them common (Qwen3 8B/14B, Ministral 3, granite 4.0). They now get a cautious
    estimate from their size and age. It's never extrapolated past the newest model with a
    score, it's set at the low end of what the model could be, and it can't push a tested model
    out of the list.
  - **Non-chat models could get in.** Models whose page says they do embeddings, images,
    speech and so on are no longer offered.
  - **New releases weren't found.** Only the most downloaded repositories were read, so a model
    out this week wasn't seen. The newest ones are now read too.
  - **A failed push wasn't retried.** On 2026-12-11 GitHub refused one push for a moment and the
    day's list was lost. The push is now retried, and a failed daily run opens (or comments on)
    an issue.
  - Result on 2026-12-15, run by hand: about 50 models in about 840 versions, up from 35 in 580.
- **Tuning** (`crates/anvil-setup/src/first_run/rank.rs`): setup now chooses among:
  - **Context length:** 4K up to 128K. It never goes past what the model was trained on, and
    past 32K only when the model is entirely on the GPU.
  - **KV cache precision:** 16, 8 or 4 bits. A 4-bit cache uses a quarter of the memory and
    loses some recall, so it's chosen only when it buys more than it costs.
  - **Prompt batch size:** 2048 tokens instead of 512, on a GPU with room for it. This reads a
    long prompt up to twice as fast and matters most for coding.

  These come on top of the existing choices: every quantization of every model, mixture-of-experts
  layouts, and multi-token prediction (MTP). The profile gains `batch_size` and `ubatch_size`,
  which are checked like the other settings.

- **Speeds measured on the device correct the estimates** (`first_run/speeds.rs`): each
  reply's speed is kept per model file, and the tuner scales its estimates for every model by
  the median of measured ÷ estimated (bounded to ⅓–3×). A model that ran shows its own speed.
- **The model list weighs more rankings, and how sure each is**: Arena with style control (the
  board Arena itself recommends), its WebDev and agent boards, and newer tests from model cards
  (Terminal-Bench 2.0, SWE-bench Multilingual, AIME/HMMT 2026, IFBench and more), each fitted
  to Arena's scale and counted by how well it agrees with Arena. A rating from few votes counts
  less, and leans towards what the cards claim.

## The optimization checklist, against Anvil

A long list of ways to fit a model to hardware (profiling, quantization, pruning, MoE, attention,
KV cache, distillation, runtime tuning, multi-objective search, benchmarking) was weighed against
what Anvil is: an app that picks published models and runs them with llama.cpp, on computers and
phones, without training anything.

**Already done**, by the tuner and the engine:

| Item | In Anvil |
| --- | --- |
| Hardware profiling | RAM, VRAM, the memory iOS allows the app, disk, measured memory speed; GPU backend per platform |
| Quantization | Every published quantization of every model is a candidate, weighed by quality loss and fit |
| KV cache | 16/8/4-bit cache, chosen when it buys more context than it costs in recall |
| Context length | 4K–128K, never past what the model was trained on |
| MoE | Expert share and experts per token in the speed estimate; experts in RAM first when VRAM is short |
| Speculative decoding | Multi-token prediction where the model ships it |
| Runtime tuning | Prompt batch size, GPU offload (`--fit`), prompt cache between turns |
| Multi-objective choice | Quality from the rankings against speed for the purpose (chat or coding) and fit |
| Benchmarking | Setup times a real reply; every reply's speed now corrects the estimates (above); `anvil eval` |

**Worth adding** (also in the tables above and below): draft-model speculative decoding, timing
the top two candidates instead of one, a long-context recall check for the 4-bit cache, split K/V
cache types, threads on performance cores only, heat and battery profiles on phones, and a
perplexity check of a downloaded file against its published numbers.

**Out of scope**, and why:

- **Pruning, distillation, neural architecture search, recovery training.** Each produces a new
  model and needs training runs on large GPUs and data, then evaluation to show it didn't get
  worse. Anvil runs published models on your device; the people who publish models do this, and
  the daily list picks up what they release (distilled small models such as Qwen3.5 2B included).
- **Changing attention or MLP layers** of a trained model (linear attention, low-rank MLP, head
  pruning). Same reason: without retraining the model gets worse, and llama.cpp runs the
  architecture the file says.
- **Custom kernels per device.** llama.cpp already has tuned Metal, CUDA, Vulkan and CPU code;
  Anvil chooses its settings rather than replacing it.

## Tuning: what's next

| Item | Why | Size |
| --- | --- | --- |
| **Threads on hybrid CPUs**: `--threads` = performance cores only (done, to be measured) | Intel 12th gen+ and Apple chips slow down when llama.cpp also uses efficiency cores. Done (`anvil-setup/src/cores.rs`): on macOS, iOS and Windows, llama-server gets `--threads` with the fast cores' count unless `extra_args` sets one, and the phone app uses them too; llama.cpp already does this itself on Linux. Still to do: time it with a model partly on the processor (or with experts in the file). | S |
| **Split K/V cache types** (K in 8 bits, V in 4) | K is more sensitive than V. This needs a llama.cpp built with `GGML_CUDA_FA_ALL_QUANTS`; Anvil pins the release in `runtimes.json`, so check it there first. | S |
| **A "Tuning" panel** in Settings → Models (started) | Done: setup's models show their context, cache, batch and placement with the estimated memory and speed, and can be changed with a fit check. Still to do: choosing another quantization (that means a download), and the iPhone app. | M |
| **Re-tune on change** | When free memory, the GPU or the driver changes, offer to tune again instead of failing to load. Reuse `Assessment::plan` with the new numbers. | M |
| **Measure two candidates** instead of one | Today setup estimates speed and only measures the winner. For the top two settings, time a short reply (with `--cache-ram`, a reload is quick) and keep the faster one. | M |
| **Expert placement on discrete GPUs** (`--n-cpu-moe N`) | `--fit` already moves experts to RAM first. Compare its choice with an explicit N on a 8–12 GB card running a 30B MoE, and add the knob only if it's faster. | S |
| **Draft-model speculative decoding** | The same idea as MTP, for models without it: a 0.5–1.5B model from the same family drafts tokens. List entries would gain a `draft` like `mtp_file`. | M |
| **Laptop and phone profiles** (started) | On battery or when hot, prefer a smaller quantization or a shorter context. Phones need this (see below). Started: on battery, a laptop's models think as little as they allow (`anvil-setup/src/power.rs`, `thinking::think_least`), with a note in the status bar and a switch in Settings. Still to do: a smaller quantization or a shorter context on battery, which means a second setup profile and a reload. | M |
| **Long-context quality check** | Since contexts up to 128K are now offered, add an eval task that needs something from far back in the context, run it with a Q4 cache, and adjust `Kv::loss` from the result. | S |

## Mobile: iOS and Android

### What's different on a phone

- **No child processes on iOS.** Anvil starts `llama-server` as a separate program. iOS doesn't
  allow that, and Android discourages it. On phones, llama.cpp has to run as a library inside
  the app.
- **Memory.** Phones have 6–16 GB shared with the system. iOS stops an app that goes over its
  limit, which is around half the RAM unless the app has the
  `com.apple.developer.kernel.increased-memory-limit` entitlement. In practice that means
  1–4B models at Q4 with a 4–8K context and a Q8 or Q4 cache. The tuner already weighs all of
  these, with a phone budget (`Assessment::device`).
- **Heat and battery.** Sustained generation throttles a phone within a few minutes, so
  shorter replies and the laptop/phone profile above matter more here.
- **No shell or sandbox.** Developer mode's command execution and git sandbox can't run on a
  phone.

### Architecture (iOS local mode: started)

Done, in [ios/](../ios/README.md):

1. **The tuner without the desktop**: `anvil-setup` builds without its `desktop` feature as
   just the model list and the tuner. `Assessment::device` takes what the app measures, and
   the tuner counts only the memory iOS gives the app, keeps the context to 32K, skips the
   large batch, and recommends only models the app's llama.cpp can run.
2. **llama.cpp in the app** (`anvil-engine`, a second `Backend`): Metal on iOS, the KV cache
   kept between turns, JSON-schema grammars and tool calls.
3. **Native UI through [UniFFI](https://github.com/mozilla/uniffi-rs)** (`anvil-mobile`):
   SwiftUI on iOS. Choose a model, download it with its checksum checked, chat.
4. **CI**: removed for now, with the Windows and Mac checks; new ones are to come. It built the
   library, the bindings and the app on every push, and got a reply from a small model on the
   simulator.
5. **Thinking levels**: the engine runs the model's own chat template (Jinja, in MiniJinja,
   set up as Hugging Face runs it), so off/on and levels such as low/high reach the template
   as `enable_thinking` and `reasoning_effort`, as with llama-server. The chat offers the
   levels the template has.
6. **Background downloads**: a background `URLSession`, so a 2 GB model keeps downloading
   when you leave the app, and is checked when it arrives.
7. **The everyday assistant**: kept chats (search, share, rename, edit and resend), Markdown,
   instructions, web search, memory that asks before it remembers, attached files and PDFs.
8. **Developer mode**: projects (Files, iCloud Drive or Anvil's own folder), a file browser and
   editor, Ask and Agent with the desktop's agent, and a review of Agent's changes with undo by
   part, file or all. Commands can't run: iOS lets no app start programs.
9. **Remote mode** (`anvil-remote`): the phone uses Anvil on your computer over the local
   network or Tailscale: its bigger models, projects and Developer mode. Pair with a QR code;
   the chats run as the window's own, with the same approvals, answered on either device.

Next:

| Step | What | Size |
| --- | --- | --- |
| Run it on real iPhones | **Started**: *Measure* on the Models screen records memory and speed, and the tuner's phone overhead follows what it measured. Still to do: run it on 6, 8 and 12 GB phones and fold the shared results into the defaults; ship llama.cpp's Metal shaders built (a `.metallib`) to end the first-launch wait | S |
| Tools on the phone | Tool calls written the way each model's template expects, for the phone's own tools | S |
| Android | A Jetpack Compose app on the same `anvil-mobile` library (Vulkan or CPU) | L |
| Heat and battery | **Started**: when the phone is hot (iOS's `.serious` or `.critical`) or in Low Power Mode, replies are capped at 512 tokens (256 when very hot) and the model thinks as little as it allows, with a note above the message box (`anvil-mobile/src/easing.rs`). Still to do: a smaller model or a shorter context when hot, and laptops on battery | S |

## Features for everyday use

| Feature | Why | Size |
| --- | --- | --- |
| **Your documents** | Answers from your own files, and says which. This is the most-asked-for feature in local assistants. **Started**: folders you add in Settings are read into a SQLite index (`anvil-docs`: PDF, Word, PowerPoint, OpenDocument, web pages, Markdown, text) that stays up to date by itself. Anvil searches it with the words of each message and gives the model the passages that fit, with their file and page; the model can search again or read a whole document (`search_documents`, `read_document`). After that, a web search asks first. The iPhone app does the same with folders from Files and iCloud Drive, on the phone itself, and downloads the ones that are only in the cloud when you ask. Still to do: finding by meaning, with a small embedding model; mail exports and scans; opening the file from the answer; and Developer mode. | L |
| **Voice** | **Started**: talk instead of typing, and hear the answers. On the iPhone (`ios/Anvil/Voice.swift`) with iOS's own speech on the device, so no model is needed to start. On the desktop (`anvil-gui`'s `voice` and `app/voice.rs`) a small speech model writes down what you say in Anvil's own llama.cpp, so it needs no second engine such as whisper.cpp, and the system's voices read aloud; still to be tried on a real Windows PC and Mac. Both also hold a hands-free conversation: it sends when you stop talking, and listens again after the answer; on the iPhone, in its own chats and your computer's, that's to be tried on a real one. Still to do: interrupting by voice, which needs echo cancellation. Both can download a natural voice (`crates/anvil-voice`: Supertonic 3, on ONNX Runtime, which the desktop downloads with it), for English first; to be tried on real ones. Other languages come later: understanding which one you speak, and voices for those it doesn't have, such as Hebrew. | M |
| **Organization** | Your calendar, reminders and mail, in the apps you use: Anvil keeps no list of its own. **Started**: suggested tool servers (`anvil-agent`'s `plugins/catalog.json`) for Apple Calendar and Reminders on a Mac and CalDAV on any system, and signing in to any server on the web through your browser (`anvil-mcp`'s `sign_in`), with Google Calendar suggested once Anvil is registered with Google (`crates/anvil-mcp/sign-in/README.md`). Google Calendar works with a real account on a Mac; the other two are to be tried. Still to do: more apps in that list, first those you sign in to; the iPhone, where a server has to be on the web: signing in is built, to be tried with a real account; and a daily brief from them. | M |
| **Make plugins and bundles in the chat**, on the computer and the phone | Say what you want and the model makes it. **Started**: asked for a plugin, it writes one, shows you all of it, and adds it once you agree; then it adds the other parts one at a time (more skills, `/commands`, instructions for every message, the tools of a suggested server that needs no key), and it changes one you have, showing the lines that differ (`add_plugin`, `read_plugin`, `change_plugin`): in Agent and Auto, and in the everyday chat. Still to do: the same in Developer mode's Chat and Ask, which now can't; suggested servers that need a key or a folder, with a form for them in the chat; removing a part by asking; and sharing one as a file, from the phone to the computer and back. | M |
| **Learning mode** | A tutor persona, quizzes and spaced-repetition flashcards made from a chat or a document. | M |
| **Model manager** | **Started**: Settings → Models lists the downloaded models with their size, speed here (every reply's), extra files and the profile using each, deletes one or an unfinished download, and lists the models other apps keep. Done since: **Update** when the list has a newer version of a downloaded file, and "a better model is out" (clearly better, by the tuner's 15-point margin, and runs here now) with **Set it up…**, both from today's list when Settings opens (`first_run/news.rs`). | S |
| **Live meter** | **Done**: tokens/s, cache and context in the status bar, with VRAM (NVIDIA) or the model server's RAM. | S |
| **Search and export of chats**, and sync between your devices (end-to-end encrypted) once there's a phone app. | S / L |
| **Optional cloud fallback** | Off by default: with your own API key, send one hard question to a large model, clearly marked as leaving the computer. | M |

## Developer mode

| Feature | Why | Size |
| --- | --- | --- |
| **Diagnostics after every edit** from the language server (rust-analyzer, pyright, tsserver) | Small models fix errors well once they see them. **Done**: without a verify command of yours, a sandboxed task checks each edit with the project's own quick check (`cargo check` sharing the project's build, `go vet`, `ruff` for errors only). And where a language server is installed, it runs for the task and the edit's result has the file's errors with their lines (`anvil-agent/src/diagnostics.rs`; tried with pyright). Errors that only say a package isn't installed are left out: a sandbox has none. Still to do: try rust-analyzer and typescript-language-server on a computer, and a switch in the window's settings. | M |
| **Tab completion in the editor** (fill-in-the-middle) with a small coder model, loaded beside the main one when memory allows | It's the coding feature people use most. The router and the tuner already handle two models. | M |
| **Project rules file** read into every task in a project | **Done**: the project's `AGENTS.md` (or `AGENTS.override.md`) is read into every task. | S |
| **Git end to end**: a branch per task, a written commit message, and a PR through `gh` | The sandbox already uses git, so this is mostly glue. | S |
| **Semantic code search** beside the repo map | Embeddings for "where do we handle X" in large projects. Shares its index with "Your documents". | M |
| **Try N approaches** in parallel sandboxes (worktrees) and keep the one whose tests pass | It trades local compute for quality, which suits small models. | M |
| **Keep the project's prompt cached** (`--cache-reuse`, slot save and restore) | **Done** (to be tried on a computer): the repo map's first part is the same for every task (ranked by use; the task's own definitions follow it), it comes before anything else in the first message, and llama-server runs with `--cache-reuse 256`. The repo map and files at the start of every task are read once, not on every task. What a model has read is saved when it's closed and restored after its next load (`anvil-setup/src/prompt_cache.rs`): with a small model, 2,000 tokens became 10 to read again. Still to do: models with a draft part (MTP) or pictures. To check: gpt-oss, whose sliding window may mean a new task is read whole after a reload, and only a chat that goes on is quicker. | S |
| **"Explain or fix this"** from the terminal: an error in the terminal tab becomes a task in one click | S |
| **Containers for commands** (Docker or devcontainer) as a stricter sandbox, as an option | S |
| **Eval dashboard**: `anvil eval` results over time, per model and setting, in the window | It shows whether a new model or tuning change actually helped. | S |

## Suggested order

Revised 2026-12-24. Done since the first order: the live meter, the model manager's list and
delete, Measure on the iPhone, plugin servers that stay running, the project rules file
(`AGENTS.md`, read into every task), and pictures in chat on both apps (vision, with each
model's projector file).

1. **Finish the real-iPhone measurements**: run Measure on 6, 8 and 12 GB phones, fold the
   shared results into the phone defaults, and ship llama.cpp's Metal shaders built (`.metallib`)
   so the first launch doesn't wait.
2. **New checks on GitHub**: the old ones for Windows, Mac and iOS are removed, so for now nothing
   is tested on a push. `git log -- .github/workflows` has them.
3. **Remote mode's rough edges** (done, to be tried over Tailscale): the phone connects again
   when it changes network, finds the computer by its mDNS or Tailscale name (MagicDNS) when its
   address changes, and reviews a chat's changes: it applies the parts you keep, or discards
   everything.
4. **Tuning panel + threads on performance cores + heat and battery profiles**: make the
   tuning visible and keep a hot phone or a laptop on battery responsive. llama.cpp now runs
   on the fast cores only.
   A hot phone, or one in Low Power Mode, now replies shorter and thinks less.
   The panel is started on the desktop (Settings → Models → Tuning).
5. **The rest of the model manager** (done, to be tried on a computer): "update" when the
   list has a newer file, and "a better model for your computer is out".
6. **Developer mode quality** (started): a language server's diagnostics after edits (a
   quick check already runs) and keeping the project's prompt cached.
7. **Voice** (started on the iPhone and the desktop, hands-free too; to be tried on real ones),
   then **your documents** (started).
8. Android on the same mobile library; organization and learning on top of the mobile apps.
