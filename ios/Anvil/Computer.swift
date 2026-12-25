import AVFoundation
import Foundation
import Network
import Observation
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Remote mode: Anvil on your computer, over your network or Tailscale. The
/// chats run there, with its models, projects and approvals, and are in its
/// window too; this phone shows them and answers what they ask.
@Observable
@MainActor
final class ComputerSession {
    /// The computer you paired with, its key and all, from the keychain.
    private(set) var computer: RemoteComputer?
    /// Its screen is up, in place of this phone's own models.
    var open = false
    private(set) var about: RemoteAbout?
    private(set) var chats: [RemoteChat] = []
    /// The chat on screen; nil: a new one.
    private(set) var chatID: UInt64?
    private(set) var title: String?
    private(set) var status: RemoteStatus?
    /// The chat's project's name; empty for Anvil's own folder.
    private(set) var project = ""
    private(set) var turns: [RemoteTurn] = []
    private(set) var waiting: RemoteWaiting?
    /// The files it changed, to review (`RemoteReviewView`).
    private(set) var changed: [String] = []
    /// Its changes were applied or discarded: nothing is left to review.
    private(set) var settled = false
    var error: String?
    private(set) var sending = false
    /// For the next message: photos, as `Photos` keeps them, and files. Kept
    /// here, so they're still in the box when you come back to it.
    var photos: [String] = []
    var files: [ChatSession.Attached] = []
    /// Words that didn't get there: they go back in the box.
    var unsent: String?
    /// It hasn't answered for a while. It's still tried.
    private(set) var lost = false
    /// How a new message works there, with Developer mode on there.
    var mode: ChatSession.Mode = .agent
    /// For a new chat: a project's path, from `about`; nil, the computer's
    /// current one.
    var newProject: String?
    /// A pairing link that came from outside: the Camera app, a paste.
    var pairing: String?

    private var remote: Remote?
    private var revision: UInt64?
    private var watching: Task<Void, Never>?
    /// You stopped it before the computer had your message.
    private var stopsOnceSent = false
    /// Watches which network the phone is on.
    private var monitor: NWPathMonitor?
    /// The network it was on last: its interfaces; empty with none.
    private var network: String?

    private static let account = "computer"

    init() {
        computer = Self.load()
        let monitor = NWPathMonitor()
        monitor.pathUpdateHandler = { [weak self] path in
            let network = path.status == .satisfied
                ? path.availableInterfaces.map(\.name).joined(separator: ",")
                : ""
            Task { @MainActor in
                self?.networkChanged(to: network)
            }
        }
        monitor.start(queue: DispatchQueue(label: "Anvil network"))
        self.monitor = monitor
    }

    /// On another network (Wi-Fi to cellular, another Wi-Fi, Tailscale on or
    /// off), connections made on the last one hang until they time out: start
    /// afresh, with the addresses the computer told of, its name on the
    /// local network among them.
    private func networkChanged(to network: String) {
        let before = self.network
        self.network = network
        guard let before, before != network, !network.isEmpty else {
            return
        }
        remote = nil
        resume()
    }

    var name: String { about?.computer ?? computer?.name ?? "your computer" }

    /// The chat as this phone's own threads show one.
    var lines: [ChatSession.Line] { Self.lines(turns, chat: chatID ?? 0) }

    static func lines(_ turns: [RemoteTurn], chat: UInt64) -> [ChatSession.Line] {
        var lines: [ChatSession.Line] = []
        for (index, turn) in turns.enumerated() {
            if !turn.you.isEmpty || !turn.attached.isEmpty {
                var you = ChatSession.Line(role: .user, text: turn.you)
                // The files themselves are on the computer.
                you.files = turn.attached.map { ChatSession.Attached(name: $0, text: "") }
                you.id = Self.id(chat, index, 0)
                lines.append(you)
            }
            var answer = ChatSession.Line(role: .assistant, text: turn.text)
            answer.id = Self.id(chat, index, 1)
            answer.thinking = turn.thinking
            answer.cards = turn.steps.map { ChatSession.Step($0) }
            answer.outcome = turn.outcome
            answer.note = turn.note
            // Work ends with a line across, as on the computer.
            answer.project = turn.outcome == nil ? nil : there
            lines.append(answer)
        }
        return lines
    }

    /// Where a turn's work happened: on the computer.
    private static let there = UUID()

    /// The same id for the same line each time, so the thread stays put.
    private static func id(_ chat: UInt64, _ turn: Int, _ role: Int) -> UUID {
        let text = String(format: "00000000-%04lX-%04lX-%04lX-%012llX", role, turn & 0xFFFF, (turn >> 16) & 0xFFFF, chat)
        return UUID(uuidString: text) ?? UUID()
    }

    var working: Bool { status == .running || status == .needsYou }

    // MARK: Pairing

    /// Pairs with the computer the link (its QR code) is for, and opens it.
    func pair(_ link: String) async throws {
        let phone = UIDevice.current.name
        let computer = try await Task.detached(priority: .userInitiated) {
            try remotePair(link: link, phone: phone)
        }.value
        Self.save(computer)
        self.computer = computer
        remote = nil
        about = nil
        chats = []
        newChat()
        use()
    }

