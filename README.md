# Anvil

A desktop coding agent for AI models that run on your own computer. Rust core, egui desktop
app, with llama.cpp's `llama-server` or Ollama running the model.

- **Your project stays safe:** in a git project, Anvil works in a sandbox, a copy of it.
  You look at the changes, keep the ones you want and undo them later if you like.
- **It finds a model for your computer:** setup picks one from a list that's updated daily,
  sized to your memory and graphics card, then downloads, tunes and tests it.
- **The right model for each task:** one for everyday questions and one for coding, and Anvil
  chooses between them.
- **You decide how hard it thinks:** a slider with the levels each model really has.
- **It can look things up:** web search, off until you switch it on.
- **One window for the work:** chats you can rewind, attachments, a file editor, a terminal,
  and plugins with skills, commands, hooks and tools (MCP).

**Status:** a learning project, built and used on Windows. On macOS it builds, opens, sets up a model
and passes its tests on GitHub's Macs (Apple silicon), but nobody has worked with it there yet.
[LEARNING.md](LEARNING.md) has what we learned and decided.

## See it work

A real task on a small sample project, done by gpt-oss-20b on a PC with a 16 GB graphics card.
It took a little over a minute, loading the model included.

**1. Say what you want.** This program splits a bill between friends, but for $10.00 and three
people everyone pays $3.33, and a cent is lost.

