# Test checklist: real devices

These features pass their automated tests, but nobody has tried them on a real computer or
phone. Tick a box when you see what it says after **You should see**. When something's off,
fill in [the form at the end](#when-something-is-off) and give it to Claude.

You don't need to do it all. For the most value, do **A1, A2, B1 and C1**.

## Before you start

- [ ] Update your copy and build it again. **Windows:** `git pull`, then
      `.\scripts\build-windows.ps1 -DesktopShortcut`. **Mac:** `git pull`, then
      `bash scripts/build-macos.sh`, and open the new `.dmg` in `dist`.
- [ ] Have a model from setup: **Settings → Models → Set up a model…**, once for
      **General chat** and once for **Coding**. A1, A4 and A5 need one, A2 needs both.
- [ ] Know the bar at the bottom of the window. After a reply it shows the speed (`42 tok/s`)
      and how much of the prompt didn't have to be read again (`87% cached`).

## A. On your computer (Windows or Mac)

### A1. Tuning panel

- [ ] Open **Settings → Models → Tuning → Adjust…**
      **You should see** each model from setup, where it would run, its speed and its memory.
- [ ] Pick a very long **Context**.
      **You should see** the memory go up. If it no longer fits, it says so and **Save** is off.
- [ ] Pick a shorter **Context** that fits, choose **Save**, then send a message.
      **You should see** the model load, then answer.
- [ ] Open **Adjust…** again.
      **You should see** your choice kept. If it isn't setup's own, **Use it** goes back to that.

### A2. A model remembers what it read (needs PR #22)

- [ ] In an everyday chat, paste two or three pages of text and ask about it. Note how long the
      first word takes: ______ s
- [ ] Start a coding task, so that Anvil switches models. When it's done, go back to the first
      chat and ask something else about the text.
      **You should see** the model load, then answer sooner than the first time, with a high
      `% cached`. First word: ______ s
- [ ] Close the window, open Anvil again, and ask once more in that chat.
      **You should see** the same. The window may take up to 8 s to close.
- [ ] Look in `.anvil/prompt-cache` in your home folder. Size of the largest file: ______ GB
- [ ] Delete a chat you don't need.
      **You should see** that folder empty.
- [ ] If you use gpt-oss: after a reload, start a *new* task in the same project. `% cached` on
      its first reply: ______ (it may be low; that's the open question)

### A3. A second task starts sooner

- [ ] In Developer mode, open a project and run a small task in **Agent** mode. When it's done,
      choose **New chat** and give it a different task, without closing the model.
      **You should see** the second task's first step come sooner, and a higher `% cached`.
      First: ______ s, second: ______ s

### A4. Model manager

- [ ] Open **Settings → Models** and wait a few seconds.
      **You should see** **Downloaded models**, with the window staying quick meanwhile.
- [ ] If a model says **A newer file is in the list**, choose **Update**.
      **You should see** its progress, then the note gone, and the model still answers.
- [ ] If there's **A better model is out**, choose **Set it up…**
      **You should see** setup open with that model chosen. You can close it there.

The last two only appear when there is something newer. If they don't, leave them open.

### A5. Fast cores only

Worth it only if your processor has fast and slow cores (Apple's chips, and most Intel ones
since the 12th generation) *and* the model doesn't fit wholly on the graphics card. Otherwise
the speeds should be about the same.

- [ ] Ask for a long answer and note the speed: ______ tok/s
- [ ] Close the model (**Close** in the bottom bar). In `.anvil/model-setup/anvil.toml` in your
      home folder, add `--threads N` to `extra_args` under `[server]`, where N is your number of
      cores, slow ones included. Restart Anvil and ask the same: ______ tok/s
      **You should see** the first number be as high or higher.
- [ ] Take `--threads N` out again and restart Anvil.

### A6. Errors shown after each edit (for programmers)

Needs Developer mode, and one of these installed:

| Language | Install |
|---|---|
| Rust | `rustup component add rust-analyzer` |
| TypeScript | `npm install -g typescript typescript-language-server` |

- [ ] In a project in that language, ask in **Agent** mode: *"In \<file\>, add a function that
      returns a variable that doesn't exist, then fix it."*
      **You should see** a check named `rust-analyzer` or `typescript-language-server` after the
      edit, with the error and its line, and then *no errors* after the fix.
- [ ] Did it come on Windows, a Mac, or both? ______

### A7. Voice

You need a microphone, and sound.

- [ ] Click the microphone by your message.
      **You should see** a question about a 0.9 GB download. Choose **Download**. When it's
      done, it listens by itself. A Mac first asks whether Anvil may use the microphone.
- [ ] Say two sentences with a pause between them, and look at the box while you talk.
      **You should see** the words come. How long after you say them: ______ s
- [ ] Choose **Send** right after your last word, while the microphone is still on.
      **You should see** the message go with all your words, and hear the answer.
- [ ] While it reads, press Esc.
      **You should** hear it stop at once.
- [ ] In **Settings → Voice**, choose **Get it…**, then **Download**.
      **You should** hear "Hi, I'm Anvil" when it's done, in a voice like a person's. Try the
      other voices in the list. The one you like best: ______
- [ ] Click the speaker under a long answer in English.
      **You should** hear it start within a second or two, without gaps between sentences.
      Press Esc: it stops at once.
- [ ] Ask for an answer in another language, and click the speaker under it.
      **You should** hear a voice for that language, if your computer has one.
- [ ] Click the microphone and say nothing.
      **You should see** it switch off after 10 seconds, with no words made up.
- [ ] Do it once with a fan or music on.
      **You should see** only what you said, or nothing much else: ______
- [ ] Empty the box, click the orange button with the sound waves, and ask something.
      **You should see** it sent soon after you stop talking, hear a short answer, and then
      see "Listening" again. From your last word to the answer's first: ______ s
- [ ] Stop in the middle of a sentence to think, for two seconds, then go on.
      **You should see** it wait for you. How often it cut you off in ten tries: ______
- [ ] With loudspeakers, not headphones, let it finish an answer and say nothing.
      **You should see** that it doesn't write down its own voice, and ends after 30 seconds.
- [ ] Press Enter while it speaks, then say "goodbye".
      **You should** hear it stop and see it listen, and then see the conversation end.

### A8. Your calendar and reminders

On a Mac, with Anvil from the `.dmg`: started from a terminal, macOS asks for the terminal
instead. Turn **Developer mode** off first (**Settings**).

- [ ] In **Plugins**, under **Suggested tool servers**, choose **Set up** for **Apple Calendar and
      Reminders**, then **Try it**.
      **You should see** 5 tools. Then **Add**.
- [ ] In a chat, send *Remind me to stretch in 20 minutes*.
      **You should see** what it will add, with the right time, and after your yes macOS asks
      about your reminders. *Stretch* is in the Reminders app: ______
- [ ] Send *Put lunch with Ana in my calendar for Friday at 12:30*.
      **You should see** it on Friday in the Calendar app: ______
- [ ] Send *What's in my calendar this week?*
      **You should see** the lunch, and your other events.

On Windows, or for a calendar on the web:

- [ ] Set up **Online calendar (CalDAV)** with an app password, and send the same lunch.
      **You should see** it in that calendar. Which one you tried: ______
- [ ] Switch the plugin off, and send *Remind me to call Ana tomorrow*.
      **You should see** it say it can't by itself, and that you can connect something under
      **Plugins**; not that it will remind you.

### A9. Signing in to a service

Use a service you have an account with that offers a tool server on the web (an address that
usually ends in `/mcp`, on its help pages).

- [ ] **Plugins**, **Add plugin**, **Connect a tool server…**: paste the address, press **Next**
      and **Try it**. It says it wants you to sign in.
- [ ] **Sign in with your browser** opens the service's own page. Say yes: the page says you're
      signed in, and Anvil shows the tools by itself.
- [ ] **Add** it and ask for something of yours there. It works.
- [ ] Quit Anvil, open it again and ask again: no new sign-in. The same the next day.
- [ ] **Sign out** on the plugin's page, then **Try it**: it wants you to sign in again.
- [ ] On Windows, do it with a Microsoft service if you can: its tokens are the longest.

With Google, once `google.json` is in `crates/anvil-mcp/sign-in` (its README has the steps) and
Anvil is built with it. Signing in and asking about a real calendar worked on a Mac in January
2027; the rest hasn't been tried:

- [ ] **Google Calendar** is under **Suggested tool servers**. **Set up**, **Try it**, **Sign in
      with your browser**: no client ID is asked for, and Google shows Anvil's name.
- [ ] After you say yes, 9 tools show. Ask *What's in my Google calendar this week?*
- [ ] Ask again more than an hour later: no new sign-in.

## B. On a laptop

### B1. Thinks less on battery

- [ ] Unplug it and wait 30 seconds.
      **You should see** **On battery: thinking less** in the bottom bar.
- [ ] Send a message to a model that thinks.
      **You should see** little or no thinking before the answer.
- [ ] Switch off **Settings → Models → Save battery**.
      **You should see** the note go. Switch it on again afterwards.
- [ ] Plug it in and wait 30 seconds.
      **You should see** the note go.

## C. On your iPhone

Install the app again first: plug the iPhone into a Mac with Xcode and run
`ios/install-on-iphone.sh`.

### C1. Low Power Mode and heat

- [ ] Switch on Low Power Mode (iPhone's Settings → Battery), and open a chat in Anvil.
      **You should see** a line above the message box that says Low Power Mode is on.
- [ ] Ask for a long story.
      **You should see** a shorter answer than usual, and little thinking.
- [ ] Switch Low Power Mode off.
      **You should see** the line go.
- [ ] If the phone happens to get hot in long use, the line should say so. Don't heat it up on
      purpose.

### C2. Measure

- [ ] On the Models screen, choose **Measure** by a model you have, then **Share the results**,
      and give the text to Claude. Phones with 6, 8 and 12 GB of memory all help.

### C3. Your computer from the phone

Pair first, if you haven't: **Settings → Your phone → Show QR code…** on the computer, and scan
it with the iPhone.

- [ ] Open a chat on the computer from the phone. Turn the phone's Wi-Fi off and on again.
      **You should see** it connect again by itself.
- [ ] With [Tailscale](https://tailscale.com) on both: switch the phone from Wi-Fi to mobile
      data.
      **You should see** it connect again, and the chat still work.
- [ ] From the phone, ask for a small change to two files in a project. Choose **Review**,
      **Reject** one part, then **Apply**.
      **You should see** only the parts you kept in the project on the computer.
- [ ] Do it again and choose **Discard**.
      **You should see** the project unchanged.

### C4. Voice

- [ ] Tap the microphone, say something, then send it.
      **You should see** your words as you say them, and hear the answer read aloud.
- [ ] Do the same with the phone in Silent Mode.
      **You should** hear nothing.
- [ ] In **Settings → Voice**, tap **Get a natural voice**, leave Anvil while it downloads, and
      come back. Then choose a few of its voices.
      **You should** hear each one say a sentence, like a person rather than a machine.
- [ ] Have a long answer read with it, from the biggest model your phone runs.
      **You should** hear no gaps between sentences, and the same voice to the end. From sending
      to the first word: ______ s. Any gaps, or the iPhone's own voice instead: ______
- [ ] Ask for an answer in another language you know, such as Spanish or French.
      **You should** hear the natural voice read it in that language.
- [ ] Empty the box, tap the orange button with the sound waves, and ask something.
      **You should see** it sent soon after you stop talking, hear a short answer (also in
      Silent Mode), and then see "Listening" again. From your last word to the answer's
      first: ______ s
- [ ] Stop in the middle of a sentence to think, for two seconds, then go on.
      How often it cut you off in ten tries: ______
- [ ] Let it finish an answer and say nothing.
      **You should see** that it doesn't write down its own voice, that the screen stays on, and
      that it ends after 30 seconds.
- [ ] Tap **Interrupt** while it speaks, then say "goodbye".
      **You should** hear it stop and see it listen, and then see the conversation end.
- [ ] Do it with AirPods or other Bluetooth headphones, with the phone in another room or a
      pocket.
      **You should see** all your words, also the first ones of each turn: ______
- [ ] Open a chat on your computer from the phone (C3), tap the orange button there, and ask for
      something that takes a command, such as "run the tests".
      **You should** hear that it needs you at the screen and, once you allowed it, a short
      answer when it's done. Then it listens again.
- [ ] While it listens there, quit Anvil on the computer, and say something.
      **You should see** the conversation end, why, and what you said back in the box.

### C5. Photos and files

You need a model marked **sees photos** in the list on the Models screen.

- [ ] In **Chat**, tap **+**, choose **Photo library** and pick a photo. Ask what's in it.
      **You should see** the photo in your message, and an answer about what it shows. The first
      photo takes longest: ______ s
- [ ] Do the same with **Take a photo**, of a page with some large text on it.
      **You should see** the answer get the text right, or nearly: ______
- [ ] Tap **+**, choose **Attach files**, and pick a PDF with text in it. Send it without
      writing anything.
      **You should see** the answer say what the file is about.
- [ ] Pick a Word document the same way.
      **You should see** that it can't be read, and that a PDF would work.
- [ ] Load a model that isn't marked **sees photos**, tap **+** and choose **Photo library**.
      **You should see** why it can't, and a button that helps, such as **Choose a model** or
      **Download**.
- [ ] Close the app, open it again, and go back to the chat with the photo.
      **You should see** the photo still there.

### C6. Photos and files to your computer

Pair first (C3). On the computer, update Anvil and choose a model that says **Sees pictures** in
**Settings → Models**.

- [ ] Open your computer's chats on the phone, start a new one, tap **+** and choose **Photo
      library**. Pick a photo and ask what's in it.
      **You should see** an answer about what it shows. In your message there's the photo's name,
      not the photo. From sending to the answer's first word: ______ s
- [ ] Look at the same chat in Anvil's window on the computer.
      **You should see** your message, with **Attached Photo.jpg** and **Sent from your phone**.
- [ ] Send two photos and a PDF with text in it in one message, and ask about all three.
      **You should see** an answer that knows all of them.
- [ ] Add a photo and write something, quit Anvil on the computer, then send it.
      **You should see** that the computer can't be reached, with your words and the photo back in
      the box. Open Anvil there again and send it: now it goes.
- [ ] On the computer, choose a model that doesn't say **Sees pictures**. On the phone, pull down
      the list of chats to refresh it, then tap **+** and choose **Photo library**.
      **You should see** **Its model can't see photos**, before you pick one.
- [ ] Look in `.anvil/remote/received` in your home folder on the computer, then delete one of
      these chats there.
      **You should see** a folder for each chat you sent something to, and that chat's folder go.

### C7. Signing in to Google Calendar

With `google-ios.plist` in `crates/anvil-mcp/sign-in` (its README has the steps) when you install:

- [ ] **Plugins**, **Suggested tool servers**, **Google Calendar**, **Add**.
      **You should see** iOS ask whether Anvil may use google.com to sign in, then Google's page.
- [ ] Close that page without signing in.
      **You should see** the plugin's card with *It works once you sign in* and **Sign in**.
- [ ] **Sign in** and say yes.
      **You should see** *You're signed in*.
- [ ] Card's ••• menu, **Tools…**.
      **You should see** 9 tools, 3 of them on, and about how many tokens they take.
- [ ] Ask *What's in my Google calendar this week?*, then *Put lunch with Ana in my calendar for
      Friday at 12:30*.
      **You should see** it ask before each, and the lunch in your calendar.
- [ ] Ask again more than an hour later, and after closing the app.
      **You should see** an answer, with no new sign-in.

## When something is off

Copy this, fill it in, and paste it to Claude. A screenshot helps too.

```text
Step (such as A2, second box):
Device and system (such as Windows 11, RTX 4070; or iPhone 15 Pro, iOS 26):
Model:
What I did:
What I saw:
```

If a model didn't load or stopped, add the last 30 lines of its log, `anvil-llama-server.log`
(for voice, `anvil-speech-server.log`), in the system's temporary folder. The log can hold
parts of your chats: read it before you share it.

```text
Windows (PowerShell):  Get-Content $env:TEMP\anvil-llama-server.log -Tail 30
Mac (Terminal):        tail -30 "$TMPDIR/anvil-llama-server.log"
```