    /// This phone no longer uses it. (The computer keeps it in its list until
    /// you forget it there too.)
    func forget() {
        leave()
        Keychain.set("", for: Self.account)
        computer = nil
        remote = nil
        about = nil
        chats = []
        newChat()
        Photos.forget(photos)
        photos = []
        files = []
    }

    // MARK: Using it

    /// Its screen, and its chats.
    func use() {
        guard computer != nil else {
            return
        }
        open = true
        refresh()
        if chatID != nil {
            watch()
        }
    }

    /// Back to this phone's own models.
    func leave() {
        open = false
        watching?.cancel()
        watching = nil
    }

    /// Back in the app: news it missed.
    func resume() {
        guard open else {
            return
        }
        refresh()
        if chatID != nil {
            revision = nil
            watch()
        }
    }

    private func connect() -> Remote? {
        if let remote {
            return remote
        }
        guard let computer else {
            return nil
        }
        do {
            remote = try Remote(computer: computer)
        } catch {
            self.error = message(error)
        }
        return remote
    }

    /// The address that answered last goes first next time.
    private func keepAddresses(_ remote: Remote) {
        let now = remote.computer()
        if now.hosts != computer?.hosts {
            Self.save(now)
            computer = now
        }
    }

    /// What it has: its models and projects, and its chats.
    func refresh() {
        guard let remote = connect() else {
            return
        }
        Task {
            do {
                let (about, chats) = try await Task.detached(priority: .userInitiated) {
                    (try remote.about(), try remote.chats())
                }.value
                self.about = about
                self.chats = chats
                self.error = nil
                if !about.developer {
                    mode = .auto
                }
                keepAddresses(remote)
            } catch {
                self.error = message(error)
            }
        }
    }

    func newChat() {
        watching?.cancel()
        watching = nil
        chatID = nil
        title = nil
        status = nil
        project = ""
        turns = []
        waiting = nil
        changed = []
        settled = false
        revision = nil
    }

    func select(_ chat: RemoteChat) {
        newChat()
        chatID = chat.id
        title = chat.title
        status = chat.status
        project = chat.project
        watch()
    }

    /// Sends your words with the photos and files in the box. If they don't
    /// get there, all of it goes back in the box. `heard`: you said it, and
    /// hear the answer.
    func send(_ words: String, heard: Bool = false) {
        let words = words.trimmingCharacters(in: .whitespacesAndNewlines)
        let (photos, files) = (self.photos, self.files)
        let text = Self.asked(words, files: files, photos: photos.count)
        guard !text.isEmpty, !sending else {
            return
        }
        guard let attachments = Self.attachments(photos: photos, files: files) else {
            unsent = words
            error = "A photo couldn't be read: take it out, and add it again."
            return
        }
        guard let remote = connect() else {
            unsent = words
            return
        }
        self.photos = []
        self.files = []
        sending = true
        stopsOnceSent = false
        error = nil
        let chat = chatID
        let mode = self.mode.rawValue
        let project = chat == nil ? newProject : nil
        Task {
            do {
                let id = try await Task.detached(priority: .userInitiated) {
                    try remote.send(
                        chat: chat, text: text, modeName: mode, project: project, attachments: attachments,
                        heard: heard
                    )
                }.value
                // The computer has them now.
                Photos.forget(photos)
                if chatID != id {
                    newChat()
                    chatID = id
                    title = text
                }
                status = .running
                revision = nil
                watch()
                refresh()
                sending = false
                if stopsOnceSent {
                    stop()
                }
            } catch {
                self.error = message(error)
                self.photos = photos + self.photos
                self.files = files + self.files
                unsent = words
            }
            sending = false
        }
    }

    /// Your words, or, for photos and files sent without any, a question
    /// about them.
    static func asked(_ words: String, files: [ChatSession.Attached], photos: Int) -> String {
        guard words.isEmpty, photos > 0 else {
            return ChatSession.asked(words, files: files)
        }
        if !files.isEmpty {
            return "What's in the attached photos and files?"
        }
        return photos == 1 ? "What's in this photo?" : "What's in these photos?"
    }

    /// What goes to the computer. Nil if a photo's file can't be read.
    static func attachments(photos: [String], files: [ChatSession.Attached]) -> [RemoteAttachment]? {
        // The computer numbers those with the same name.
        let pictures = photos.compactMap(Photos.data).map { RemoteAttachment(name: "Photo.jpg", data: $0) }
        guard pictures.count == photos.count else {
            return nil
        }
        return pictures + files.map { file in
            // It's the PDF's text, not a PDF any more.
            let isPDF = file.name.lowercased().hasSuffix(".pdf")
            return RemoteAttachment(name: isPDF ? file.name + ".txt" : file.name, data: Data(file.text.utf8))
        }
    }

    func answer(_ answer: RemoteAnswer) {
        guard let remote = connect(), let chat = chatID else {
            return
        }
        let shown = waiting
        waiting = nil
        Task {
            do {
                try await Task.detached(priority: .userInitiated) {
                    try remote.answer(chat: chat, answer: answer)
                }.value
                revision = nil
                watch()
            } catch {
                waiting = shown
                self.error = message(error)
            }
        }
    }

