import PDFKit
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Talking with the loaded model, laid out as on a computer: the thread, and
/// under it the message box with the mode, model, web search and the rest.
struct ChatView: View {
    @Environment(Library.self) private var library
    @State private var draft = ""
    @State private var askingWeb = false
    @State private var files: [ChatSession.Attached] = []
    @State private var attaching = false
    /// Photos for the next message, as `Photos` keeps them.
    @State private var photos: [String] = []
    @State private var pickingPhotos = false
    @State private var picked: [PhotosPickerItem] = []
    @State private var takingPhoto = false
    @State private var unreadable: String?
    /// Why a photo you wanted to add can't be, to say so.
    @State private var unseen: Unseen?
    @State private var showingProjects = false
    @State private var showingPlugins = false
    @State private var showingThinking = false
    @AppStorage("web.explained") private var webExplained = false
    @FocusState private var typing: Bool

    private var chat: ChatSession { library.chat }

    // In parts: as one expression it's more than Swift's type checker takes.
    var body: some View {
        withPhotos
            // What you were writing when the model was loaded again.
            .onAppear {
                if let held = chat.held {
                    (draft, files) = (held.text, held.files)
                    chat.held = nil
                }
            }
            .talks(
                draft: draft, line: chat.lines.last, writing: chat.replying, grows: true,
                asks: chat.question != nil || chat.inquiry != nil
            )
            // Each chat keeps what you typed and didn't send.
            .onChange(of: chat.chatID) { old, new in
                library.voice.stop()
                UserDefaults.standard.set(draft.isEmpty ? nil : draft, forKey: "draft.\(old)")
                draft = UserDefaults.standard.string(forKey: "draft.\(new)") ?? ""
                files = []
                Photos.forget(photos)
                photos = []
            }
            .alert("Let the model search the web?", isPresented: $askingWeb) {
                Button("Cancel", role: .cancel) {}
                Button("Switch on") {
                    webExplained = true
                    chat.web = true
                }
            } message: {
                Text(Self.webText(chat.search))
            }
    }

