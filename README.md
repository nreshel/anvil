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

Under **Project**, choose **Open a folder…** to work on your own files.
Anvil remembers your recent projects.

## Set up a model

On a computer without a model, Anvil opens **Set up Anvil** when it starts. It's always
under **Settings → Models**. Without Developer mode it speaks plainly: it asks what you want
help with (**Everyday things** or **Code**), recommends a model with its download size and
how quickly it replies, and has **Download and set up**. **Show details** shows what follows:
the computer, the scores, the files and the settings. Once a model passes, **Anvil is ready**
offers a few ideas to start with; one puts its words in the message box.

In Developer mode it's **Set up a local model**, with the details. Choose **General chat** or
**Coding**, and setup:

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
4. **Tunes it**: the longest context (up to 32K tokens) whose memory fits beside the
   model, worked out from the model file. If your configuration already has settings for
   the model, those are tried first. Without a GPU that works, it uses the CPU.
5. **Speeds it up**: if the model can guess several tokens ahead (multi-token prediction,
   MTP), setup times a reply with and without it and keeps the faster way. Some models have
   this built in. For others it's a small extra file, which setup downloads too.
6. **Tests it**: a question for General chat; for Coding, the model reads and fixes a
   temporary file with Anvil's own tools.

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
  model, from 8 bits to less than 2, with contexts from 32K down to 4K tokens, and keeps the combination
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

A failed check doesn't go back to the model as raw output. Anvil picks out the problems
itself (rustc and `cargo test`, pytest and Python tracebacks, TypeScript's `tsc`, and the
`file:line:col: error:` form of most compilers) and sends a short numbered list, each with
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
   steps always stay whole.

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

**Developer mode** decides what the window shows. Turn it on or off with its toggle at the top
of the sidebar, with ⌘K, or in Settings:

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

**Notes and lists.** Without Developer mode, Anvil keeps your notes and lists: one Markdown file
each, in `~/.anvil/notes/`. A list is a note with lines like `- [ ] Milk`. In a chat, the
assistant can add items to a list (making it if needed), tick items off, add to a note, and read
them, without asking first: they're yours, and it never rewrites or deletes anything. **Notes**,
in the sidebar, shows them all: tick items off, change any note, make a new one, or delete one,
which moves it to `notes/.deleted/`.

**Reminders.** Ask "Remind me to call mum tomorrow at 9", and the assistant sets one, kept in
`~/.anvil/reminders.json`. When it's due, it pops up over the window (with **Done** and **In 10
minutes**) and the Dock icon bounces. On a Mac, macOS gets each reminder ahead of time too, so its
notification shows even with Anvil closed; macOS asks once whether Anvil may show notifications.
The Notes page lists the reminders still to come, and deletes one.

**Your files.** Ask "What's my rent, from my lease?", and the assistant looks for the file in your
Desktop, Documents and Downloads folders: by name, and on a Mac also by the words in it
(Spotlight). Finding lists names only, so it doesn't ask. Reading one always asks first (**Read
this file?**), and Anvil never reads hidden files or folders, like `~/.ssh`. It reads text, PDFs,
Word, RTF and web pages; on a Mac, PDFs with PDFKit and the others with `textutil`, both part of
macOS (elsewhere, text only for now). A PDF or Word file you attach or drop on the window is read
the same way, and a long one is cut to fit.

**Your calendar.** Ask "Am I free Friday evening?" or "Put the dentist in for Monday at 9:30".
The assistant sees the calendars in the Calendar app on your Mac: iCloud's, and Google's or
Exchange's once the account is in System Settings → Internet Accounts. macOS asks you once whether
Anvil may see them (Settings → Email and calendar says where to change that later). Looking
doesn't ask; adding an event always does (**Add this to your calendar?**), and it goes in your
default calendar.

**Your email.** Put your address in Settings → Email and calendar, with an app password: a
password just for Anvil that you make in your account's security settings (Gmail's needs 2-Step
Verification on first; Settings links to the page). It stays in your Keychain. Then ask "What did
Amy say about dinner?": the assistant finds emails without asking (who from, what about, when;
Gmail's search words work, like `from:amy newer_than:7d`), and reads one only after you say so
(**Read this email?**). Anvil reads Gmail, iCloud, Yahoo and others that speak IMAP; for one Anvil
doesn't know, you give its server too. It never sends email: "Say yes to Amy" opens a draft
(**Open this draft?**) in Gmail in your browser, or in your mail app for other accounts, and you
press Send. Without an account, it still writes drafts.