    func stop() {
        if sending {
            stopsOnceSent = true
            return
        }
        guard let remote = connect(), let chat = chatID else {
            return
        }
        Task {
            do {
                try await Task.detached(priority: .userInitiated) { try remote.stop(chat: chat) }.value
                revision = nil
                watch()
            } catch {
                self.error = message(error)
            }
        }
    }

    /// What the chat changed on the computer, to review here; or why it
    /// can't be had.
    func changes() async -> (RemoteChanges?, String?) {
        guard let remote = connect(), let chat = chatID else {
            return (nil, "\(name) isn't connected.")
        }
        do {
            let found = try await Task.detached(priority: .userInitiated) {
                try remote.changes(chat: chat)
            }.value
            return (found, nil)
        } catch {
            return (nil, message(error))
        }
    }

    /// Applies the chat's changes to its project, or throws them away, as the
    /// computer's window does: it shows this chat then. With the `revision`
    /// you reviewed, only what's kept in `files` is applied. Nil when it's
    /// done; otherwise why not.
    func settle(apply: Bool, revision reviewed: String? = nil, files: [RemoteKept] = []) async -> String? {
        guard let remote = connect(), let chat = chatID else {
            return "\(name) isn't connected."
        }
        do {
            try await Task.detached(priority: .userInitiated) {
                if apply {
                    try remote.apply(chat: chat, revision: reviewed, files: files)
                } else {
                    try remote.discard(chat: chat)
                }
            }.value
            settled = true
            revision = nil
            watch()
            return nil
        } catch {
            return message(error)
        }
    }

    /// Follows the chat: each answer waits on the computer until something
    /// changes, half a minute at most. It stops once the chat is done.
    private func watch() {
        watching?.cancel()
        lost = false
        guard let remote = connect(), let chat = chatID else {
            return
        }
        watching = Task {
            var failures = 0
            while !Task.isCancelled {
                let have = UInt64(turns.count)
                let revision = self.revision
                do {
                    let view = try await Task.detached(priority: .userInitiated) {
                        try remote.view(chat: chat, have: have, revision: revision)
                    }.value
                    if Task.isCancelled || chatID != chat {
                        return
                    }
                    take(view)
                    failures = 0
                    lost = false
                    error = nil
                    if !working && waiting == nil {
                        refresh()
                        return
                    }
                } catch {
                    if Task.isCancelled {
                        return
                    }
                    failures += 1
                    // After 20 seconds, and what each try took.
                    lost = failures >= 5
                    self.error = message(error)
                    try? await Task.sleep(for: .seconds(min(10, 2 * failures)))
                }
            }
        }
    }

    private func take(_ view: RemoteChatView) {
        let from = min(Int(view.from), turns.count)
        turns = Array(turns.prefix(from)) + view.turns
        title = view.title
        status = view.status
        project = view.project
        waiting = view.waiting
        changed = view.changed
        settled = view.settled
        revision = view.revision
    }

    // MARK: Kept in the keychain

    private struct Saved: Codable {
        var name: String
        var hosts: [String]
        var port: UInt16
        var fingerprint: String
        var key: String
    }

    private static func load() -> RemoteComputer? {
        guard let text = Keychain.get(account),
              let saved = try? JSONDecoder().decode(Saved.self, from: Data(text.utf8)) else {
            return nil
        }
        return RemoteComputer(
            name: saved.name, hosts: saved.hosts, port: saved.port, fingerprint: saved.fingerprint, key: saved.key
        )
    }

    private static func save(_ computer: RemoteComputer) {
        let saved = Saved(
            name: computer.name, hosts: computer.hosts, port: computer.port,
            fingerprint: computer.fingerprint, key: computer.key
        )
        guard let data = try? JSONEncoder().encode(saved), let text = String(data: data, encoding: .utf8) else {
            return
        }
        Keychain.set(text, for: account)
    }
}

extension RemoteStatus {
    var name: String {
        switch self {
        case .running: "Running"
        case .needsYou: "Needs you"
        case .readyToReview: "Ready to review"
        case .done: "Done"
        case .stopped: "Stopped"
        case .failed: "Failed"
        }
    }

    var color: Color {
        switch self {
        case .running: Anvil.accent
        case .needsYou: Anvil.warn
        case .readyToReview: Anvil.info
        case .done: Anvil.good
        case .stopped, .failed: Anvil.bad
        }
    }
}

/// Why the computer won't take what you want to add, known before you add it.
/// (It says so too, if you send it anyway.)
enum Untaken: Equatable {
    /// Its Anvil is from before it took photos and files.
    case old
    /// Its model can't see pictures.
    case blind

    /// Nil when it takes them, or hasn't said yet.
    init?(_ about: RemoteAbout?, photo: Bool) {
        guard let about else {
            return nil
        }
        if !about.attachments {
            self = .old
        } else if photo && about.blind {
            self = .blind
        } else {
            return nil
        }
    }

