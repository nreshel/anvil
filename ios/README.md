# Anvil for iPhone and iPad

The app recommends the open-weight model that suits your iPhone or iPad, downloads it, and
runs it on the device. Nothing you write leaves it.

## How it works

iOS lets no app start another program, so the desktop's way (Anvil starts `llama-server`
and talks to it) can't work here. Instead llama.cpp runs inside the app:

| Part | What it does |
| --- | --- |
| `crates/anvil-engine` | llama.cpp in Anvil's own process (Metal on the GPU), streaming replies, reusing the cache between turns |
| `crates/anvil-setup` without its `desktop` feature | The same model list and tuner as the desktop, told about the phone: the memory iOS lets the app take (`os_proc_available_memory`), free space and memory speed |
| `crates/anvil-mobile` | What Swift sees, through [UniFFI](https://mozilla.github.io/uniffi-rs/): `recommend`, `checkList`, `fileIsWhole`, `Model.load`, `Model.reply`, `Stop` |
| `ios/Anvil` | The SwiftUI app: choosing and downloading a model, then chatting with it. Downloads go on in the background: iOS carries on with them when you leave the app, and wakes it to check each file when it arrives |

What the app does, as Anvil without Developer mode does on a computer:

- **The everyday assistant** (`crates/anvil-agent`, as on the desktop): before it answers it may
  search the web (the globe by the message box) or remember something about you, after asking
  "Remember this about you?". Settings → About you shows all it knows, to change or clear;
  switch Memory off there and it's a plain chat.
- **Chats** are kept on the device: search them, share one as Markdown, rename, delete. Edit a
  message to send it again, or ask for another answer. What you typed and didn't send stays
  with its chat.
- **Files**: the paperclip attaches text files, code and PDFs (their text). Photos need a model
  that sees, which the phone doesn't run yet.
- **Thinking**: off, on, or levels, for models that think; their thinking folds away above the answer.
- **Speeds measured here**: each reply's speed is kept (`speeds.json`), and the Models screen
  shows it for models that ran, and corrects its estimates for the others with it.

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
code needs. The [iOS workflow](../.github/workflows/ios.yml) does all of this on every push
that touches the app or the crates it uses.

## Not yet

- llama.cpp compiles its Metal shaders when the engine first starts: about 30 s in the CI's
  simulator, and the system keeps the result for later launches. Building them into the app
  (a `.metallib`) would remove the wait.
- Developer mode: projects, the files tree and editor, Ask and Agent with a review of their
  changes. Commands, the terminal, git and plugins that start a program can't run on iOS at
  all; remote mode is for those.
- Android: `anvil-mobile` builds a library a Kotlin app can load, but there's no app yet.
- Remote mode: using the models on your computer from the phone.