**Scheduled tasks.** Ask "Every Monday at 9, plan my week from my calendar and lists", and the
assistant asks first (**Let Anvil do this on its own?**), then keeps it in
`~/.anvil/schedules.json`: once, every day, on weekdays or on set days of the week. When it's due,
Anvil starts it as a new chat beside the one you're in, as if you'd asked. It still asks before
it changes anything, so a run that needs you waits for you. They run while Anvil is open and
Developer mode is off, one at a time, after any chat that's running. One up to 12 hours late (the
Mac slept, or Anvil was closed) still runs; one later than that is missed this time. The Notes
page lists them, with when each runs next, to pause, go on with or delete.

**In the menu bar.** On a Mac, closing the window hides it, and Anvil stays in the menu bar (a
hammer), out of the Dock: scheduled tasks still start, and reminders still pop up. A notification
says when a scheduled task is done, with the start of its answer, or when it needs you; clicking
it opens Anvil. The icon's menu says what Anvil is doing, or does next, with **Open Anvil** and
**Quit Anvil**; ⌘Q quits too (asking first about unsaved edits). Hidden with nothing running for
10 minutes, Anvil closes the model it started, to give back the memory; the next chat opens it
again. Settings → In the background → **Stay in the menu bar** turns it off, and closing the
window quits, as before.

**What Anvil did on its own.** The page of that name, in the sidebar and in the menu bar's menu,
lists what Anvil changed without asking you, newest first: what it added to or ticked off in your
notes and lists, the reminders it set, the scheduled tasks it started (or missed), and the tools
you said it may always use, each with the message it was for. A change to a note, and a reminder,
has **Undo**: the note goes back to how it was (one Anvil made goes to `notes/.deleted/`), and the
reminder is deleted. A note changed again since waits until its newer change is undone. It's kept
in `~/.anvil/activity.json`, the newest 500.

It's off for someone new, and on for anyone who used Anvil before there was a switch, who
starts it with a folder (`anvil-gui path/to/project`), or who sets up a model for coding.
Switching keeps everything: chats from projects wait in the list until Developer mode is on
again.

Type what you want done and press Enter. Under the text you pick
the mode (**Chat** only talks, and offers to switch when you want something done; **Ask**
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
- **Plugins** sits above Settings. Use **Add plugin** to review a folder or Git repository,
  or create a starter skill. Or ask for one in the chat, in Agent or Auto: the model writes
  the skill, you see all of it, and it's added and switched on for the project if you agree.
  It asks every time. The plug button in the composer switches plugins on for
  the current project. Chat follows their skills too; their tools, commands and hooks need
  Ask, Agent or Auto. Type `/` to see available commands and skills. A hook asks in
  chat before its first run and again if its approved code changes. Use **Read script**
  to inspect it before deciding. A plugin can also bring tools: see
  [Tools from plugins](#tools-from-plugins-mcp).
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
  and code attachments share a 24 KB limit. PNG, JPEG and WebP images need a vision
  model. The combined upload limit is 16 MiB per message.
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
  asks you first, because it could carry something out of your project.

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
Anvil: Time, Context7, DeepWiki, files outside the project, Memory, GitHub and Brave Search.
**Set up** walks through one:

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

Not there yet: servers that need you to sign in through a browser, and plugins in `anvil run`.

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
crates/anvil-mcp       tools from outside: tool servers (MCP) and web search
crates/anvil-setup     anvil.toml to settings, what each model offers, and which model a task gets (opens and closes models); for both binaries
crates/anvil-agent     the agent loop: plan, act, verify (with condensed errors), as a stream of events
crates/anvil-cli       the `anvil` command: run, map, check, sandbox, undo, eval, chat, act, probe, profiles, model
crates/anvil-gui       the `anvil-gui` window (egui): chats, review and apply, files and editor
.cargo/                Cargo settings (short build-output path, see LEARNING.md decision 8)
scripts/               start the server, smoke test, make the model list
evals/                 the eval tasks, and the results of each `anvil eval`
exercises/             small learning programs, one per milestone
LEARNING.md            concepts, decisions and numbers, one entry per milestone
```