    var title: String {
        switch self {
        case .old: "Update Anvil on your computer"
        case .blind: "Its model can't see photos"
        }
    }

    func explained(_ computer: String) -> String {
        switch self {
        case .old:
            "Anvil on \(computer) is too old to take photos and files. Update it there, then try again."
        case .blind:
            "The model on \(computer) reads words only. There, choose one that \u{201C}Sees pictures\u{201D} "
                + "in Settings, Models."
        }
    }
}

// MARK: - The computer's screen

/// Chatting with Anvil on your computer: the thread as it is there, what it
/// waits for, and the message box.
struct ComputerView: View {
    @Environment(Library.self) private var library
    @State private var draft = ""
    @State private var showingChats = false
    @FocusState private var typing: Bool
    /// Its changes on screen, to apply or discard.
    @State private var reviewing = false
    @State private var attaching = false
    @State private var pickingPhotos = false
    @State private var picked: [PhotosPickerItem] = []
    @State private var takingPhoto = false
    @State private var unreadable: String?
    /// Why what you wanted to add can't be, to say so.
    @State private var untaken: Untaken?

    private var computer: ComputerSession { library.computer }

    // In parts, for Swift's type checker.
    var body: some View {
        withPhotos
            .onAppear { takeBack() }
            .onChange(of: computer.unsent) { takeBack() }
            .onChange(of: computer.lost) {
                // You'd wait for an answer that can't come.
                if computer.lost && library.voice.conversing {
                    library.voice.stop()
                }
            }
            // Its text may be written over by the answer's end: read then.
            .talks(
                draft: draft, line: computer.lines.last, writing: computer.working || computer.sending,
                grows: false, asks: computer.waiting != nil
            )
            .onChange(of: computer.chatID) { old, _ in
                // From none: the new chat your message just made.
                if old != nil {
                    library.voice.stop()
                }
            }
    }