    /// The conversation, newest at the bottom, with what waits for you.
    private var conversation: some View {
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if chat.lines.isEmpty {
                        welcome
                    }
                    ForEach(chat.lines) { line in
                        row(line)
                    }
                    waiting
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: chat.lines.last?.text) {
                if let last = chat.lines.last {
                    scroll.scrollTo(last.id, anchor: .bottom)
                }
            }
            .onChange(of: chat.lines.last?.cards.count) {
                if let last = chat.lines.last {
                    scroll.scrollTo(last.id, anchor: .bottom)
                }
            }
            .onChange(of: chat.question?.id) {
                withAnimation { scroll.scrollTo("waiting", anchor: .bottom) }
            }
        }
    }

    /// What the model asks, in the thread as the desktop has it.
    @ViewBuilder
    private var waiting: some View {
        if let question = chat.question {
            ApprovalCard(question: question, always: { chat.answer(true, always: true) }) { chat.answer($0) }
                .id("waiting")
        } else if let inquiry = chat.inquiry {
            InquiryCard(inquiry: inquiry) { chat.respond($0) }
                .id("waiting")
        }
    }

    @ViewBuilder
    private func row(_ line: ChatSession.Line) -> some View {
        Group {
            if line.role == .user {
                UserBubble(line: line)
            } else {
                AnswerView(line: line)
            }
        }
        .id(line.id)
        .contextMenu { actions(for: line) }
    }

    @ToolbarContentBuilder
    private var buttons: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            Button("Chats", systemImage: "sidebar.left") {
                typing = false
                library.sidebar = true
            }
            .foregroundStyle(Anvil.text2)
        }
        ToolbarItem(placement: .principal) {
            HStack(spacing: 8) {
                Text(chat.title ?? "Anvil")
                    .font(.inter(16, semibold: true))
                    .foregroundStyle(Anvil.text)
                    .lineLimit(1)
                if let status = chat.status {
                    StatusPill(text: status.name, color: status.color)
                        .fixedSize()
                }
            }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button("New chat", systemImage: "square.and.pencil") { chat.clear() }
                .foregroundStyle(Anvil.text2)
                .disabled(chat.lines.isEmpty)
        }
    }

    /// The conversation with its message box, buttons and sheets.
    private var screen: some View {
        conversation
            .safeAreaInset(edge: .bottom, spacing: 0) { bottom }
            .background(Anvil.bg)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { buttons }
            .sheet(isPresented: $showingProjects) { ProjectsView() }
            .sheet(isPresented: $showingPlugins) { PluginsView() }
    }

    /// Attaching files.
    private var withFiles: some View {
        let failed: Binding<Bool> = Binding(get: { unreadable != nil }, set: { if !$0 { unreadable = nil } })
        return screen
            .fileImporter(
                isPresented: $attaching,
                allowedContentTypes: [.text, .pdf, .sourceCode, .json, .xml, .html, .commaSeparatedText, .data],
                allowsMultipleSelection: true
            ) { picked in
                attach(picked)
            }
            .alert("That file can't be read", isPresented: failed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text("\(unreadable ?? "") isn't text or a PDF with text in it. Save a Word or Pages document "
                    + "as a PDF first. For a scan, add a photo of it.")
            }
    }

    /// Adding photos, or why they can't be.
    private var withPhotos: some View {
        let blind: Binding<Bool> = Binding(get: { unseen != nil }, set: { if !$0 { unseen = nil } })
        return withFiles
            .alert("Photos aren't on here yet", isPresented: blind, presenting: unseen) { why in
                Button("Cancel", role: .cancel) {}
                remedy(why)
            } message: { why in
                Text(why.explained(chat.name ?? "This model"))
            }
            .photosPicker(isPresented: $pickingPhotos, selection: $picked, maxSelectionCount: 4, matching: .images)
            .onChange(of: picked) {
                let items = picked
                picked = []
                Task {
                    for item in items {
                        if let data = try? await item.loadTransferable(type: Data.self),
                           let name = await Task.detached(operation: { Photos.keep(data: data) }).value {
                            photos.append(name)
                        }
                    }
                }
            }
            .fullScreenCover(isPresented: $takingPhoto) {
                Camera { image in
                    takingPhoto = false
                    if let image, let name = Photos.keep(image) {
                        photos.append(name)
                    }
                }
                .ignoresSafeArea()
            }
    }

    private func attach(_ picked: Result<[URL], Error>) {
        switch picked {
        case .success(let urls):
            for url in urls {
                if Self.isPhoto(url) {
                    // A photo kept in Files: as one from the library.
                    if let why = whyUnseen {
                        unseen = why
                    } else if let photo = Self.readPhoto(url) {
                        photos.append(photo)
                    } else {
                        unreadable = url.lastPathComponent
                    }
                } else if let file = Self.read(url) {
                    files.append(file)
                } else {
                    unreadable = url.lastPathComponent
                }
            }
        case .failure(let error):
            unreadable = error.localizedDescription
        }
    }

    /// Whether `draft` is what the keyboard put back of the message just
    /// sent, not something new you typed.
    static func leftOver(_ draft: String, after sent: String) -> Bool {
        let left = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        let sent = sent.trimmingCharacters(in: .whitespacesAndNewlines)
        return !left.isEmpty && (left == sent || (left.count > 1 && sent.hasSuffix(left)))
    }

    /// What you should know before the first search.
    static func webText(_ search: Search) -> String {
        "Before it answers, the model can look things up. Its search words and the pages it "
            + "opens go to \(search.name) (\(search.site)), a company outside this phone. "
            + "Your chats stay here.\n\nThe globe switches it off again, and Settings has "
            + "another search service."
    }

    // MARK: The start of a chat

    /// As on a computer: what it can do, and a few ideas to start from.
    private var welcome: some View {
        VStack(spacing: 12) {
            Text(chat.developer ? "What should Anvil do?" : "How can Anvil help?")
                .font(.inter(26, semibold: true))
                .foregroundStyle(Anvil.text)
            Group {
                if chat.developer, chat.mode != .chat {
                    if let project = chat.project {
                        Text("in ") + Text(project.name).font(.mono(13)) + Text(" · " + chat.mode.explained)
                    } else {
                        Text(chat.mode.explained + " It works in Scratch until you open a project.")
                    }
                } else {
                    Text("Ask a question, plan something, or get help writing. It asks before it changes anything.")
                }
            }
            .font(.inter(15))
            .foregroundStyle(Anvil.text2)
            .multilineTextAlignment(.center)
            Flow(spacing: 8) {
                ForEach(ideas, id: \.self) { idea in
                    Button(idea) { start(idea) }
                        .buttonStyle(ChipButton())
                }
            }
            .padding(.top, 8)
            Text(hints)
                .font(.inter(13))
                .foregroundStyle(Anvil.text3)
                .padding(.top, 4)
        }
        .frame(maxWidth: .infinity)
        .padding(.top, 64)
    }

    /// As the desktop's line under the ideas.
    private var hints: String {
        var hints: [String] = []
        if chat.developer && chat.mode != .chat {
            hints.append("@ pins a file")
        }
        if !chat.plugins.commands.isEmpty {
            hints.append("/ for commands")
        }
        hints.append("Runs on this \(UIDevice.current.model): nothing you write leaves it")
        return hints.joined(separator: " · ")
    }

    private var ideas: [String] {
        if chat.developer && chat.mode != .chat {
            return ["Explain how this project works", "Find a bug and fix it", "Add a test for…", "Write a README"]
        }
        return ["Help me plan my week", "Make a packing list for…", "Write an email that says…", "Explain simply:…"]
    }

    /// An idea in the message box, to finish or send.
    private func start(_ idea: String) {
        draft = idea.hasSuffix("…") ? String(idea.dropLast()) + " " : idea
        typing = true
    }

    // MARK: The message box

    private var bottom: some View {
        VStack(spacing: 6) {
            ReadingBar()
            ConversationBar {
                chat.stop()
                library.voice.interrupt()
            }
            if chat.developer && chat.mode != .chat && chat.project == nil {
                Button("Works in Scratch · open a project", systemImage: "folder.badge.plus") {
                    showingProjects = true
                }
                .font(.inter(14))
                .foregroundStyle(Anvil.accent)
            }
            if !suggested.isEmpty {
                CommandSuggestions(commands: suggested) { command in
                    draft = "/\(command.name) "
                    typing = true
                }
            }
            if !pinning.isEmpty {
                FileSuggestions(paths: pinning) { path in
                    draft = ChatSession.complete(draft, with: path)
                    typing = true
                }
            }
            if !chat.eased.isEmpty {
                Label(chat.eased, systemImage: "thermometer.high")
                    .font(.inter(12))
                    .foregroundStyle(Anvil.warn)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 6)
            }
            composer
            statusLine
        }
        .padding(.horizontal, 12)
        .padding(.top, 6)
        .padding(.bottom, 4)
        .background(Anvil.bg)
    }

    private var placeholder: String {
        if library.voice.listening == .on {
            return "Listening…"
        }
        if !chat.lines.isEmpty {
            return "Send a follow-up…"
        }
        return chat.developer && chat.mode != .chat ? "Describe a task…" : "Ask anything…"
    }

    /// The desktop's composer: the text, then a row of what goes with it.
    private var composer: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !photos.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 10) {
                        ForEach(photos, id: \.self) { photo in
                            PhotoThumb(name: photo, side: 56) {
                                photos.removeAll { $0 == photo }
                                Photos.forget([photo])
                            }
                        }
                    }
                    // Room for the remove buttons, which stick out.
                    .padding(.top, 6)
                    .padding(.trailing, 6)
                }
            }
            if !files.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(files, id: \.self) { file in
                            FileChip(name: file.name) { files.removeAll { $0 == file } }
                        }
                    }
                }
            }
            HStack(alignment: .bottom, spacing: 4) {
                TextField(
                    "Message", text: $draft, prompt: Text(placeholder).foregroundStyle(Anvil.text3), axis: .vertical
                )
                .font(.inter(16))
                .foregroundStyle(Anvil.text)
                .lineLimit(1...8)
                .focused($typing)
                // As tall as a line of text, so the box is no taller.
                MicButton(draft: $draft)
                    .frame(height: 20)
            }
            // One row a phone has room for: what you add, how it works, send.
            // The model is in the line under the box.
            HStack(spacing: 2) {
                add
                if chat.developer {
                    modes
                }
                if let details = chat.details, details.thinking.count >= 2 {
                    thinking(details)
                }
                globe
                plug
                Spacer(minLength: 4)
                send
            }
            // The + under the text's first letter.
            .padding(.leading, -8)
        }
        .padding(EdgeInsets(top: 13, leading: 16, bottom: 10, trailing: 10))
        .background(Anvil.surface, in: RoundedRectangle(cornerRadius: 16))
        .overlay(RoundedRectangle(cornerRadius: 16).stroke(typing ? Anvil.text3 : Anvil.borderStrong))
        .shadow(color: .black.opacity(0.18), radius: 12, y: 2)
    }

    /// What you add to a message: photos and files. Photos are always there
    /// to choose: when they can't be sent, choosing them says why.
    private var add: some View {
        Menu {
            Button("Photo library", systemImage: "photo.on.rectangle") { ifSeen { pickingPhotos = true } }
            if UIImagePickerController.isSourceTypeAvailable(.camera) {
                Button("Take a photo", systemImage: "camera") { ifSeen { takingPhoto = true } }
            }
            Button("Attach files", systemImage: "doc") { attaching = true }
        } label: {
            // As the other buttons in the row (`IconButton`).
            Image(systemName: "plus")
                .font(.system(size: 17))
                .foregroundStyle(Anvil.text2)
                .frame(width: 34, height: 34)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("Add photos or files")
    }

    /// Why photos can't go with the next message. Nil: they can.
    private var whyUnseen: Unseen? {
        let model = library.current
        return Unseen(
            sees: chat.sees,
            able: chat.details?.sees == true,
            here: model?.seeing != nil,
            missing: model?.projector?.file?.bytes,
            coming: model.flatMap { library.progress($0) } != nil
        )
    }

    private func ifSeen(_ choose: () -> Void) {
        if let why = whyUnseen {
            unseen = why
        } else {
            choose()
        }
    }

    /// The button that puts it right.
    @ViewBuilder
    private func remedy(_ why: Unseen) -> some View {
        switch why {
        case .mode:
            Button("Switch to Chat") { chat.mode = .chat }
                .disabled(chat.replying)
        case .reload:
            Button("Load it again") {
                if let model = library.current {
                    chat.held = (draft, files)
                    Task { await library.load(model) }
                }
            }
            .disabled(chat.replying)
        case .download(let bytes):
            Button("Download \(bytes.bytes)") {
                if let model = library.current {
                    library.download(model)
                }
            }
        case .downloading:
            EmptyView()
        case .model:
            Button("Choose a model") {
                chat.held = (draft, files)
                library.unload()
            }
            .disabled(chat.replying)
        }
    }

    private var canSend: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !files.isEmpty
            || (chat.sees && !photos.isEmpty)
    }

    /// The round button: send, or stop while it answers.
    @ViewBuilder
    private var send: some View {
        if chat.replying {
            Button {
                chat.stop()
                library.voice.stopReading()
            } label: {
                Image(systemName: "stop.fill")
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(Anvil.bg)
                    .frame(width: 32, height: 32)
                    .background(Anvil.text, in: Circle())
            }
            .accessibilityLabel("Stop")
        } else if !canSend && library.voice.listening == .off && !library.voice.conversing {
            ConverseButton {
                typing = false
                library.voice.converse(into: $draft) { sendDraft() }
            }
        } else {
            let ready = canSend
            Button {
                sendDraft()
            } label: {
                Image(systemName: "arrow.up")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(ready ? Color.white : Anvil.text3)
                    .frame(width: 32, height: 32)
                    .background(ready ? Anvil.accentFill : Anvil.raised, in: Circle())
            }
            .disabled(!ready)
            .accessibilityLabel("Send")
        }
    }

    private func sendDraft() {
        let sent = draft
        let heard = library.voice.conversing
        library.voice.sent(after: chat.lines.last?.id)
        draft = ""
        chat.send(sent, files: files, photos: chat.sees ? photos : [], heard: heard)
        files = []
        photos = []
        UserDefaults.standard.removeObject(forKey: "draft.\(chat.chatID)")
        // The keyboard may hand back what it was still finishing (a
        // word it was correcting, dictation) after the box was
        // cleared: the message is sent, so that goes too.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
            if Self.leftOver(draft, after: sent) {
                draft = ""
            }
        }
    }

    /// The project's files that fit what you're typing after `@`.
    private var pinning: [String] {
        guard chat.mode != .chat, chat.project != nil, let partial = ChatSession.mention(in: draft) else {
            return []
        }
        return ChatSession.suggest(chat.files, partial)
    }

    /// The commands that start with what you're typing after `/`.
    private var suggested: [PluginCommand] {
        guard draft.hasPrefix("/"), !draft.contains(" "), !draft.contains("\n") else {
            return []
        }
        let typed = draft.dropFirst().lowercased()
        return chat.plugins.commands.filter { typed.isEmpty || $0.name.lowercased().hasPrefix(typed) }
    }

    /// The plugins: how many are on, and the way to them.
    private var plug: some View {
        Button {
            showingPlugins = true
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "powerplug").font(.system(size: 13))
                Text("\(chat.plugins.on.count)").font(.inter(14))
            }
            .foregroundStyle(chat.plugins.on.isEmpty ? Anvil.text2 : Anvil.text)
            .padding(.horizontal, 9)
            .frame(height: 30)
            .background(Anvil.surface, in: RoundedRectangle(cornerRadius: Anvil.radius))
            .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
        }
        .buttonStyle(.plain)
        .padding(.leading, 4)
        .accessibilityLabel("Plugins")
        .accessibilityValue("\(chat.plugins.on.count) on")
    }

    private var globe: some View {
        Button("Web search", systemImage: "globe") {
            if chat.web {
                chat.web = false
            } else if webExplained {
                chat.web = true
            } else {
                askingWeb = true
            }
        }
        .buttonStyle(IconButton(active: chat.web))
        .accessibilityValue(chat.web ? "On" : "Off")
    }

    /// Chat, Ask, Agent or Auto: the one it's in, and the others a tap away.
    private var modes: some View {
        let mode = Binding(get: { chat.mode }, set: { chat.mode = $0 })
        return Menu {
            Picker("Mode", selection: mode) {
                ForEach(ChatSession.Mode.allCases) { choice in
                    Label {
                        Text(choice.name)
                        Text(choice.explained)
                    } icon: {
                        Image(systemName: choice.icon)
                    }
                    .tag(choice)
                }
            }
        } label: {
            HStack(spacing: 5) {
                Image(systemName: chat.mode.icon).font(.system(size: 13))
                Text(chat.mode.name).font(.inter(14))
                Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
            }
            .foregroundStyle(chat.mode == .chat ? Anvil.text2 : Anvil.text)
            .padding(.horizontal, 10)
            .frame(height: 30)
            .background(Anvil.surface, in: RoundedRectangle(cornerRadius: Anvil.radius))
            .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
            .fixedSize()
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .padding(.horizontal, 4)
        .accessibilityLabel("Mode")
        .accessibilityValue(chat.mode.name)
        .disabled(chat.replying)
    }

    /// The model, in the line under the box: what's loaded, and the way to another.
    private var modelPicker: some View {
        Menu {
            if let details = chat.details {
                Text("Room for \(details.context) tokens")
            }
            // The others on this device: one tap, and the chat goes on with it.
            let others = library.recommendations.filter { $0.onDevice && $0.name != chat.name }
            if !others.isEmpty {
                Section("Switch to") {
                    ForEach(others, id: \.path) { model in
                        Button(model.name) { Task { await library.load(model, checking: true) } }
                            .disabled(model.problem != nil || library.loading != nil)
                    }
                }
            }
            Button("Choose another model", systemImage: "arrow.left.arrow.right") { library.unload() }
        } label: {
            HStack(spacing: 5) {
                Circle().fill(chat.replying ? Anvil.accent : Anvil.good).frame(width: 6, height: 6)
                Text(chat.name ?? "No model").lineLimit(1).truncationMode(.middle)
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .foregroundStyle(Anvil.text3)
            .frame(minHeight: 28)
            .contentShape(Rectangle())
        }
        .accessibilityLabel("Model")
        .accessibilityValue(chat.name ?? "None")
        .disabled(chat.replying)
    }

    /// How hard the model thinks before it answers: a slider with the levels
    /// this model has, as on a computer.
    private func thinking(_ details: ModelDetails) -> some View {
        let now = chat.thinking ?? details.thinkingDefault ?? details.thinking.first ?? ""
        let chosen = Binding(get: { now }, set: { chat.thinking = $0 })
        return Button {
            showingThinking = true
        } label: {
            Image(systemName: now == "off" ? "lightbulb.slash" : "lightbulb")
                .font(.system(size: 17))
                .foregroundStyle(now == "off" ? Anvil.text2 : Anvil.accent)
                .frame(width: 34, height: 34)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Thinking")
        .accessibilityValue(ThinkingSlider.title(now))
        .disabled(chat.replying)
        .popover(isPresented: $showingThinking, arrowEdge: .bottom) {
            ThinkingSlider(levels: details.thinking, chosen: chosen, usual: details.thinkingDefault) {
                chat.thinking = nil
            }
            .presentationCompactAdaptation(.popover)
        }
    }

    // MARK: The status line

    /// The desktop's status bar, in a line: the model, its speed, and how full
    /// the conversation is.
    private var statusLine: some View {
        HStack(spacing: 10) {
            // The numbers keep their size; the name takes what's left.
            modelPicker
            if let usage = chat.usage {
                if let speed = usage.speed {
                    Text(String(format: "%.0f tok/s", speed))
                        .fixedSize()
                }
                if let read = usage.read, let cached = usage.cached, read > 0 {
                    Text("\(Int((Double(cached) / Double(read) * 100).rounded()))% cached")
                        .fixedSize()
                }
                if let context = chat.details?.context, let read = usage.read {
                    meter(used: read + (usage.written ?? 0), of: context)
                        .fixedSize()
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .font(.inter(12))
        .foregroundStyle(Anvil.text3)
        .padding(.horizontal, 6)
    }

    private func meter(used: UInt32, of room: UInt32) -> some View {
        let share = min(1, Double(used) / Double(max(room, 1)))
        return HStack(spacing: 6) {
            Capsule()
                .fill(Anvil.raised)
                .frame(width: 48, height: 4)
                .overlay(alignment: .leading) {
                    Capsule().fill(share > 0.85 ? Anvil.warn : Anvil.accent).frame(width: 48 * share, height: 4)
                }
            Text("\(Self.short(used)) / \(Self.short(room))")
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(used) of \(room) tokens used")
    }

    /// 1.7k, 16k.
    static func short(_ tokens: UInt32) -> String {
        guard tokens >= 1000 else {
            return "\(tokens)"
        }
        let thousands = Double(tokens) / 1000
        return thousands < 10 ? String(format: "%.1fk", thousands) : "\(Int(thousands.rounded()))k"
    }

    // MARK: A message's actions

    @ViewBuilder
    private func actions(for line: ChatSession.Line) -> some View {
        Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = line.text }
        if line.role == .user {
            Button("Edit and send again", systemImage: "pencil") {
                if let line = chat.rewind(to: line) {
                    draft = line.text
                    files = line.files
                    photos = line.photos
                    typing = true
                }
            }
            .disabled(chat.replying)
        } else if line.id == chat.lines.last?.id {
            Button("Answer again", systemImage: "arrow.clockwise") {
                library.voice.sent(after: line.id)
                chat.retry()
            }
                .disabled(chat.replying)
        }
    }

    /// A picture, to look at rather than read. An SVG is text.
    static func isPhoto(_ url: URL) -> Bool {
        guard let type = UTType(filenameExtension: url.pathExtension) else {
            return false
        }
        return type.conforms(to: .image) && !type.conforms(to: .svg)
    }

    /// A photo in Files, kept as one from the library: its name.
    static func readPhoto(_ url: URL) -> String? {
        let opened = url.startAccessingSecurityScopedResource()
        defer {
            if opened {
                url.stopAccessingSecurityScopedResource()
            }
        }
        return (try? Data(contentsOf: url)).flatMap { Photos.keep(data: $0) }
    }

    /// A file as text: plain text as it is, a PDF's text. None for
    /// anything else, or more than 10 MB.
    static func read(_ url: URL) -> ChatSession.Attached? {
        let opened = url.startAccessingSecurityScopedResource()
        defer {
            if opened {
                url.stopAccessingSecurityScopedResource()
            }
        }
        let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
        guard size <= 10_000_000 else {
            return nil
        }
        let text: String?
        if url.pathExtension.lowercased() == "pdf" {
            text = PDFDocument(url: url)?.string
        } else {
            text = (try? Data(contentsOf: url)).flatMap { data in
                String(data: data, encoding: .utf8) ?? String(data: data, encoding: .isoLatin1)
            }
        }
        guard let text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !text.contains("\u{0}") else {
            return nil
        }
        return ChatSession.Attached(name: url.lastPathComponent, text: text)
    }
}

extension Search {
    var name: String {
        switch self {
        case .exa: "Exa"
        case .parallel: "Parallel"
        }
    }

    var site: String {
        switch self {
        case .exa: "exa.ai"
        case .parallel: "parallel.ai"
        }
    }

    /// Where your own key for it is kept, in the keychain.
    var account: String {
        switch self {
        case .exa: "web.exa"
        case .parallel: "web.parallel"
        }
    }
}

/// How hard the model thinks: one stop for each level it has, from the
/// least to the most, as the desktop's slider.
struct ThinkingSlider: View {
    let levels: [String]
    @Binding var chosen: String
    /// The model's own, when you don't choose.
    let usual: String?
    let reset: () -> Void

    var body: some View {
        let last = Double(max(levels.count - 1, 1))
        let at = Binding<Double>(
            get: { Double(levels.firstIndex(of: chosen) ?? 0) },
            set: { value in
                let index = min(max(Int(value.rounded()), 0), levels.count - 1)
                if levels.indices.contains(index) {
                    chosen = levels[index]
                }
            }
        )
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Thinking").font(.inter(15, semibold: true)).foregroundStyle(Anvil.text)
                Spacer()
                Text(Self.title(chosen)).font(.inter(15)).foregroundStyle(Anvil.accent)
            }
            Slider(value: at, in: 0...last, step: 1)
                .tint(Anvil.accent)
                .accessibilityLabel("How hard it thinks")
                .accessibilityValue(Self.title(chosen))
            HStack(spacing: 0) {
                ForEach(Array(levels.enumerated()), id: \.offset) { index, level in
                    Text(Self.title(level))
                        .font(.inter(11))
                        .foregroundStyle(level == chosen ? Anvil.text : Anvil.text3)
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                        .frame(maxWidth: .infinity, alignment: Self.alignment(index, of: levels.count))
                }
            }
            .accessibilityHidden(true)
            HStack {
                Text("More thinking is slower, but better at hard questions.")
                    .font(.inter(12))
                    .foregroundStyle(Anvil.text3)
                    .fixedSize(horizontal: false, vertical: true)
                if let usual, usual != chosen {
                    Spacer(minLength: 8)
                    Button("Usual") { reset() }
                        .font(.inter(13))
                        .foregroundStyle(Anvil.accent)
                        .accessibilityLabel("Back to the usual: \(Self.title(usual))")
                }
            }
        }
        .padding(16)
        .frame(width: 300)
        .background(Anvil.surface)
        .sensoryFeedback(.selection, trigger: chosen)
    }

    /// The first label under the rail's start, the last under its end.
    static func alignment(_ index: Int, of count: Int) -> Alignment {
        index == 0 ? .leading : index == count - 1 ? .trailing : .center
    }

    /// As the desktop names them.
    static func title(_ level: String) -> String {
        switch level {
        case "off", "none": "Off"
        case "on": "On"
        case "xhigh": "Extra high"
        case "": "Its own"
        default: level.prefix(1).uppercased() + level.dropFirst()
        }
    }
}
