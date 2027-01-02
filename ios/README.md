# Anvil for iPhone and iPad

The app recommends the open-weight model that suits your iPhone or iPad, downloads it, and
runs it on the device. Nothing you write leaves it.

## How it works

iOS lets no app start another program, so the desktop's way (Anvil starts `llama-server`
and talks to it) can't work here. Instead llama.cpp runs inside the app:

| Part | What it does |
| --- | --- |
| `crates/anvil-engine` | llama.cpp in Anvil's own process (Metal on the GPU), streaming replies, reusing the cache between turns |
| `crates/anvil-voice` | The natural voice that reads answers aloud: Supertonic 3, run on the processor by ONNX Runtime, which the build downloads ready-made |
| `crates/anvil-setup` without its `desktop` feature | The same model list and tuner as the desktop, told about the phone: the memory iOS lets the app take (`os_proc_available_memory`), free space and memory speed |
| `crates/anvil-mobile` | What Swift sees, through [UniFFI](https://mozilla.github.io/uniffi-rs/): `recommend`, `checkList`, `fileIsWhole`, `Model.load`, `Model.reply`, `Model.work`, `diff`, `merge`, `Stop`, and the plugins (`plugins`, `installPlugins`, `makePlugin`, `suggestedServers`, `addServer`, `connectServer`, `removePlugin`) and the flashcards (`flashcardDecks`, `flashcardsToDo`, `answerFlashcard`) |
| `crates/anvil-remote` without its `server` feature | Remote mode's client: pairing from the QR code, then the computer's chats over HTTPS, with its certificate pinned |
| `ios/Anvil` | The SwiftUI app: choosing and downloading a model, then chatting with it. Downloads go on in the background: iOS carries on with them when you leave the app, and wakes it to check each file when it arrives |

What the app does, as Anvil does on a computer:

- **It looks like Anvil**: the desktop's colours, Inter and JetBrains Mono, light or dark
  (Settings → Appearance, or the sun and moon in the sidebar), its sidebar of chats and the
  project, its message box, and a card for each step the model takes.
- **The everyday assistant** (`crates/anvil-agent`, as on the desktop): before it answers it may
  search the web (the globe by the message box) or remember something about you, after asking
  "Remember this about you?". Settings → About you shows all it knows, to change or clear;
  switch Memory off there and it's a plain chat. Settings → Web search takes your own key for
  more searches, kept in the keychain.
- **Your documents** (`crates/anvil-docs`, as on the desktop): add folders from Files or iCloud
  Drive in Settings, and ask about what's in them in Chat. Anvil searches them with the words of
  each message, answers from the passages that fit, and says which file. It reads PDF, Word,
  PowerPoint, OpenDocument, web pages, Markdown and text, up to 20 MB each. The index is on the
  phone (`documents/documents.sqlite` in Anvil's own folder, left out of backups), and removing a
  folder removes its text. Files that are only in the cloud wait: *Download to read* gets them.
  It reads while Anvil is open. Once the model has read some of your documents, a web search
  asks first.
- **Plugins** (the plug by the message box, or the sidebar): their skills, the commands you type
  as `/name`, and the tools of their servers on the web. Add one from a folder in Files, make
  your own, add a suggested tool server (Context7, DeepWiki, GitHub, Google Calendar) or connect one by its
  address. Or ask in the chat: the model makes one, with more skills, `/commands` and
  instructions for every message if you want them, or changes one you have. You see each part
  first, or the lines that change, and it's done only if you agree. If it stopped halfway, say
  *keep going*. A plugin made this way is words only: it can't save scores or work out dates.
  Flashcards Anvil keeps itself.
  It asks before it connects
  to a site and before each use of a tool, unless you said Always; keys go to the keychain.
  A site that knows you by your account opens its own sign-in page (**Sign in** on the plugin's
  card, or in its ••• menu). Anvil never sees your password, and what it gets back goes to the
  keychain too. Google Calendar is suggested in a build that Google knows
  (`crates/anvil-mcp/sign-in/README.md`). **Tools…** in the ••• menu has a switch for each tool,
  with about what it takes of every message; of Google Calendar's nine, three are on at first.
  Hooks, and servers that are programs, need a computer.
- **Flashcards** (`crates/anvil-cards`): ask for them in a chat, in Chat, Agent or Auto ("Make 5
  flashcards with Japanese food words"). You see the cards before they're saved. **Flashcards** in
  the sidebar has your decks, and how many cards there are to do today: the word, then its
  reading, what it means and an example, then Again, Hard, Good or Easy, each with when the card
  comes back. Anvil works that out, never the model. *Reading* shows the reading over the word
  before you turn it. Tap a card in a deck to correct it. They're in `flashcards.json` in Anvil's
  own folder, on this device only: removing a plugin leaves them, and only *Delete this deck*
  deletes them.
- **Chats** are kept on the device: search them, share one as Markdown, rename, delete. Edit a
  message to send it again, or ask for another answer. What you typed and didn't send stays
  with its chat.
- **Files**: + attaches text files, code and PDFs (their text). They share what the model's
  context has room for: a long one is cut, and says so. Without words, the model is asked what
  they say.
- **Photos**: with a model that sees photos (the list says *sees photos*, such as Qwen3.5 and
  gemma 3), + offers **Photo library** and **Take a photo**, in Chat. The model reads them on
  the phone, as it does your words. Its projector, the file that lets it see, downloads with it,
  and **Add photos** gets it for a model downloaded before. When photos can't be sent (another
  mode, that file missing, a model that reads words only), choosing one says why and offers what
  helps. A picture chosen with **Attach files** is a photo too. The projector loads with your first photo, so
  chats in words don't use its memory. Photos are kept smaller (1024 pixels at most) beside
  your chats, and go when the chat does.
- **Voice**: tap the microphone in the message box and talk: your words appear as you say
  them. Tap it again when you're done, or just send. It switches off after 10 seconds of
  silence. iOS turns speech into text on the device, and Anvil never sends it to Apple: a
  language that needs that isn't offered. The answer to a message you spoke is read aloud
  as it's written (work in a project, and your computer's answers, once they're done), without the
  code. Settings → Voice has it read never or always, and the speaker under an answer reads
  any of them. In Silent Mode nothing is read by itself. It works for your computer's chats too.
- **A natural voice**: Settings → Voice downloads one (about 400 MB, once), made on the phone by
  a small model, [Supertonic 3](https://huggingface.co/Supertone/supertonic-3), in 31 languages,
  with ten voices to choose from. Its
  [license](https://huggingface.co/Supertone/supertonic-3/blob/main/LICENSE) forbids harmful
  uses, such as pretending to be someone else, and asks that you're told: Settings does. It
  takes some 450 MB of memory while it speaks. When the chat's model leaves it too little, and
  in the languages it doesn't speak (such as Chinese), iOS's own voice reads instead.
- **Hands-free**: the orange button with the sound waves, there while the message box is empty,
  starts a conversation, in this phone's own chats and in your computer's. Anvil sends what you
  said when you stop talking, reads the answer aloud, also in Silent Mode, and listens again.
  Your computer's answers are read once they're done; if it can't be reached, the conversation
  ends, and a message that didn't get there goes back in the box. A line above the box says
  whose turn it is, and **Interrupt** cuts an answer short. It asks the model for a few spoken
  sentences, and says so when it needs a tap. It ends with **End**, "goodbye" or "stop" and
  nothing else, typing, a call, 30 seconds without a word, or when you leave Anvil. The screen
  stays on meanwhile: iOS lets no app use the GPU behind a locked screen.
- If the graphics chip fails at an answer (no memory left, for example), Anvil starts it afresh and
  tries once more, reading in smaller steps. If that fails too it says why, and the next message
  works.
- **Thinking**: off, on, or levels, for models that think; their thinking folds away above the answer.
  A model that thinks in circles still answers: after a quarter of the reply's length (at least
  512 tokens) the thinking is ended for it, as llama-server does on a computer. **Answer now**,
  by *Thinking…*, ends it straight away.
- **Speeds measured here**: each reply's speed is kept (`speeds.json`), and the Models screen
  shows it for models that ran, and corrects its estimates for the others with it.
- **Heat and Low Power Mode**: when iOS says the device is hot, or Low Power Mode is on,
  answers in words are kept shorter (512 tokens, or 256 when very hot) and the model thinks as
  little as it allows, until it cools down or Low Power Mode is off. A line above the message
  box says so. A task's steps keep their length, since they write files.
- **Measure**: on the Models screen, *Measure* by a model you have loads it, reads a long
  prompt and writes a reply, then shows what that took: memory, reading and writing speed,
  loading time and how warm the device was. *Share the results* sends them as text. The
  speed counts like any reply's; the memory (`footprints.json`) corrects what the tuner
  allows beside each model and its cache on this device, instead of the amount measured on a Mac.
- **Your own model**: *Use a GGUF file…* on the Models screen copies one from Files; the tuner
  lists and tunes it like the rest.
- **Developer mode** (Settings): Ask and Agent, with the desktop's agent. Open a project (the
  folder button): a folder in Files or iCloud Drive, or a new one of Anvil's own, which Files
  shows under On My iPhone → Anvil → Projects. The folder button also browses its files and
  edits them. **Ask** reads and searches the project to answer and changes nothing; **Agent**
  also writes files, and its answer has *Review changes*: the diff of each file, as the
  desktop's Changes panel shows it, to undo a part, a file or everything. **Auto** answers in
  words when words will do and works as Agent when not. `@` pins a file of the project. After
  the steps Settings allows (24 at first) it asks "Keep going?". What it can't do on
  a phone: run commands. iOS lets no app start programs, so the model is told so, and a command
  it asks for anyway is refused. The same goes for git, the terminal, checks after each edit
  and plugins that start a program.

- **Your computer** (remote mode): on the Models screen or in Settings, *Pair…*, and scan the
  QR code Anvil shows on the computer (Settings → Your phone), or paste its link. Scanning it
  with the Camera app opens Anvil too (`anvil://pair`). Then the computer's models and projects
  are a tap away: the chats run there, in its sandbox, with its commands, checks and plugins.
  They're in its window too. Its approvals come to the phone (Run, Always, Deny) and you can
  answer them on either device. *Review* by a chat's changes shows each file's diff:
  **Reject** the parts or files you don't want, then **Apply** the rest to the project, or
  **Discard** everything (a computer with an older Anvil applies all or nothing). It works on
  the same network, or over Tailscale. When the computer's address changes, the app finds it
  by its name on the local network or on Tailscale (MagicDNS), and when the phone changes network it connects again at
  once. The pairing key stays in the keychain.
  + sends photos and files with a message there too: **Photo library**, **Take a photo** and
  **Attach files**, as with the phone's own models. The computer takes what its own window
  does: 16 MiB per message, of which 24 KB is text (a PDF goes as its text), and photos when
  its model sees pictures, in every mode. If its model doesn't, or its Anvil is too old, the
  phone says so, and what you wrote stays in the box. The computer keeps what you send in a
  folder it chooses (`~/.anvil/remote/received`, one for each chat; the phone's names are only
  names) and deletes it with the chat. The phone doesn't keep a copy.

On a phone the tuner keeps the context to 32K tokens at most, never uses the larger batch,
and counts only what iOS gives this app: closing other apps doesn't give it more. The
`increased-memory-limit` entitlement raises that limit (on an 8 GB iPhone, to about 6 GB).

## Put it on your iPhone

On a Mac with Xcode, [rustup](https://rustup.rs) and [Homebrew](https://brew.sh):

1. In Xcode, open Settings > Accounts and add your Apple ID. A free one will do.
2. Plug in your iPhone or iPad, unlock it and tap Trust. Turn on Settings > Privacy &
   Security > Developer Mode on it (it restarts).
3. In Terminal, in this repository: `ios/install-on-iphone.sh`

The script installs CMake and XcodeGen if needed, builds the app, signs it with your Apple ID, installs
it and opens it. The first time, iOS asks you to trust the developer (you): Settings >
General > VPN & Device Management. With a free Apple ID the app opens for 7 days; run the
script again to renew it.

If other iPhones or iPads have been paired with this Mac, the script installs on the one
on the cable. If none of them is on a cable, it lists them and stops: run it again with
the name, for example `ANVIL_DEVICE="Rod's iPhone" ios/install-on-iphone.sh`.

## Build it

On a Mac with Xcode 16 or newer, [rustup](https://rustup.rs) and
CMake and [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install cmake xcodegen`):

```sh
ios/build-rust.sh          # Rust for iPhone and the simulator, and the Swift bindings
cd ios && xcodegen generate
open Anvil.xcodeproj
```

The first `build-rust.sh` compiles llama.cpp twice and takes several minutes. Run it again
after changing any Rust. `PROFILE=dev ios/build-rust.sh` builds faster, but the model then
runs far slower.

To run it on your iPhone, choose your team under Signing & Capabilities. A free Apple
account may not offer the Increased Memory Limit capability: remove it from
`Anvil/Anvil.entitlements` then, and the tuner will pick smaller models.

## Test it

```sh
cd ios
xcodebuild test -project Anvil.xcodeproj -scheme Anvil \
  -destination "platform=iOS Simulator,name=iPhone 16"
```

`TEST_RUNNER_ANVIL_TEST_MODEL=/path/to/small.gguf` before it also runs a reply from a real
model. In the simulator llama.cpp runs on the processor: its Metal lacks what llama.cpp's GPU
code needs.

## Not yet

- llama.cpp compiles its Metal shaders when the engine first starts: about 30 s in the
  simulator, and the system keeps the result for later launches. Building them into the app
  (a `.metallib`) would remove the wait.
- Commands, the terminal, git, checks, and plugins' hooks and servers that start a program,
  which iOS doesn't allow: remote mode is for those. Nor the desktop's Auto model (an everyday
  and a coding model, one per task): a phone holds one model at a time.
- Android: `anvil-mobile` builds a library a Kotlin app can load, but there's no app yet.