    /// Words that didn't reach the computer, back in the box, before what you
    /// typed since. A conversation ends there: the screen says why.
    private func takeBack() {
        guard let words = computer.unsent else {
            return
        }
        computer.unsent = nil
        if library.voice.conversing {
            library.voice.stop()
        }
        if draft.isEmpty || ChatView.leftOver(draft, after: words) {
            draft = words
        } else if !words.isEmpty {
            draft = words + "\n\n" + draft
        }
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
                Text(ChatView.cannotRead(unreadable ?? ""))
            }
    }

    /// Adding photos, or why the computer won't take them.
    private var withPhotos: some View {
        let refused: Binding<Bool> = Binding(get: { untaken != nil }, set: { if !$0 { untaken = nil } })
        return withFiles
            .alert(untaken?.title ?? "", isPresented: refused, presenting: untaken) { _ in
                Button("OK", role: .cancel) {}
            } message: { why in
                Text(why.explained(computer.name))
            }
            .photosPicker(isPresented: $pickingPhotos, selection: $picked, maxSelectionCount: 4, matching: .images)
            .onChange(of: picked) {
                let items = picked
                picked = []
                Task {
                    for item in items {
                        if let data = try? await item.loadTransferable(type: Data.self),
                           let name = await Task.detached(operation: { Photos.keep(data: data) }).value {
                            computer.photos.append(name)
                        }
                    }
                }
            }
            .fullScreenCover(isPresented: $takingPhoto) {
                Camera { image in
                    takingPhoto = false
                    if let image, let name = Photos.keep(image) {
                        computer.photos.append(name)
                    }
                }
                .ignoresSafeArea()
            }
    }

    private func attach(_ picked: Result<[URL], Error>) {
        switch picked {
        case .success(let urls):
            for url in urls {
                if ChatView.isPhoto(url) {
                    // A photo kept in Files: as one from the library.
                    ifTaken(photo: true) {
                        if let photo = ChatView.readPhoto(url) {
                            computer.photos.append(photo)
                        } else {
                            unreadable = url.lastPathComponent
                        }
                    }
                } else if let file = ChatView.read(url) {
                    computer.files.append(file)
                } else {
                    unreadable = url.lastPathComponent
                }
            }
        case .failure(let error):
            computer.error = error.localizedDescription
        }
    }

    /// Goes on if the computer takes it; otherwise says why not, and asks the
    /// computer again: you may be about to put it right there.
    private func ifTaken(photo: Bool, _ choose: () -> Void) {
        if let why = Untaken(computer.about, photo: photo) {
            untaken = why
            computer.refresh()
        } else {
            choose()
        }
    }

    /// What you add to a message, as with this phone's own models.
    private var add: some View {
        Menu {
            Button("Photo library", systemImage: "photo.on.rectangle") {
                ifTaken(photo: true) { pickingPhotos = true }
            }
            if UIImagePickerController.isSourceTypeAvailable(.camera) {
                Button("Take a photo", systemImage: "camera") {
                    ifTaken(photo: true) { takingPhoto = true }
                }
            }
            Button("Attach files", systemImage: "doc") {
                ifTaken(photo: false) { attaching = true }
            }
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 17))
                .foregroundStyle(Anvil.text2)
                .frame(width: 34, height: 34)
                .contentShape(Rectangle())
        }
        .accessibilityLabel("Add photos or files")
    }

    private var screen: some View {
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if computer.turns.isEmpty {
                        welcome
                    }
                    ForEach(computer.lines) { line in
                        Group {
                            if line.role == .user {
                                UserBubble(line: line)
                            } else {
                                AnswerView(line: line)
                            }
                        }
                        .id(line.id)
                    }
                    waiting
                    if !computer.changed.isEmpty && !computer.working && !computer.settled {
                        changes
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 14)
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: computer.lines.last?.text) {
                if let last = computer.lines.last {
                    scroll.scrollTo(last.id, anchor: .bottom)
                }
            }
            .onChange(of: computer.lines.last?.cards.count) {
                if let last = computer.lines.last {
                    scroll.scrollTo(last.id, anchor: .bottom)
                }
            }
            .onChange(of: computer.waiting?.title) {
                withAnimation { scroll.scrollTo("waiting", anchor: .bottom) }
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { bottom }
        .background(Anvil.bg)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { buttons }
        .sheet(isPresented: $showingChats) { ComputerChatsView() }
        .sheet(isPresented: $reviewing) { RemoteReviewView() }
    }

    private var welcome: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(computer.name, systemImage: "desktopcomputer")
                .font(.inter(22, semibold: true))
                .labelStyle(AccentIcon())
            Text(welcomeText)
                .font(.inter(15))
                .foregroundStyle(Anvil.text2)
        }
        .padding(.top, 40)
    }

    private var welcomeText: String {
        guard let about = computer.about else {
            return "Reaching it…"
        }
        let model = about.model.map { " with \($0)" } ?? ""
        return about.developer
            ? "Anvil runs there\(model): in its projects, with its sandbox, and asks you here before a command. "
                + "Your chats are in its window too."
            : "Anvil answers there\(model). Your chats are in its window too."
    }

    @ViewBuilder
    private var waiting: some View {
        if let waiting = computer.waiting {
            Group {
                switch waiting.asking {
                case .yesNo:
                    let question = ChatSession.Question(
                        title: waiting.title, detail: waiting.detail, said: waiting.yes, answer: { _ in }
                    )
                    let always: (() -> Void)? = waiting.always ? { computer.answer(.always) } : nil
                    ApprovalCard(
                        question: question,
                        always: always,
                        alwaysTitle: waiting.always ? "Always" : nil
                    ) { yes in
                        computer.answer(yes ? .yes : .no)
                    }
                case .words:
                    let inquiry = ChatSession.Inquiry(question: waiting.title, answer: { _ in })
                    InquiryCard(inquiry: inquiry) { said in
                        computer.answer(said.isEmpty ? .no : .words(text: said))
                    }
                case .choice:
                    ChoiceCard(waiting: waiting) { choice in
                        // Another mode answers your message again: in a
                        // conversation, that's read too.
                        if library.voice.conversing && choice != "Chat" {
                            library.voice.sent(after: computer.lines.last?.id)
                        }
                        computer.answer(.choice(choice: choice))
                    }
                }
            }
            .id("waiting")
        }
    }

    /// What it changed, in its sandbox on the computer: reviewed here or
    /// there, then applied to the project or thrown away.
    private var changes: some View {
        let count = computer.changed.count
        let files = count == 1 ? computer.changed[0] : "\(count) files"
        return HStack(spacing: 12) {
            Image(systemName: "doc.badge.ellipsis")
                .font(.system(size: 18))
                .foregroundStyle(Anvil.info)
            VStack(alignment: .leading, spacing: 2) {
                Text("Changed \(files)")
                    .font(.inter(15, semibold: true))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text("Apply it to the project, all of it or the parts you keep, or discard it.")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
            }
            Spacer(minLength: 0)
            Button("Review") { reviewing = true }
                .buttonStyle(SecondaryButton())
        }
        .card(padding: 12, radius: 10)
    }

    @ToolbarContentBuilder
    private var buttons: some ToolbarContent {
        ToolbarItem(placement: .topBarLeading) {
            Button("Chats on \(computer.name)", systemImage: "list.bullet") {
                typing = false
                computer.refresh()
                showingChats = true
            }
            .foregroundStyle(Anvil.text2)
        }
        ToolbarItem(placement: .principal) {
            HStack(spacing: 8) {
                Text(computer.title ?? computer.name)
                    .font(.inter(16, semibold: true))
                    .foregroundStyle(Anvil.text)
                    .lineLimit(1)
                if let status = computer.status {
                    StatusPill(text: status.name, color: status.color)
                        .fixedSize()
                }
            }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button("New chat", systemImage: "square.and.pencil") { computer.newChat() }
                .foregroundStyle(Anvil.text2)
                .disabled(computer.chatID == nil)
        }
    }

    private var bottom: some View {
        VStack(spacing: 6) {
            if let error = computer.error {
                Label(error, systemImage: "exclamationmark.triangle")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.bad)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            ReadingBar()
            ConversationBar {
                if computer.working || computer.sending {
                    computer.stop()
                }
                library.voice.interrupt()
            }
            composer
            HStack(spacing: 6) {
                Image(systemName: "desktopcomputer").font(.system(size: 11))
                Text(where_)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Button("This iPhone") { computer.leave() }
                    .font(.inter(12, semibold: true))
                    .foregroundStyle(Anvil.accent)
            }
            .font(.inter(12))
            .foregroundStyle(Anvil.text3)
            .padding(.horizontal, 6)
        }
        .padding(.horizontal, 12)
        .padding(.top, 6)
        .padding(.bottom, 4)
        .background(Anvil.bg)
    }

    /// "On Rod's Mac · anvil".
    private var where_: String {
        var said = "On \(computer.name)"
        let project = computer.chatID == nil
            ? computer.about?.projects.first { $0.path == computer.newProject }?.name ?? ""
            : computer.project
        if !project.isEmpty {
            said += " · \(project)"
        }
        return said
    }

    private var placeholder: String {
        if library.voice.listening == .on {
            return "Listening…"
        }
        return computer.turns.isEmpty ? "Describe a task…" : "Send a follow-up…"
    }

    private var composer: some View {
        @Bindable var session = library.computer
        return VStack(alignment: .leading, spacing: 10) {
            AttachedRow(photos: $session.photos, files: $session.files)
            HStack(alignment: .bottom, spacing: 4) {
                TextField(
                    "Message", text: $draft,
                    prompt: Text(placeholder).foregroundStyle(Anvil.text3),
                    axis: .vertical
                )
                .font(.inter(16))
                .foregroundStyle(Anvil.text)
                .lineLimit(1...8)
                .focused($typing)
                MicButton(draft: $draft)
                    .frame(height: 20)
            }
            HStack(spacing: 6) {
                add
                if computer.about?.developer == true {
                    modes
                    if computer.chatID == nil, let projects = computer.about?.projects, !projects.isEmpty {
                        projectMenu(projects)
                    }
                }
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

    private var modes: some View {
        @Bindable var session = library.computer
        return Menu {
            Picker("Mode", selection: $session.mode) {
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
            pill(icon: computer.mode.icon, text: computer.mode.name)
        }
        .accessibilityLabel("Mode: \(computer.mode.name)")
    }

    private func projectMenu(_ projects: [RemoteProject]) -> some View {
        @Bindable var session = library.computer
        let chosen = projects.first { $0.path == session.newProject }
        return Menu {
            Picker("Project", selection: $session.newProject) {
                Text("Its current project").tag(String?.none)
                ForEach(projects, id: \.path) { project in
                    Text(project.name).tag(String?.some(project.path))
                }
            }
        } label: {
            pill(icon: "folder", text: chosen?.name ?? "Project", shrinks: true)
        }
        .accessibilityLabel("Project: \(chosen?.name ?? "its current one")")
    }

    /// `shrinks`: a long text is cut where the row has no room for it.
    private func pill(icon: String, text: String, shrinks: Bool = false) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon).font(.system(size: 13))
            Text(text).font(.inter(14)).lineLimit(1)
            Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
        }
        .foregroundStyle(Anvil.text)
        .padding(.horizontal, 10)
        .frame(height: 30)
        .background(Anvil.surface, in: RoundedRectangle(cornerRadius: Anvil.radius))
        .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
        .fixedSize(horizontal: !shrinks, vertical: true)
    }

    private var canSend: Bool {
        let something = !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !computer.photos.isEmpty || !computer.files.isEmpty
        return something && !computer.sending
    }

    private func sendDraft() {
        let sent = draft
        let heard = library.voice.conversing
        library.voice.sent(after: computer.lines.last?.id)
        draft = ""
        computer.send(sent, heard: heard)
        // What the keyboard hands back after the box was cleared goes
        // too: the message is sent. If it couldn't be, the words are back.
        DispatchQueue.main.async {
            if computer.sending {
                draft = ""
            }
        }
    }

    @ViewBuilder
    private var send: some View {
        if computer.working {
            Button {
                computer.stop()
                library.voice.stopReading()
            } label: {
                Image(systemName: "stop.fill")
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(Anvil.bg)
                    .frame(width: 32, height: 32)
                    .background(Anvil.text, in: Circle())
            }
            .accessibilityLabel("Stop")
        } else if !canSend && !computer.sending && library.voice.listening == .off && !library.voice.conversing {
            ConverseButton {
                typing = false
                library.voice.converse(into: $draft) { sendDraft() }
            }
        } else {
            let ready = canSend
            Button {
                sendDraft()
            } label: {
                Group {
                    if computer.sending {
                        ProgressView().tint(Anvil.bg)
                    } else {
                        Image(systemName: "arrow.up").font(.system(size: 14, weight: .bold))
                    }
                }
                .foregroundStyle(Anvil.bg)
                .frame(width: 32, height: 32)
                .background(ready ? Anvil.accent : Anvil.text3, in: Circle())
            }
            .disabled(!ready)
            .accessibilityLabel("Send")
        }
    }
}