![Anvil's start screen with the task typed in, and the modes Ask, Agent and Auto under it](docs/demo/1-ask.png)

**2. Anvil works, and asks before it runs a command.** On the left are its steps: it fixed the
code, added a test and ran the tests after each edit. One edit failed, and it tried again by
itself. On the right are its changes so far, in a sandbox.

![Anvil asks "Run this command?" with the buttons Allow once, Always allow and Deny](docs/demo/2-approve.png)

**3. You decide what to keep.** The shares are now $3.34, $3.33 and $3.33. Keep or reject each
change, then choose **Apply to my project**. Your own files stay as they were until then, and
**Undo apply** takes it back.

![The finished task: a summary on the left, the changed lines on the right, and Apply to my project](docs/demo/3-review.png)

**4. Read and edit the code yourself.** The **Files** tab has the project's files, with what
Anvil changed marked in green.

![The Files tab with the file tree, an outline and the changed file](docs/demo/4-files.png)

## Open the desktop app

On Windows, build with stable Rust, Visual Studio C++ Build Tools and the Windows SDK.
Run `.\scripts\build-windows.ps1 -DesktopShortcut` in PowerShell and open the Anvil shortcut.

On a Mac, install stable Rust and the Xcode Command Line Tools (`xcode-select --install`). Then run
this in Terminal, and drag **Anvil** to **Applications**:

```bash
bash scripts/build-macos.sh
open "dist/Anvil-$(uname -m).dmg"
```

It's built for the processor of the Mac running the script.

Keep your copy of this repository out of **Documents** and **Desktop** if iCloud syncs them, for
example in `~/Developer`. iCloud makes copies of files such as `main 2`, and inside `.git` one of
those stops `git fetch` with *bad object*.

Under **Project**, choose **Open a folder…** to work on your own files.
Anvil remembers your recent projects.

**Open from GitHub…** brings a repository's files into a folder of their own (`~/Anvil/<name>`),
with no git needed. When Anvil has changed them, **Send to GitHub…** puts the changes on a
new branch and opens a pull request for you to review and merge on GitHub. It uses the GitHub
plugin's token (Contents and Pull requests access). Without a token, only public repositories
open, and nothing can be sent back. The iPhone app has both, under Projects.

On an iPhone or iPad, Anvil runs a small model in the app itself, chosen for the device by
the same tuner. It's early: build it with Xcode as [ios/README.md](ios/README.md) says.

The phone can also use Anvil on your computer, with its bigger models, projects and
Developer mode. In **Settings → Your phone**, switch on **Use Anvil from your phone** and
choose **Show QR code…**. Scan the code with the iPhone's camera, or in the app under
**Your computer → Pair…**. The phone's chats run on the computer as its own: they're in the
window's list and use the same sandbox, and they ask the same approvals, which you can answer
on either device. Photos and files can go with a message; the computer keeps them in
`~/.anvil/remote/received` until you delete the chat. The phone reaches the computer on the same network, or anywhere over
[Tailscale](https://tailscale.com). The connection is HTTPS. Each phone checks the computer's
certificate (its fingerprint was in the QR code) and has a key of its own, which
**Forget** takes back. Anvil answers phones only while it's open. Hidden in the Dock is fine.
When the computer's address changes, the phone still finds it on the same network: Anvil
answers for a name of its own there (`anvil-<8 letters of its certificate>.local`, over mDNS),
and tells the phone its addresses each time they talk. Away from home the phone also knows the
computer by its Tailscale name (`macbook.tail1234.ts.net`), if MagicDNS is on there. A chat's
changes can be reviewed on the phone too: reject the parts you don't want and apply the rest, or
discard everything; the window then shows that chat.

## Set up a model

On a computer without a model, Anvil opens **Set up a local model** when it starts. It's
always under **Settings → Models**. Choose **General chat** or **Coding**, and setup:

1. **Looks at the computer**: RAM, the GPU's free memory and free disk space. A model
   that fits on the GPU needs little RAM, so both count.
2. **Looks for what's there**: models in the active configuration, its own folder, the
   llama.cpp and Hugging Face caches, Ollama and LM Studio, or a GGUF file you choose;
   and `llama-server` or `llama serve` in the configuration, on the PATH or from
   Homebrew. It checks that the server has the options Anvil uses.
3. **Recommends a model**: the one that's best for your purpose and still quick here. It
   says why: the model's score, who gave it, where it would run and about how fast. One you
   have already wins unless a download is clearly better. See
   [Where the recommendations come from](#where-the-recommendations-come-from).
4. **Tunes it**: every combination of context length (4K up to 128K, never longer than
   the model learned), cache precision (16, 8 or 4 bits) and prompt batch size, worked out from
   the model file, and keeps the one that's best for your purpose and fits beside the model.
   Past 32K and with a larger batch only when the model is all on the GPU; a 4-bit cache only
   when it buys a much longer context or a better model. If your configuration already has
   settings for the model, those are tried first. Without a GPU that works, it uses the CPU.
5. **Speeds it up**: if the model can guess several tokens ahead (multi-token prediction,
   MTP), setup times a reply with and without it and keeps the faster way. Some models have
   this built in. For others it's a small extra file, which setup downloads too.
6. **Tests it**: a question for General chat; for Coding, the model reads and fixes a
   temporary file with Anvil's own tools.

**Tuning → Adjust…** shows how setup runs its models: the context, the cache's precision
(16, 8 or 4 bits), the larger prompt batch and, on a Mac, a mixture's experts left in the
file. Beside them are where the model would run, about how fast, and the memory it would take
on this computer as it is now. A choice that doesn't fit says so and can't be saved; setup's
own choice is a click away. Saving rewrites setup's file and the model loads with it next.

Below it, **Downloaded models** lists what setup downloaded into its folder
(`~/.anvil/model-setup/models`): each model's size and parts, how fast it ran here, the profile
that uses it, and downloads that never finished. A model's projector (the file that lets it see
pictures) and its MTP file are in its line, which then says *sees pictures*. The trash button
deletes one, after asking, with those files unless another model uses them; a model a profile
uses can't be deleted until you set up another. **Elsewhere on this computer** lists the models
Ollama, LM Studio and Hugging Face keep, and the files your settings name, with **Show** to find
them: they're theirs to delete. The speed of each reply is kept
(`~/.anvil/model-setup/speeds.json`, the latest 100), and setup's estimates for this computer
learn from it. When Settings opens, Anvil looks at today's model list (once an hour at most). A
downloaded model whose file the list has in a newer version gets an **Update** button: the
new file downloads beside it and replaces it once it's whole and checked. If a model clearly
better than setup's is out for this computer, **A better model is out** names it, and **Set
it up…** opens setup with it chosen. While a model runs, the status bar shows its
speed, how much came from the cache and how full the context is, with the graphics card's
memory (NVIDIA) or, on a Mac and other computers, the RAM its llama-server holds.

On a laptop running on its battery, models think as little as they allow (`low`, or `off`
for a model with only on and off), since thinking is most of what a reply costs. The status
bar then says **On battery: thinking less**. **Settings → Models → Save battery** switches
it off.

This is its suggestion for coding on a PC with 32 GB of RAM, a 16 GB graphics card and no model
yet (the lines about the computer are cut off):

<img src="docs/demo/setup.png" width="420" alt="Setup recommends Qwen4 35B A3B, with its score, speed, context and download size">

Only a model that passes is saved, to `~/.anvil/model-setup/anvil.toml`. Run setup again
for the other purpose, and Anvil uses each for its own tasks. General chat adds a
**Chat** mode: plain conversation, where **Ask** reads your project. The models in your own
`anvil.toml` stay in the list beside the new one, which is called `local-chat` or
`local-coding`. Its server and limits are the ones it was tested with; how commands run and
what they may do comes from your file. With `--config`, Anvil uses that file and leaves
setup out.

A Mac where Ollama already has `gpt-oss:20b` doesn't need setup: Anvil uses it, with the
settings in `~/Library/Application Support/Anvil/anvil.toml`. They're yours to change, and
building a new version keeps them. First set the **context length** in the Ollama app's settings
to at least 32K: on many Macs Ollama chooses 4K, and then it drops part of what Anvil sends.

On a Windows PC that has never had it, llama.cpp needs Microsoft's
[Visual C++ Redistributable](https://aka.ms/vc14/vc_redist.x64.exe). Setup says so.

### Where the recommendations come from

A [GitHub job](.github/workflows/model-list.yml) makes a list of models every day, and
setup downloads it (about 230 KB) when you open it. Nothing about your computer is sent: Anvil
compares the list with your computer itself. Offline, it uses the last list it got, or the
one that came with Anvil.

- **How good a model is** comes from Arena, where people choose the
  better of two answers without knowing which model wrote them. Arena ranks few small
  models. For the others, the list uses the test results on their Hugging Face pages,
  marked down because most come from the model's own maker.
- **The files** come from Hugging Face, only from Unsloth, ggml-org and bartowski, and only
  for models of known labs with a license that allows reuse. Each has its size and SHA-256
  checksum. An interrupted download resumes, and nothing that fails its checksum is used.
- **Every version counts**: each compression those publishers offer, mixtures of experts (MoE),
  and the files for multi-token prediction (MTP). The job checks every day that it still finds
  each of them.
- **MoE models in less memory**: if a mixture of experts doesn't fit a Mac's memory whole, the
  experts stay in the file and the processor reads them from there. gemma 4 26B (10.6 GiB)
  ran on an M3 Pro with 8.8 GiB free, at 15 tokens/s.
- **llama.cpp** isn't in the list. Anvil itself names the one release it installs
  ([runtimes.json](crates/anvil-setup/src/first_run/runtimes.json)), so the list can't
  change which program runs.
- **What suits your computer** is worked out on your computer. Anvil tries every size of every
  model, from 8 bits to less than 2, with contexts from 128K down to 4K tokens and a cache in 16, 8
  or 4 bits, and keeps the combination
  that's best and still quick in the memory you have free. Models your computer could never
  hold aren't shown. If a better one would fit with other programs closed, setup says how much
  memory it lacks, and you can download it before you close them. On a Mac, **Free up memory…**
  lists your open apps, asks the ones you choose to quit, then tests the model. A model file of
  your own gets the same treatment, in the size it has.
- **The speed** is an estimate, from your RAM's measured speed and the size of your graphics
  card. The test then measures it.

Ranking data: [Arena leaderboard dataset](https://huggingface.co/datasets/lmarena-ai/leaderboard-dataset),
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), rescaled and combined with other
results by [build.py](scripts/model-list/build.py).

## Configuration

The example [anvil.toml](anvil.toml) configures manually installed models.
Each model has a **profile**
(`[profiles.<name>]`) with its backend, URL, context size and sampling settings. The
top-level `profile = "..."` picks the default; `--profile <name>` picks another for one run.
With a `[route]` section, `anvil run` and the window pick the model for each task: see
[Two models, one GPU](#two-models-one-gpu).

## Run the inference server

```powershell
.\scripts\start-llama-server.ps1
```

`-Profile <name>` starts another llama-server profile; `-DryRun` prints the command without
starting it. If PowerShell blocks scripts, run `scripts\start-llama-server.cmd` instead.
Stop the server with Ctrl+C. (Ollama profiles need the Ollama app running instead.)

`anvil run` and the window don't need this step when anvil.toml has a `[route]` section:
they start the server, or load the model in Ollama, themselves.

## Chat with the model

```powershell
cargo run -p anvil-cli -- chat "Explain Rust lifetimes in two sentences."
```

- Leave out the prompt for an interactive chat (`/clear` forgets, `/exit` quits).
- Ctrl+C stops an answer while it streams; the partial answer is kept.
- `--show-reasoning` also prints the model's thinking (dimmed).
- `--temperature`, `--top-p`, `--reasoning-effort`, `--max-tokens`, `--system` override the
  profile for one run.
- `anvil profiles` lists the profiles, and the thinking levels each model has
  (`--reasoning-effort` takes those); `-v` prints debug logs.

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
there to switch to. `keep_alive` keeps WSL running while a task runs commands: WSL shuts
down when nothing runs in it, and starting it again can take minutes.

## Run the agent

```powershell
cargo run -p anvil-cli -- run --project C:\path\to\a\project "make cargo test pass"
```

The agent writes a short plan, then takes one action per step: a tool call, `done`, or
`ask_user` (a question for you). Each tool result goes back to the model, errors included.
After every edit the `verify_command` runs (default `cargo check --quiet`), and `done` is
only accepted once it passes. Every step is printed; an edit always shows its diff.

In the window, a task in a sandbox checks its edits even without a verify command: Anvil
uses the project's own quick check, if its tool is installed. That's `cargo check` for a
`Cargo.toml` (with the project's build, so the sandbox doesn't build every dependency
again), `go vet` for a `go.mod`, and `ruff` for a Python project, kept to what breaks code
(syntax errors and names that don't exist), not style. If it can't run at all, the task
goes on unchecked and says so. Yours, or anvil.toml's, always comes first; `none` in
Settings → Verify command turns checking off.

Before any check, if the file's language server is installed (rust-analyzer, pyright or
basedpyright, typescript-language-server), the edit's result says the errors it finds in the
file, each with its line of code: a quicker and more precise signal than a whole build.
Errors that only say a package isn't installed (an import it can't find) are left out: a
sandbox has no `node_modules` or virtual environment, and the edit didn't cause them. The
server starts at the task's first edit of a file in its language and stops with the task;
rust-analyzer's own `cargo check` is off, so it doesn't wait on the verify command's.
`[agent] diagnostics = false` turns this off.

Each task's prompt starts the same: the system prompt, then the repo map's part that's ranked
by how widely each definition is used, which changes only when the files do. The definitions
the task's own words point to follow in a short "For this task" part. llama-server keeps the
shared start cached from one task to the next, so only what follows it is read again, and it
starts with `--cache-reuse 256` to reuse matching pieces after the first difference too.

That cache outlives the model being closed. When Anvil closes a llama-server model (to open
the other one, on Close model, or with the window), it first has llama-server write what it has
read to `~/.anvil/prompt-cache/`, and gives it back after the next load. There's one file per
profile, up to a few GB for a long chat with a large model, and none with less than 10 GB of
disk free. A file is only used with the same model file, settings and llama.cpp, and goes away
after 30 days unused. It holds the words of the last chat or task, so deleting a chat deletes
these files too. It isn't kept for a profile with a draft part (`mtp_tokens`), with `parallel`
above 1, or, in most versions of llama.cpp, for a model that sees pictures.
`[server] keep_prompt = false` turns it off.

A failed check doesn't go back to the model as raw output. Anvil picks out the problems
itself (rustc and `cargo test`, pytest and Python tracebacks, TypeScript's `tsc`, `go vet`
and Go's compiler, ruff, and the `file:line:col: error:` form of most compilers) and sends a short numbered list, each with
its file, line and line of code. Output it doesn't recognise goes back as its last 40
lines. When the check fails `max_fix_attempts` times in a row without fewer problems, the
agent stops and asks whether to let the model keep trying. To see what the model would
read, without a model:

```powershell
cargo run -p anvil-cli -- check --project C:\path\to\a\project "cargo test --quiet"
```

What may run without asking (`--approval`). The default is `[sandbox] approval` ("auto")
in a sandbox, and `[agent] approval` ("ask") without one:

| Mode | Asks before |
|------|-------------|
| `ask` | every edit and every command |
| `auto` | commands other than the verify command and `[agent] allowed_commands` (edits just run) |
| `full` ⚠ | nothing: the model can run any command in the project |

`--web` lets the model search the web: see [Web search](#web-search).

`allowed_commands` are prefixes: "cargo test" allows "cargo test -p x". A command line with
`;`, `&`, `|`, `$`, a backtick, a redirect or a line break in it always asks.

### Sandboxes and undo

In a git repository, `anvil run` doesn't touch your files. It works in a **sandbox**: a git
worktree of your repository in `[sandbox] dir`, on a branch of its own (`anvil/<id>`),
starting from your files as they are, uncommitted changes included. After every step that
changes files, Anvil saves a snapshot there. At the end it shows what changed and asks
whether to apply it to your project. Applying copies the changed files over, but only if
you haven't changed the same files meanwhile; otherwise nothing is written and the
sandbox is kept.

```powershell
cargo run -p anvil-cli -- sandbox list                 # this repository's sandboxes
cargo run -p anvil-cli -- sandbox diff <id>            # what one changed
cargo run -p anvil-cli -- sandbox apply <id>           # apply it later
cargo run -p anvil-cli -- sandbox undo <id> --steps 2  # drop its last 2 steps
cargo run -p anvil-cli -- sandbox discard <id>         # throw it away
cargo run -p anvil-cli -- undo                         # take back the last apply
```

`anvil run --then apply|keep|discard` decides without asking; `--no-sandbox` works in the
project directly. Commands still run on your computer: a sandbox protects your project's
files, not the machine. Files git ignores (`.env`, `node_modules`, `.venv`) aren't in the
sandbox.

It stops and asks you after `max_steps` steps, and gives up when the model repeats the
same call or can't produce a usable reply. Ctrl+C stops it. Other flags: `--verify
"<command>"` (`""` for none), `--max-steps`, `--map-tokens` (`0` turns the repo map off),
`--show-reasoning`, `--show-results`. The limits are in the `[agent]` section of
[anvil.toml](anvil.toml).

### Two models, one GPU

```toml
[route]
everyday = "gpt-oss-20b"
coding = "qwen4"
```

The GPU holds one model at a time, so Anvil picks one **per task**, before it starts, and
never switches halfway. A switch means closing one model and loading the other, which here
takes about half a minute and reads up to 36 GB from the drive, so Anvil avoids it when the
open model will do:

| What's open | A task that may edit | A read-only task |
|-------------|----------------------|------------------|
| the coding model | stays on it | stays on it |
| the everyday model | the everyday model sorts the task first (about a second): coding switches, everyday stays | stays on it |
| nothing | loads the coding model | loads the everyday model |

Every choice, close and load is printed (or shown in the window's thread), with the reason.
Anvil asks before it closes a model, because Codex or Claude Code may be using it.
During automatic switching the window can close its own llama-server directly.
For an external server Anvil checks the executable, explicit `--host` and `--port`, process
ID and start time. If it cannot identify one matching instance, close it manually.
If you decline a switch or the initial RAM check fails, Auto can use an already-ready
profile. A manual selection reports the problem so you can decide what to do.
If Auto's choice was deleted from this computer, the other model does the task, and Anvil
says so.

```powershell
cargo run -p anvil-cli -- run --route coding "..."     # you choose: everyday or coding
cargo run -p anvil-cli -- run --profile qwen4 "..."    # or any profile by name
cargo run -p anvil-cli -- run --close-models "..."     # close other models without asking
cargo run -p anvil-cli -- model                        # what's open, and the free RAM
cargo run -p anvil-cli -- model load gpt-oss-20b       # load one now
cargo run -p anvil-cli -- model close                  # close it, free its memory
```

Anvil checks `min_free_ram_gb` (in GiB) before anything is
closed and again after a switch frees memory. If the second check fails, the load stops.
`load_timeout_secs` stops a load that isn't ready in time (60 s if left out); it
isn't tried again by itself. A model stays loaded after `anvil run` ends, so the next task
starts at once: close it when you're done. (The window stops a llama-server it started when
you close the window.) Without a `[route]` section, every task uses `profile`, and starting
its server is up to you.

With gpt-oss open, run `anvil probe --sort --strategy schema --repeat 1` to score the 16 routing examples.

### What the model starts with

Every run's prompt starts the same way, and stays within `[context] budget_tokens`:

1. **The system prompt:** the role, the rules, the shell.
2. **The repo map**, at the start of the first message. It lists the project's packages
   (from `Cargo.toml`, `package.json`, `pyproject.toml`) and its definitions, with
   signatures and line numbers, best first for the task. Rust, Python, JavaScript and
   TypeScript are parsed with tree-sitter. It takes at most `repo_map_tokens`.
3. **Pinned files**, then the task. Write `@path` in the task (`"fix the bug in
   @src/parse.rs"`) and the file goes into the prompt up front.
4. **The steps so far.** When they'd go over the budget, old tool results become one line
   each, then the oldest steps are folded into a short "Earlier steps" list. The last two
   steps stay whole if they fit; in a small context they're shortened and folded too,
   rather than send a prompt the model can't read. The reply's JSON schema, sent with
   every step, counts against the budget too.

Token counts come from llama-server itself (`/tokenize`); with Ollama they're estimates.
To see the map a task would get:

```powershell
cargo run -p anvil-cli -- map --project C:\path\to\a\project "fix the config parser"
```

## The window

```powershell
cargo run -p anvil-gui -- --demo     # a scripted run with fake events: no model needed
cargo run -p anvil-gui               # the real thing, on the current folder
```

### Everyday assistant, or Developer mode

**Developer mode**, a switch in Settings, decides what the window shows:

- **Off**, Anvil is an everyday assistant. Chats need no project folder: they work in Anvil's
  own folder (`~/.anvil/model-setup/workspace`, where a first start outside a project puts you
  too). There's no mode to pick, and no plan or steps to read: it answers in plain words, shown
  as they arrive, with the everyday model. Before it answers it may use a tool or two: web
  search, if the globe is on, and the tools of the plugins you turned on. Each asks you first,
  unless you said to always allow it. It has none of the coding agent's tools (files and
  commands), and says so when you ask for work on code. There's no sandbox, side panel, file
  browser or terminal, and Settings shows only what everyone needs. Plugins have one switch
  each, **Use it**; tool servers come from the suggested list and the MCP Registry.
- **On**, everything below is there: projects, the modes, the sandbox and its changes, files,
  the terminal, the agent's settings, and pasting a tool server's settings. **No project** in the
  project list goes back to Anvil's own folder.

**About you.** Without Developer mode, the assistant has a memory: one Markdown file,
`~/.anvil/memory.md`. It reads the file in every chat (its first 4,000 characters), and when you
tell it something worth keeping, it asks to **Remember** one short fact, added as a line of its
own. It won't keep a password or a long number such as a card's. Settings shows all of it under
**About you**: write there what Anvil should know, change or remove any line, or switch
**Memory** off, and it neither reads nor adds to it.

**Your documents.** Add folders in Settings, under **Your documents**, and ask: *How much notice
do I have to give to move out?* Anvil reads what's in them (PDF, Word, PowerPoint, OpenDocument,
web pages, Markdown and text), searches it with the words of each message, and hands the model
the passages that fit. The step above the answer names the files, and opens to show the
passages. The model can search again with other words, or read a whole document.

- It all stays on your computer. The index, `~/.anvil/documents.sqlite`, holds a copy of the
  text; it follows your files as they change, and removing a folder removes its text.
- Once the model has read some of your documents, a web search asks first, and shows you the
  words it would send.
- It finds words, not meanings: *bike* doesn't find *bicycle* by itself. A scanned PDF has no
  text to find, and files over 50 MB or with a password can't be read: Settings lists those.
  Files that are only in iCloud are read once they're downloaded: Settings says how many.
- It's for the everyday assistant, also from your phone in remote mode. Developer mode has the
  project's own files instead.
- The iPhone app has it too, without your computer: folders from Files or iCloud Drive, with an
  index of its own on the phone.

It's off for someone new, and on for anyone who used Anvil before there was a switch, who
starts it with a folder (`anvil-gui path/to/project`), or who sets up a model for coding.
Switching keeps everything: chats from projects wait in the list until Developer mode is on
again.

Type what you want done and press Enter. Under the text you pick
the mode (**Chat** only talks and saves flashcards, and offers to switch when you want something
else done; **Ask**
only reads, **Agent** edits and asks before commands, **Auto** runs the allowed commands too). In
**Auto**, a message that needs no tools (a translation, a question, what a plugin's skill is for)
is answered in words, as in Chat: the model is asked first, in a short question without thinking.
When the agent finishes a task, it writes its reply to you in full, after its steps. The model
picker defaults to **Auto model** with routing enabled.
Choose any profile to override it, or set the everyday and coding profiles in Settings.
See [Two models, one GPU](#two-models-one-gpu). `@` suggests files to pin; Tab takes the first one.

- **Thinking** is the dial next to the model picker. Its slider has the levels that model
  offers, and Anvil remembers your choice for each model. With Auto you get a slider for both
  models. More thinking is slower, and gets more room per reply. See
  [How hard a model thinks](#how-hard-a-model-thinks).
- **The globe** switches [web search](#web-search) on or off.

- **Chats** keeps the selected conversation and its pending sandbox when you stop and
  send a follow-up. Use **New chat** to start over. After a run, use the pencil or
  restore button below a message to rewind the chat and pending sandbox to just before
  that message. Applied and direct project edits stay in place. What you type and don't
  send stays with its chat (and New chat keeps its own). The trash button on a chat, or
  **Delete this chat** in the palette, deletes it, and its sandbox's unapplied changes.
- **Flashcards** sits above Plugins, with how many there are to do today. Ask for some in a
  chat ("Make 5 flashcards with Japanese food words"), in Chat, Agent, Auto or without Developer
  mode: you see the cards before they're saved. A small model gets a word wrong now and then, so
  check them; click a card in its deck to correct or delete it. **Review** shows the word, and
  **Reading** how it's read. Space turns the card, and 1 to 4 say how well you knew it: Again,
  Hard, Good or Easy, each with when the card comes back. Anvil works that out, never the model.
  A deck gives you 10 new cards a day, or as many as you choose. They're in
  `~/.anvil/flashcards.json`, on this computer only: the iPhone app has its own, and cards your
  phone asks for in remote mode are saved here. Removing a plugin leaves them; only **Delete
  this deck** deletes them all.
- **Plugins** sits above Settings. Use **Add plugin** to review a folder or Git repository,
  or create a starter skill. Or ask for one in the chat, in Agent or Auto: the model writes
  the skill, you see all of it, and it's added and switched on for the project if you agree.
  It asks every time. Ask for more and it makes a bundle, one part at a time: more skills, a
  `/command`, instructions for every message, or the tools of a suggested server that needs
  no key or folder. It can change a plugin you have too ("make the quiz shorter"): you see
  the lines that change first. It never writes hooks or scripts, and it can't remove
  anything. The plug button in the composer switches plugins on for the current project.
  Chat follows their skills too; their tools, commands and hooks need Ask, Agent or Auto.
  Type `/` to see available commands and skills. A hook asks in chat before its first run
  and again if its approved code changes. Use **Read script** to inspect it before deciding.
  A plugin can also bring tools: see [Tools from plugins](#tools-from-plugins-mcp).
- **The side panel** on the right has a tab for each tool: Changes, Files, Terminal and
  Setup. The button at the top right (or Ctrl+B) opens and closes it, also in a new chat.
  While it's closed, that button shows what waits for you, such as `+7 −1`. Drag its edge
  to resize it. In a small window it takes the chat's place.
- **Changes** holds the edited files and their diff, unified or split. Keep or reject each
  hunk or a whole file, then **Apply to my project** (and Undo apply), or Discard.
- **Files** shows the project as a tree: folders open in place, `M` and `A` mark what the
  chat changed, and what git ignores is dimmed. Open files get tabs, colored code, line
  numbers and an outline (functions and types, or a document's headings). The chip above
  the tree says whose files these are: your project's, or this chat's sandbox.
- **Your own edits:** type in an open file and save it with Ctrl+S. In a sandbox your edit
  is saved as its own snapshot, so Changes can mark the files you edited (a pencil), and
  it reaches your project when you apply. In the project itself it's saved there directly.
  Files are read-only while Anvil works in them. If a file changes on disk under your
  unsaved edits, you choose which one to keep. Sending, applying, closing a tab and
  closing the window ask about unsaved edits first, and Anvil is told which files you
  edited since its last turn.
- **Attachments:** use **Attach** in Files, the plus button, or drag files into Anvil. Text
  and code attachments share a 24 KB limit. The combined upload limit is 16 MiB per message.
- **Pictures:** PNG, JPEG and WebP images need a model that sees. Setup's list marks those
  (*Sees pictures*) and downloads the file that lets them see (their projector, `mmproj`)
  with them; llama-server gets it as `--mmproj`. A task with pictures goes to whichever of
  your two models sees them. A model you set up before this needs setting up again to see.
- **Terminal** opens a local shell and lets you add its visible output to a draft.
  **Agent commands** shows commands run through the configured agent shell.
- **Setup** lists what Anvil reads in the project, opens it in the same editor, and adds
  skills. A dimmed file isn't there yet: open it, edit, and save. Anvil reads
  `AGENTS.md` or `AGENTS.override.md`, `.agents/skills/<name>/SKILL.md` (use `$name`),
  literal `prefix_rule` entries in `.codex/rules/*.rules`, and command hooks in
  `.codex/hooks.json` or `.codex/config.toml`. In writable modes it asks before running
  hooks for SessionStart, UserPromptSubmit, PreToolUse, PostToolUse and Stop.
- **Middle:** the run. Your message, the plan, then what the agent did as one list: each row
  is a tool call that opens to show its output (a failed one opens by itself). A card
  stands out when it needs you: allow a command once or always, answer a question, keep
  going past the step limit.
- **Helpers:** in a project, Anvil can hand a job to a helper with the `delegate` tool. A
  helper is another agent on the same model and folder. It starts with an empty context,
  works on its own and reports back in a few lines, so the main run keeps only what it
  found. The general helper is always there and needs no setup. It's read-only, takes at
  most 12 steps and can't hand jobs on itself. Its card lists its steps as they happen,
  then its report. Anything it needs from you, like allowing an edit, asks you the same
  way the agent would. To add your own named helpers, put a Markdown file in
  `.agents/agents/`, either in the project or in your home folder. The project's file
  wins over yours when they have the same name:

  ```markdown
  ---
  name: reviewer
  description: Reviews a change for bugs and missing tests. Use after an edit.
  edits: false
  steps: 12
  ---
  You review code changes. Read the changed files and the code that calls them.
  Report real bugs first, then missing tests.
  ```

  The agent sees each helper's name and description and picks one by name. Only
  `description` is required. The name defaults to the file's name, `edits: true` lets
  that helper change files (when the mode allows it), and `steps` sets its limit.
  This repository has one to copy: `.agents/agents/reviewer.md`, a read-only code
  reviewer.
- **Bottom:** the open model, load and close controls, tokens per second, the
  prompt-cache hit rate, the context budget and the GPU's memory.

| Keys | |
|---|---|
| Enter or Ctrl+Enter | Send |
| Shift+Enter | Insert a new line |
| Ctrl+N | New chat |
| Ctrl+B | Show or hide the side panel |
| Ctrl+P | Go to a file by name |
| Ctrl+S | Save the open file |
| Ctrl+K | Every command, by name |
| Tab, Shift+Tab | In a file: indent the line or the selected lines, or take that back |
| Esc | Close what's open or leave the file, else stop the agent |

Settings (at the bottom left) has the theme (dark, light or the system's), the steps before
it asks, the verify command, the sandbox, the web search service, and the commands and
plugin tools that never ask.

### How hard a model thinks

Models differ: gpt-oss has low, medium and high and can't stop thinking, Gemma 4 has only on
and off, and Qwen4 in Ollama goes from off to max. Anvil asks Ollama what a model offers, or
reads it from the model file's chat template, so the slider never shows a level that does
nothing. A model that always thinks the same way has no slider.

Until you choose, a model gets `reasoning_effort` from its profile in anvil.toml, or else its
own default. A level you choose counts for the whole task, also where the profile has
`plan_reasoning_effort` or `fix_reasoning_effort`. Thinking counts as part of a reply, so a
higher level than the profile's raises `reply_max_tokens` for that task: two, four or eight
times, as far as the model's context allows.

### Voice

Click the microphone by your message and talk: your words appear in the box, after what's
already there. Click it again when you're done, or just send. Your last words go with it. It
switches off by itself after 10 seconds of silence, and typing ends it too.

- **All of it stays on this computer.** Your words are written down by a small model,
  Qwen3-ASR 0.6B, in Anvil's own llama.cpp. Anvil asks to download it the first time you talk
  (0.9 GB). It takes about 2 GB of memory while you talk, and lets go of most of that after
  five minutes without a word.
- On a Mac with Apple silicon it runs on the GPU. Elsewhere it runs on the processor, so the
  graphics card's memory stays free for your model. If the processor is too slow to keep up,
  words appear a phrase at a time.
- **The answer to a message you spoke is read aloud** as it's written, without its code. The
  speaker under an answer reads any answer. **Settings → Voice** makes it always or never, and
  deletes the model.
- **For a voice that sounds like a person**, choose **Settings → Voice → Get it…** (0.4 GB, once).
  There are ten, five women and five men: pick one and you hear it. They come from
  [Supertonic 3](https://huggingface.co/Supertone/supertonic-3), and the sound is made on this
  computer, on its processor, with about 0.5 GB of memory that's free again 90 seconds after the
  last word. So far it was tried in English. Until you get it, and for a language
  it can't speak, Anvil uses the voices that come with Windows or macOS.
- Esc stops listening and reading.

**To talk hands-free**, click the orange button with the sound waves, which is there while the
box is empty. Anvil sends what you said when you stop talking, reads the answer aloud, and
listens again. A line above the box says whose turn it is.

- It waits a second and a half after a sentence, and longer after one that sounds unfinished.
- It knows you're listening, so it answers in a few spoken sentences. Ask for more if you
  want more.
- **Interrupt** (or Enter) cuts an answer short, so you can talk. It doesn't listen while it
  speaks: from loudspeakers, it would hear itself.
- When it needs a click, to run a command for example, it says so. A yes takes your hand, not
  your voice.
- It ends with **End** or Esc, when you say "goodbye" or "stop" and nothing else, when you
  type, or after 30 seconds without a word.

The first time, macOS asks whether Anvil may use the microphone. On Windows it's allowed
unless you switched it off under **Settings → Privacy & security → Microphone**.

### Web search

Click the globe, or use `anvil run --web`. The model then decides itself when to search and
which pages to read. This is the one part of Anvil that sends something about your work to
someone else, so it's off until you switch it on:

- Its search words and the addresses it opens go to [Exa](https://exa.ai) or
  [Parallel](https://parallel.ai), whichever you pick in Settings (`--web=parallel`). Anvil
  itself doesn't visit the pages. The model is told to leave your code and names out of its
  searches, but a model can get that wrong.
- Both work without an account, up to a limit. For more, put your own key in Settings, or in
  `EXA_API_KEY` or `PARALLEL_API_KEY`. Settings keeps it as plain text.
- The model may open addresses it has seen: in your message or in what it read. One it made up
  asks you first, because it could carry something out of your project. So does any search after
  the assistant has read your documents.

### Tools from plugins (MCP)

Programs can offer tools to a model through the Model Context Protocol: look up an issue, ask
a database, control a browser. On the Plugins page, **Connect a tool server** takes what such
a program's page tells you to paste: a JSON block, a command (`npx -y some-server`), an
address, or a `claude mcp add` line. A plugin with an `.mcp.json` brings its own.

Keys in what you paste don't go into the plugin's files. Anvil takes out the values of
environment variables, headers, options (`--api-key abc`, `--token=abc`) and an address's
query (`?api_key=abc`) whose names say they're secret: KEY, TOKEN, SECRET, PASSWORD, AUTH and
the like, not a key's file or folder. Each becomes a place, `${BRAVE_API_KEY}`, and its value
goes to the system's key store; for `Authorization: Bearer abc` only the token does. A place you
wrote yourself stays, filled from your environment. One pasted server then goes through the same
steps as a suggested one (**Next**): whether its program is on this computer, its keys (filled
in, so you can check them), **Try it** with its tools' switches, and where it's on. Several in
one paste are added together.

**Suggested tool servers**, further down the Plugins page, are a short list that comes with
Anvil: Apple Calendar and Reminders (on a Mac), online calendars (CalDAV), Time, Context7,
DeepWiki, files outside the project, Memory, GitHub and Brave Search. **Set up** walks through
one:

1. What it needs: Anvil looks for `npx` (Node.js) or `uvx` (uv). If it's missing, you get the
   command that installs it on your system, and **Check again**.
2. Its key, if it has one, with a link to where you get it. Keys go to the system's key store
   (the Keychain on a Mac, Credential Manager on Windows, the Secret Service on Linux). The
   plugin's `.mcp.json` only names them, like `${GITHUB_TOKEN}`. Removing the plugin deletes
   them. A rebuilt Anvil may make macOS ask once whether it may read them.
3. Folders, for a server that works in folders you choose.
4. **Try it** starts it once and lists its tools, each with a switch. Switch off the ones you
   don't need: the line under them says what the tools on would take with it.
5. On in this project only, or in every project, and whether it keeps running between
   messages. **Add** counts as your yes to start it.

Then **Try it in a chat** puts a question for it in the message box. Any plugin can be on in
every project: **In every project** on its page.

**Your calendar and reminders.** Anvil has no list of its own: it works in the apps you use.
Once one of these is set up, say *Remind me to call the bank tomorrow at 10* or *Put lunch with
Ana in my calendar for Friday at 12:30*. You see what it's about to add, and say yes.

- **Apple Calendar and Reminders**, on a Mac: the Calendar and Reminders apps, with every
  account you have in them, Google's too. macOS asks once whether Anvil may use them. If it
  doesn't ask, look in **System Settings**, **Privacy & Security**, under **Calendars** and
  **Reminders**.
- **Online calendar (CalDAV)**, on any system: iCloud, Nextcloud, Fastmail and others, with an
  app password. iCloud's reminders and Google Calendar don't work this way.
- **Google Calendar**, on any system, in a build that Google knows: you sign in with your Google
  account (see below).

Another app is the same steps: search the MCP Registry for it, or paste what its page says. To
suggest one to everyone, add a block to `crates/anvil-agent/src/plugins/catalog.json`.

**Services you sign in to.** Many services have a tool server on the web that works with your
account there. Paste its address under **Connect a tool server**, or find it in the MCP
Registry. When you press **Try it** and it wants you to sign in, **Sign in with your browser**
opens the service's own page. Say yes there, and Anvil goes on by itself.

- Anvil doesn't see your password. It gets a token, which goes to the system's key store, not
  the plugin's files, and only ever to the address you signed in to. It's renewed by itself for
  as long as the service allows; after that, the chat says you have to sign in again.
- **Sign out** on the plugin's page deletes it, and so does removing the plugin. The service may
  still list Anvil among the apps you allowed: you can take it off there.
- Some services only take apps that are registered with them. For Google Calendar, a build can
  have Anvil's own registration: then **Google Calendar** is among the suggested servers, and
  you only sign in. How to register it is in `crates/anvil-mcp/sign-in/README.md`.
- For the others, Anvil shows the address to give them and asks for the client ID, and the
  secret if there is one, that you get in the service's settings for developers.

**More from the MCP Registry.** Below the suggested ones, the Plugins page can search the
[MCP Registry](https://registry.modelcontextprotocol.io), a public list of thousands of tool
servers. Type what you're looking for in **Search plugins** and press **Search the MCP Registry
for "…"**: only then is that text sent, and nothing else. A server it finds is set up with the
same steps as a suggested one, from what its entry says:

- How it starts: an address on the web if it has one (nothing to install), else a package npx
  (npm) or uvx (PyPI) runs, at the version the registry lists. Servers that only run in Docker,
  need .NET, come as a bundle or connect over SSE are counted but not shown: Anvil can't set
  them up yet.
- Its keys: the environment variables, headers and arguments it needs from you. Secret ones
  are hidden as you type; all go to the system's key store.
- Folders, if it asks for a directory to work in.
- Who published it. The registry only checks that the first part of a name is theirs
  (`io.github.brave` is github.com/brave, `ai.smithery` is smithery.ai), so anyone can add a
  server. Anvil says so, and links to its page, before you add one.

The registry's search only looks at names, so a search for "github" also finds everything a
GitHub account published; Anvil leaves those out unless the rest is about GitHub. Results come
in the registry's order, by name: **More results** reads on.

**Fitting the model you use.** Every tool that's on goes into every message, and a small model
picks the wrong tool more often when it has many. So Anvil measures tools against the model a
task would use now:

- The top of the Plugins page shows how many tools are on here and about how much of the
  model's room for tools (a quarter of its budget) they take. A server that wasn't tried yet
  isn't counted until you press **Try it** on its plugin's page.
- How many tools a model handles well is guessed from the size in its name: about 10 under
  15B ("Qwen3.5-9B"), about 25 under 40B, and no limit above that or when the name gives no
  size, as with models in the cloud. A mixture of experts ("30B-A3B") counts as in between.
  Past that, the page warns you; it doesn't stop you.
- Each suggested server gets a badge: **Fits this model**, **Fits with fewer tools on**, or
  **Too many for this model**, from its page's tool count and a rough guess of their size.
- In Auto, the short "words or tools?" question before a message is told what the tools that
  are on do (from the last **Try it**), not only the servers' names, so a question one of them
  is for goes to the agent.
- A plugin's page has a switch for each of its servers' tools, once it was tried. A tool
  that's off isn't given to the model. The switches are kept in Anvil's record of the plugin
  (`~/.anvil/plugins/<name>.json`), not its files, so they need no new yes, and an update
  keeps them.

- Anvil shows the command or address before it starts anything, and asks again if it changes.
  **Try it** starts it once and lists its tools.
- A tool server runs on your computer with your rights, outside the sandbox. It starts with
  each task that uses it, in that task's folder (a chat's sandbox, or the project), and stops
  when the task ends.
- **Keep running between messages**, a switch on the server's card (and in the setup steps),
  keeps one up instead: the next message doesn't wait for it, and it keeps what it had open,
  like a page in a browser or a connection to a database. It takes memory while it waits, so
  it's off until you switch it on, one server at a time. The next task in the same folder asks
  it which tools it has now and goes on; one that stopped is started again. It's closed after
  15 minutes without a task, when you switch it or its plugin off, block, update or remove it,
  before its chat's sandbox is applied or discarded, and when you quit Anvil.
- Every call to such a tool asks, with everything it's about to send. **Always allow** remembers
  that one tool. In Ask mode the model only gets tools that say they change nothing.
- Tool descriptions take up the model's context. They get at most a quarter of the budget;
  what doesn't fit is left out, and the chat says so.

Not there yet: signing in to a server on the iPhone, and plugins in `anvil run`.

The window brings its own fonts, [Inter](https://rsms.me/inter/) and
[JetBrains Mono](https://www.jetbrains.com/lp/mono/), both under the SIL Open Font License
(the licences are in `crates/anvil-gui/fonts/`).

## Measure it: evals

`evals/tasks/` holds 12 small coding tasks (fix a bug, rename a function, add a parameter,
implement from a doc comment, answer a question about the code, two in Python). `anvil
eval` runs each one with the real model in a fresh copy, judges the result with the task's
check and hidden tests, and saves the success rate, steps, tokens and time to
`evals/results/`. Every change to Anvil is judged by these numbers.

```powershell
cargo run -p anvil-cli -- eval --self-test                 # no model: are the tasks sound?
cargo run -p anvil-cli -- eval --runs 2 --label my-change  # all tasks, twice each
cargo run -p anvil-cli -- eval --baseline evals\results\<earlier>.json
```

Each summary also says how much of what the server could have kept in its KV cache it did
reuse (98% when caching works), and how fast the model generates. `--plan-effort` and
`--fix-effort` try the router: another reasoning effort for the plan and for fixing a
failed check.

See [evals/README.md](evals/README.md) for the task format.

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

`cargo test -p anvil-tools -- --ignored` also runs the test that needs WSL, and
`cargo test -p anvil-gui -- --ignored --test-threads=1` runs a real task through the window
(it needs llama-server). Set `ANVIL_SCREENSHOTS` to a folder to save pictures of the
window's tests, and add `-- --test-threads=1`: drawing several at once on the GPU sometimes
crashes.

## Layout

```
anvil.toml             all configuration: server, budgets, one profile per model
crates/anvil-config    reads and checks anvil.toml
crates/anvil-llm       streaming chat client for OpenAI-compatible servers, structured replies
crates/anvil-tools     the agent's five tools: the calls and their schema, and what each one does
crates/anvil-context   the repo map (tree-sitter), token counts, the history kept within budget
crates/anvil-sandbox   a git worktree per task: snapshots, undo, applying the result back
crates/anvil-eval      eval tasks and reports: load, prepare, judge, summarise, compare
crates/anvil-cards     your flashcards: kept on this device, and when each comes back
crates/anvil-docs      your documents: reads the folders you chose, and finds the passages that fit
crates/anvil-mcp       tools from outside: tool servers (MCP) and web search
crates/anvil-voice     a natural voice: text into sound, on the device
crates/anvil-setup     anvil.toml to settings, what each model offers, and which model a task gets (opens and closes models); for both binaries
crates/anvil-agent     the agent loop: plan, act, verify (with condensed errors), as a stream of events
crates/anvil-cli       the `anvil` command: run, map, check, sandbox, undo, eval, chat, act, probe, profiles, model
crates/anvil-gui       the `anvil-gui` window (egui): chats, review and apply, files and editor
crates/anvil-remote    remote mode: the computer's HTTPS server for phones, pairing, and the phone's client
.cargo/                Cargo settings (short build-output path, see LEARNING.md decision 8)
scripts/               start the server, smoke test, make the model list
evals/                 the eval tasks, and the results of each `anvil eval`
exercises/             small learning programs, one per milestone
LEARNING.md            concepts, decisions and numbers, one entry per milestone
```