/// Chat couldn't do it there: which mode should. Your message goes again.
struct ChoiceCard: View {
    let waiting: RemoteWaiting
    let choose: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(waiting.title, systemImage: "arrow.triangle.branch")
                .font(.inter(15, semibold: true))
                .labelStyle(AccentIcon())
            if !waiting.detail.isEmpty {
                Text(waiting.detail).font(.inter(14)).foregroundStyle(Anvil.text2)
            }
            Flow(spacing: 8) {
                ForEach(Array(waiting.choices.enumerated()), id: \.offset) { index, choice in
                    if index == 0 {
                        Button(choice) { choose(choice) }.buttonStyle(PrimaryButton())
                    } else {
                        Button(choice) { choose(choice) }.buttonStyle(SecondaryButton())
                    }
                }
            }
        }
        .padding(14)
        .background(Anvil.accentSoft, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.accent.opacity(0.75)))
    }
}

/// The computer's chats, the latest first: those from its window too.
struct ComputerChatsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss

    private var computer: ComputerSession { library.computer }

    var body: some View {
        NavigationStack {
            List {
                Section {
                    Button("New chat", systemImage: "square.and.pencil") {
                        computer.newChat()
                        dismiss()
                    }
                }
                .listRowBackground(Anvil.surface)
                Section {
                    if computer.chats.isEmpty {
                        Text("No chats there yet.").foregroundStyle(Anvil.text3)
                    }
                    ForEach(computer.chats, id: \.id) { chat in
                        Button {
                            library.voice.stop()
                            computer.select(chat)
                            dismiss()
                        } label: {
                            HStack(spacing: 10) {
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(chat.title)
                                        .font(.inter(15))
                                        .foregroundStyle(Anvil.text)
                                        .lineLimit(2)
                                    if !chat.project.isEmpty {
                                        Text(chat.project).font(.inter(12)).foregroundStyle(Anvil.text3)
                                    }
                                }
                                Spacer(minLength: 8)
                                Circle().fill(chat.status.color).frame(width: 8, height: 8)
                                    .accessibilityLabel(chat.status.name)
                            }
                        }
                    }
                } header: {
                    SectionLabel(text: "On \(computer.name)")
                }
                .listRowBackground(Anvil.surface)
            }
            .anvilForm()
            .refreshable { computer.refresh() }
            .navigationTitle("Chats")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}

// MARK: - Pairing

/// "Your computer" where you choose a model, and in Settings: use it, or pair
/// with one.
struct ComputerCard: View {
    @Environment(Library.self) private var library
    @State private var pairing = false

    var body: some View {
        let computer = library.computer
        VStack(alignment: .leading, spacing: 10) {
            Label(computer.computer?.name ?? "Your computer", systemImage: "desktopcomputer")
                .font(.inter(16, semibold: true))
                .labelStyle(AccentIcon())
            Text(computer.computer == nil
                ? "Use Anvil on your computer from here: its bigger models, its projects and Developer mode. "
                    + "On the computer, open Anvil's Settings, Your phone, and show the QR code."
                : "Its models and projects, from here, at home or over Tailscale.")
                .font(.inter(14))
                .foregroundStyle(Anvil.text2)
            HStack(spacing: 10) {
                if computer.computer != nil {
                    Button("Use it") {
                        library.sidebar = false
                        computer.use()
                    }
                    .buttonStyle(PrimaryButton())
                }
                Button(computer.computer == nil ? "Pair…" : "Pair another…") { pairing = true }
                    .buttonStyle(SecondaryButton())
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .card(padding: 14, radius: 10)
        .sheet(isPresented: $pairing) { PairView(link: "") }
    }
}

/// Pairing: scan the QR code the computer shows, or paste its link.
struct PairView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State var link: String
    @State private var working = false
    @State private var problem: String?
    @State private var scanning = true

    /// The computer the link is for, once it's a link to pair with.
    private var computerName: String? {
        try? remoteLinkName(link: link)
    }

    var body: some View {
        NavigationStack {
            Form {
                if scanning && link.isEmpty {
                    Section {
                        QRScanner { found in
                            link = found
                            scanning = false
                        } failed: { _ in
                            scanning = false
                        }
                        .frame(height: 280)
                        .clipShape(RoundedRectangle(cornerRadius: 10))
                        .listRowInsets(EdgeInsets())
                    } footer: {
                        Text("On the computer: Anvil's Settings, Your phone, Pair a phone.")
                    }
                }
                Section {
                    TextField("anvil://pair?…", text: $link, axis: .vertical)
                        .font(.mono(13))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .lineLimit(1...4)
                    if let name = computerName {
                        Label("For \(name)", systemImage: "desktopcomputer")
                            .foregroundStyle(Anvil.text2)
                    }
                } header: {
                    SectionLabel(text: "Or paste its link")
                } footer: {
                    Text("This phone and the computer have to be on the same network, or both on Tailscale. "
                        + "The link works once, for ten minutes.")
                }
                .listRowBackground(Anvil.surface)
                if let problem {
                    Section {
                        Text(problem).foregroundStyle(Anvil.bad)
                    }
                    .listRowBackground(Anvil.surface)
                }
                Section {
                    Button {
                        pair()
                    } label: {
                        if working {
                            HStack {
                                ProgressView()
                                Text("Pairing…")
                            }
                        } else {
                            Text(computerName.map { "Pair with \($0)" } ?? "Pair")
                        }
                    }
                    .disabled(working || computerName == nil)
                }
                .listRowBackground(Anvil.surface)
            }
            .anvilForm()
            .navigationTitle("Pair with your computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(working)
                }
            }
            .interactiveDismissDisabled(working)
            .onChange(of: link) {
                problem = nil
                // A scanned or pasted link pairs at once.
                if computerName != nil && !working && !scanning {
                    pair()
                }
            }
        }
    }

    private func pair() {
        guard !working else {
            return
        }
        working = true
        problem = nil
        let link = link.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            do {
                try await library.computer.pair(link)
                library.sidebar = false
                dismiss()
            } catch {
                problem = message(error)
            }
            working = false
        }
    }
}

/// The camera, finding a QR code.
struct QRScanner: UIViewControllerRepresentable {
    let found: (String) -> Void
    let failed: (String) -> Void

    func makeUIViewController(context: Context) -> Scanner {
        let scanner = Scanner()
        scanner.found = found
        scanner.failed = failed
        return scanner
    }

    func updateUIViewController(_ scanner: Scanner, context: Context) {}

    final class Scanner: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
        var found: ((String) -> Void)?
        var failed: ((String) -> Void)?
        private let session = AVCaptureSession()
        private var preview: AVCaptureVideoPreviewLayer?
        private var done = false

        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = .black
            AVCaptureDevice.requestAccess(for: .video) { allowed in
                DispatchQueue.main.async {
                    if allowed {
                        self.start()
                    } else {
                        self.failed?("Anvil may not use the camera: paste the link instead.")
                    }
                }
            }
        }

        private func start() {
            guard let camera = AVCaptureDevice.default(for: .video),
                  let input = try? AVCaptureDeviceInput(device: camera),
                  session.canAddInput(input) else {
                failed?("There's no camera to scan with: paste the link instead.")
                return
            }
            session.addInput(input)
            let output = AVCaptureMetadataOutput()
            guard session.canAddOutput(output) else {
                failed?("The camera can't read QR codes: paste the link instead.")
                return
            }
            session.addOutput(output)
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            let preview = AVCaptureVideoPreviewLayer(session: session)
            preview.videoGravity = .resizeAspectFill
            preview.frame = view.layer.bounds
            view.layer.addSublayer(preview)
            self.preview = preview
            let session = session
            DispatchQueue.global(qos: .userInitiated).async { session.startRunning() }
        }

        override func viewDidLayoutSubviews() {
            super.viewDidLayoutSubviews()
            preview?.frame = view.layer.bounds
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            let session = session
            DispatchQueue.global(qos: .userInitiated).async { session.stopRunning() }
        }

        nonisolated func metadataOutput(
            _ output: AVCaptureMetadataOutput,
            didOutput objects: [AVMetadataObject],
            from connection: AVCaptureConnection
        ) {
            guard let code = objects.first as? AVMetadataMachineReadableCodeObject,
                  let text = code.stringValue,
                  text.hasPrefix("anvil://pair") else {
                return
            }
            // Its queue is the main one.
            MainActor.assumeIsolated { self.read(text) }
        }

        private func read(_ text: String) {
            guard !done else {
                return
            }
            done = true
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            let session = session
            DispatchQueue.global(qos: .userInitiated).async { session.stopRunning() }
            found?(text)
        }
    }
}

/// Settings: the computer you paired with, to use or forget.
struct ComputerSection: View {
    @Environment(Library.self) private var library
    /// Settings closes as the computer's screen comes.
    let using: () -> Void
    @State private var pairing = false
    @State private var forgetting = false

    var body: some View {
        let computer = library.computer
        Section {
            if let paired = computer.computer {
                dialogs(LabeledContent("Paired with", value: paired.name))
                Button("Use \(paired.name)") {
                    using()
                    library.sidebar = false
                    computer.use()
                }
                Button("Pair another…") { pairing = true }
                Button("Forget it", role: .destructive) { forgetting = true }
            } else {
                dialogs(Button("Pair…") { pairing = true })
            }
        } header: {
            SectionLabel(text: "Your computer")
        } footer: {
            Text("Use Anvil on your computer from here: its bigger models, its projects and Developer mode, "
                + "at home or over Tailscale. On the computer: Anvil's Settings, Your phone.")
        }
        .listRowBackground(Anvil.surface)
    }

    /// On one row: a Form's section would give each row its own.
    private func dialogs(_ row: some View) -> some View {
        let computer = library.computer
        return row
            .sheet(isPresented: $pairing) { PairView(link: "") }
            .confirmationDialog("Forget \(computer.computer?.name ?? "it")?", isPresented: $forgetting) {
                Button("Forget it", role: .destructive) { computer.forget() }
            } message: {
                Text("To use it again, pair again. Forget this phone on the computer too, in Anvil's Settings.")
            }
    }
}
