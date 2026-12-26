import Foundation
import Observation
import SwiftUI
import UIKit

/// A conversation with the loaded model. Replies stream in as they're written,
/// and every chat is kept, to go back to.
@Observable
@MainActor
final class ChatSession {
    /// A file you attached, as the model reads it.
    struct Attached: Codable, Hashable {
        var name: String
        var text: String
    }

    /// Something the assistant asks before it does it: "Remember this about
    /// you?". The reply waits for `answer`.
    struct Question: Identifiable {
        let id = UUID()
        let title: String
        let detail: String
        /// The yes button's words, when the asker gives them: your computer.
        var said: String? = nil
        let answer: @Sendable (Bool) -> Void

        /// The button that says yes.
        var yes: String {
            if let said {
                return said
            }
            return switch title {
            case let title where title.hasPrefix("Remember"): "Remember"
            case let title where title.hasPrefix("Open"): "Open"
            case let title where title.hasPrefix("Search"): "Search"
            case let title where title.hasPrefix("Add"): "Add"
            case let title where title.hasPrefix("Change"): "Change"
            case let title where title.hasPrefix("Keep going"): "Keep going"
            case let title where title.hasPrefix("Use"): "Use"
            case let title where title.hasPrefix("Connect"): "Connect"
            default: "Yes"
            }
        }
    }

    /// The model asks you something while it works: your answer, or
    /// nothing to stop it.
    struct Inquiry: Identifiable {
        let id = UUID()
        let question: String
        let answer: @Sendable (String) -> Void
    }

    /// A file Agent mode changed: what was in it before.
    struct Changed: Codable, Hashable {
        var path: String
        /// None: Agent mode made it.
        var before: String?
    }

    /// A step of the reply as a card, as the desktop shows it: "Read
    /// `a.txt`", its output, and whether it worked. Kept with the chat.
    struct Step: Codable, Hashable {
        var tool: String
        var verb: String
        var rest: String
        var meta: String
        var detail: String
        /// running, waiting, done or failed.
        var state: String

        init(_ card: Card) {
            tool = card.tool
            verb = card.verb
            rest = card.rest
            meta = card.meta
            detail = card.detail
            state = switch card.state {
            case .running: "running"
            case .waiting: "waiting"
            case .done: "done"
            case .failed: "failed"
            }
        }

        /// A step as an earlier version kept it: words alone.
        init(said: String) {
            tool = "note"
            verb = said
            rest = ""
            meta = ""
            detail = ""
            state = "done"
        }
    }

    /// How the last reply used the model: for the line under the message box.
    struct Usage {
        var read: UInt32?
        var cached: UInt32?
        var written: UInt32?
        var speed: Double?
    }

    /// What a chat waits for, as the desktop's chat list shows it.
    enum Status {
        case running, needsYou, readyToReview, done, stopped

        var name: String {
            switch self {
            case .running: "Running"
            case .needsYou: "Needs you"
            case .readyToReview: "Ready to review"
            case .done: "Done"
            case .stopped: "Stopped"
            }
        }

        var color: Color {
            switch self {
            case .running: Anvil.accent
            case .needsYou: Anvil.warn
            case .readyToReview: Anvil.info
            case .done: Anvil.good
            case .stopped: Anvil.bad
            }
        }
    }

    /// As on a computer: Chat talks; Ask reads the project and answers;
    /// Agent also changes its files, for you to review; Auto answers in words
    /// when they'll do, and works when they won't.
    enum Mode: String, CaseIterable, Identifiable {
        case chat, ask, agent, auto

        var id: Self { self }

        var name: String {
            switch self {
            case .chat: "Chat"
            case .ask: "Ask"
            case .agent: "Agent"
            case .auto: "Auto"
            }
        }

        var icon: String {
            switch self {
            case .chat: "bubble.left"
            case .ask: "magnifyingglass"
            case .agent: "hammer"
            case .auto: "sparkles"
            }
        }

        var explained: String {
            switch self {
            case .chat: "Talk: it doesn't see your project."
            case .ask: "It reads your project to answer, and changes nothing."
            case .agent: "It changes your project's files. You review them after."
            case .auto: "It answers in words when that's enough, and changes files when it's needed."
            }
        }
    }

    struct Line: Identifiable, Codable {
        var id = UUID()
        let role: Role
        var text: String
        /// Yours: the files you attached to it.
        var files: [Attached] = []
        /// Yours: the photos with it, as `Photos` keeps them.
        var photos: [String] = []
        var thinking = ""
        /// What it did on the way: searched the web, read a file, changed one.
        var cards: [Step] = []
        /// "212 tokens, 24 tokens/s", or what went wrong.
        var note: String?
        /// How it ended: done, stopped, length or failed. None while it's
        /// written, and in chats kept before there was this.
        var outcome: String?
        /// Agent mode: the files it changed, to review.
        var changes: [Changed] = []
        /// You looked at its changes.
        var reviewed = false
        /// Ask and Agent: the project it worked in.
        var project: UUID?

        init(role: Role, text: String) {
            self.role = role
            self.text = text
        }

        private enum Keys: String, CodingKey {
            case id, role, text, files, photos, thinking, steps, cards, note, outcome, changes, reviewed, project
        }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: Keys.self)
            id = try values.decode(UUID.self, forKey: .id)
            role = try values.decode(String.self, forKey: .role) == "user" ? .user : .assistant
            text = try values.decode(String.self, forKey: .text)
            files = try values.decodeIfPresent([Attached].self, forKey: .files) ?? []
            photos = try values.decodeIfPresent([String].self, forKey: .photos) ?? []
            thinking = try values.decodeIfPresent(String.self, forKey: .thinking) ?? ""
            let said = try values.decodeIfPresent([String].self, forKey: .steps) ?? []
            cards = try values.decodeIfPresent([Step].self, forKey: .cards) ?? said.map(Step.init(said:))
            note = try values.decodeIfPresent(String.self, forKey: .note)
            outcome = try values.decodeIfPresent(String.self, forKey: .outcome)
            changes = try values.decodeIfPresent([Changed].self, forKey: .changes) ?? []
            reviewed = try values.decodeIfPresent(Bool.self, forKey: .reviewed) ?? false
            project = try values.decodeIfPresent(UUID.self, forKey: .project)
        }

        func encode(to encoder: Encoder) throws {
            var values = encoder.container(keyedBy: Keys.self)
            try values.encode(id, forKey: .id)
            try values.encode(role == .user ? "user" : "assistant", forKey: .role)
            try values.encode(text, forKey: .text)
            try values.encode(files, forKey: .files)
            if !photos.isEmpty {
                try values.encode(photos, forKey: .photos)
            }
            try values.encode(thinking, forKey: .thinking)
            try values.encode(cards, forKey: .cards)
            try values.encodeIfPresent(note, forKey: .note)
            try values.encodeIfPresent(outcome, forKey: .outcome)
            try values.encode(changes, forKey: .changes)
            try values.encode(reviewed, forKey: .reviewed)
            try values.encodeIfPresent(project, forKey: .project)
        }
    }

    var lines: [Line] = []
    var replying = false
    /// The last reply's tokens and speed.
    private(set) var usage: Usage?
    /// The plugins, and which are on.
    let plugins = PluginShelf()
    /// The folders it may answer from.
    let documents = DocumentFolders()
    /// The chat on screen, as it's kept.
    private(set) var chatID = UUID()
    private(set) var title: String?
    private(set) var model: Model?
    private(set) var name: String?
    private(set) var details: ModelDetails?
    /// How hard it thinks: one of `details.thinking`, or nil for the model's
    /// own default. Remembered for each model.
    var thinking: String? {
        didSet {
            if let name {
                UserDefaults.standard.set(thinking, forKey: "thinking.\(name)")
            }
        }
    }
    static let usualInstructions = "You are Anvil, a helpful assistant. You run entirely on this "
        + "device, so nothing said here leaves it. Answer clearly and briefly."
    /// What the model is told before every chat. Yours to change in Settings.
    var instructions = UserDefaults.standard.string(forKey: "instructions") ?? usualInstructions {
        didSet { UserDefaults.standard.set(instructions, forKey: "instructions") }
    }
    /// Look things up on the web before answering, with this search: from
    /// your next message on. Off unless you switch it on.
    var web = UserDefaults.standard.bool(forKey: "web") {
        didSet { UserDefaults.standard.set(web, forKey: "web") }
    }
    var search: Search = UserDefaults.standard.string(forKey: "search") == "parallel" ? .parallel : .exa {
        didSet { UserDefaults.standard.set(search == .parallel ? "parallel" : "exa", forKey: "search") }
    }
    /// Your own key for the search service, if you gave one: more searches.
    var webKey: String? { Keychain.get(search.account) }
    /// Ask and Agent stop and ask after this many steps, as on a computer.
    var steps = UserDefaults.standard.object(forKey: "steps") as? Int ?? 24 {
        didSet { UserDefaults.standard.set(steps, forKey: "steps") }
    }
    /// What it knows about you, kept in `memory.md`: it reads it in every
    /// chat, and asks before it adds to it. On unless you switch it off.
    var memory = UserDefaults.standard.object(forKey: "memory") as? Bool ?? true {
        didSet { UserDefaults.standard.set(memory, forKey: "memory") }
    }
    /// What's in the message box while the model is loaded again or changed:
    /// the box isn't on screen then.
    @ObservationIgnored var held: (text: String, files: [Attached])?
    /// What the assistant is waiting for you to answer.
    private(set) var question: Question?
    /// What the model asked you, in Ask or Agent.
    private(set) var inquiry: Inquiry?
    private var stopper: Stop?
    /// Ask and Agent, as on a computer. Off unless you switch it on.
    var developer = UserDefaults.standard.bool(forKey: "developer") {
        didSet {
            UserDefaults.standard.set(developer, forKey: "developer")
            if !developer {
                mode = .chat
            }
        }
    }
    var mode = Mode(rawValue: UserDefaults.standard.string(forKey: "mode") ?? "") ?? .chat {
        didSet { UserDefaults.standard.set(mode.rawValue, forKey: "mode") }
    }
    /// The project Ask and Agent work in, and where it is.
    private(set) var project: Project?
    private(set) var folder: URL?
    /// Its files, with / between folders: to pin one with `@`.
    private(set) var files: [String] = []

    /// What a hot device or Low Power Mode eases now (`easing`), to show by
    /// the message box. Empty when nothing is.
    private(set) var eased = ""
    @ObservationIgnored private var watchers: [NSObjectProtocol] = []

    init() {
        // Heat and Low Power Mode change while the app is open.
        let center = NotificationCenter.default
        for name in [ProcessInfo.thermalStateDidChangeNotification, .NSProcessInfoPowerStateDidChange] {
            watchers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { _ = self?.easingNow() }
            })
        }
        _ = easingNow()
        // The project you had open.
        let last = UserDefaults.standard.string(forKey: "project").flatMap(UUID.init(uuidString:))
        if let last, let project = Project.recent.first(where: { $0.id == last }) {
            open(project)
        }
    }

    /// How to reply now, with the device as warm as it is; `eased` says so.
    private func easingNow() -> Easing {
        let now = easing(
            heat: Device.heatLevel,
            lowPower: Device.lowPower,
            chosen: thinking,
            levels: details?.thinking ?? []
        )
        eased = now.note
        return now
    }

    /// Opens a project, for Ask and Agent: false if it can't be.
    @discardableResult
    func open(_ project: Project) -> Bool {
        guard let url = project.open() else {
            return false
        }
        closeProject()
        self.project = project
        folder = url
        listFiles()
        Project.recent = [project] + Project.recent.filter { $0.id != project.id }.prefix(11)
        UserDefaults.standard.set(project.id.uuidString, forKey: "project")
        return true
    }

    func closeProject() {
        if let project, let folder {
            project.close(folder)
        }
        project = nil
        folder = nil
        files = []
        UserDefaults.standard.removeObject(forKey: "project")
    }

    /// Reads the project's files again, off the main thread.
    func listFiles() {
        guard let folder else {
            files = []
            return
        }
        Task.detached(priority: .utility) {
            let found = Self.walk(folder)
            await MainActor.run {
                if self.folder == folder {
                    self.files = found
                }
            }
        }
    }

    /// Up to `most` files in `root`, without hidden ones or what builds make.
    nonisolated static func walk(_ root: URL, most: Int = 4000) -> [String] {
        let skipped: Set<String> = ["node_modules", "target", "build", "dist", "DerivedData", "Pods", "__pycache__"]
        // /var is /private/var: the walk may name either.
        let base = root.resolvingSymlinksInPath().path
        guard let walker = FileManager.default.enumerator(
            at: root, includingPropertiesForKeys: [.isDirectoryKey], options: [.skipsHiddenFiles]
        ) else {
            return []
        }
        var found: [String] = []
        for case let url as URL in walker {
            let folder = (try? url.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory ?? false
            if folder {
                if skipped.contains(url.lastPathComponent) {
                    walker.skipDescendants()
                }
                continue
            }
            let path = url.resolvingSymlinksInPath().path
            guard path.hasPrefix(base + "/") else {
                continue
            }
            found.append(String(path.dropFirst(base.count + 1)))
            if found.count >= most {
                break
            }
        }
        return found
    }

    /// The word after `@` you're typing, if you are.
    static func mention(in text: String) -> String? {
        guard let last = text.last, !last.isWhitespace,
              let word = text.split(whereSeparator: \.isWhitespace).last, word.hasPrefix("@"), word.count > 1 else {
            return nil
        }
        return String(word.dropFirst())
    }

    /// Up to `most` files with `partial` in their path, names that start
    /// with it first: as the desktop suggests them.
    static func suggest(_ files: [String], _ partial: String, most: Int = 6) -> [String] {
        let partial = partial.lowercased()
        let found = files.filter { $0.lowercased().contains(partial) }
        let starts = { (path: String) in
            (path.split(separator: "/").last.map(String.init) ?? path).lowercased().hasPrefix(partial)
        }
        return Array((found.filter(starts) + found.filter { !starts($0) }).prefix(most))
    }

    /// The text with the `@` word you're typing made `@path `.
    static func complete(_ text: String, with path: String) -> String {
        guard let at = text.lastIndex(of: "@") else {
            return text
        }
        return String(text[..<at]) + "@" + path + " "
    }

    func use(_ model: Model, named name: String) {
        self.model = model
        self.name = name
        let details = model.details()
        self.details = details
        let saved = UserDefaults.standard.string(forKey: "thinking.\(name)")
        thinking = saved.flatMap { details.thinking.contains($0) ? $0 : nil }
    }

    func unload() {
        stop()
        model = nil
        name = nil
        details = nil
        thinking = nil
    }

    /// A new, empty chat. The one before is kept.
    func clear() {
        stop()
        lines = []
        chatID = UUID()
        title = nil
    }

    /// Back to a kept chat.
    func open(_ chat: SavedChat) {
        stop()
        chatID = chat.id
        title = chat.title
        lines = chat.lines
    }

    /// The answer being written here, while it thinks, can be told to stop
    /// thinking and answer.
    func canAnswerNow(_ id: UUID) -> Bool {
        replying && stopper != nil && lines.last?.id == id
    }

    /// Ends the thinking where it is: the model answers with what it has.
    func answerNow() {
        stopper?.answerNow()
    }

    func stop() {
        stopper?.stop()
        // A reply that waits for you can't stop until you've answered.
        answer(false)
        respond("")
    }

    // MARK: Leaving Anvil

    /// The answer that stopped because you left Anvil, to go on with when
    /// you're back.
    private var pausedAnswer: UUID?
    /// The moment iOS gives Anvil to stop it cleanly.
    private var leaving: UIBackgroundTaskIdentifier = .invalid

    /// You left Anvil. iOS lets no app use the GPU in the background, so the
    /// answer stops where it is, and goes on when you're back. One that waits
    /// for your yes uses nothing meanwhile: it just waits.
    func pause() {
        guard replying, question == nil, inquiry == nil,
              let last = lines.last, last.role == .assistant else {
            return
        }
        pausedAnswer = last.id
        leaving = UIApplication.shared.beginBackgroundTask(withName: "Pause the answer") {
            MainActor.assumeIsolated { self.letGo() }
        }
        stopper?.stop()
    }

    /// You're back: an answer that stopped as you left is written again.
    /// What it read is still in the model's memory, so that's quick. Work in
    /// a project goes on when you say so: it may have changed files.
    func resume() {
        guard let id = pausedAnswer, !replying else {
            return
        }
        pausedAnswer = nil
        guard let last = lines.last, last.id == id, last.outcome == "stopped", last.project == nil else {
            return
        }
        retry()
    }

    private func letGo() {
        if leaving != .invalid {
            UIApplication.shared.endBackgroundTask(leaving)
            leaving = .invalid
        }
    }

    /// Your answer to the model's question. Nothing: stop.
    func respond(_ text: String) {
        let asked = inquiry
        inquiry = nil
        asked?.answer(text)
    }

    /// `always`: a plugin's tool doesn't ask again, as on a computer; nor
    /// does remembering.
    func answer(_ yes: Bool, always: Bool = false) {
        let asked = question
        question = nil
        if always, let asked {
            if asked.title == Self.rememberQuestion {
                remembersFreely = true
            } else {
                alwaysAllowed = Array(Set(alwaysAllowed + [Self.tool(of: asked.detail)])).sorted()
            }
        }
        asked?.answer(yes)
    }

    /// What a plugin's tool asks.
    nonisolated static let toolQuestion = "Use this tool?"
    /// What remembering asks.
    nonisolated static let rememberQuestion = "Remember this about you?"
    private nonisolated static let remembersFreelyKey = "memory.without asking"

    /// Anvil adds to what it knows about you without asking.
    var remembersFreely = UserDefaults.standard.bool(forKey: "memory.without asking") {
        didSet { UserDefaults.standard.set(remembersFreely, forKey: Self.remembersFreelyKey) }
    }

    /// Plugin tools you said to always allow, as "Ask question from deepwiki".
    var alwaysAllowed = UserDefaults.standard.stringArray(forKey: "plugins.always") ?? [] {
        didSet { UserDefaults.standard.set(alwaysAllowed, forKey: "plugins.always") }
    }

    /// The tool a question is about: the first line of its detail.
    nonisolated static func tool(of detail: String) -> String {
        String(detail.split(separator: "\n", maxSplits: 1).first ?? "")
    }

    /// A plugin's tool you always allow: it doesn't ask. Read on the thread
    /// that asks.
    nonisolated static func allowed(_ title: String, _ detail: String) -> Bool {
        if title == rememberQuestion {
            return UserDefaults.standard.bool(forKey: remembersFreelyKey)
        }
        return title == toolQuestion
            && (UserDefaults.standard.stringArray(forKey: "plugins.always") ?? []).contains(tool(of: detail))
    }

    /// Takes the chat back to before `line`, yours, and gives it back, to
    /// change and send again.
    func rewind(to line: Line) -> Line? {
        guard !replying, line.role == .user, let index = lines.firstIndex(where: { $0.id == line.id }) else {
            return nil
        }
        lines.removeSubrange(index...)
        // Its photos go back to the box with it.
        save(keeping: line.photos)
        return line
    }

    /// The last answer again, written anew.
    func retry() {
        guard !replying, let index = lines.lastIndex(where: { $0.role == .user }) else {
            return
        }
        let (text, files, photos) = (lines[index].text, lines[index].files, lines[index].photos)
        lines.removeSubrange(index...)
        send(text, files: files, photos: photos)
    }

    /// The loaded model can see photos, in Chat. Ask and Agent work from
    /// words.
    var sees: Bool {
        details?.sees == true && (!developer || mode == .chat)
    }

    /// The message was said in a conversation: its answer is heard, so it's
    /// a short one.
    @ObservationIgnored private var heard = false

    func send(_ text: String, files: [Attached] = [], photos: [String] = [], heard: Bool = false) {
        self.heard = heard
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let model, !replying, !text.isEmpty || !photos.isEmpty || !files.isEmpty else {
            return
        }
        let asked = Self.asked(text, files: files)
        var mine = Line(role: .user, text: text)
        mine.files = files
        mine.photos = photos
        lines.append(mine)
        if title == nil {
            title = Self.title(of: text.isEmpty ? files.first?.name ?? "Photo" : text)
        }
        let earlier = lines.dropLast().map { ChatMessage(role: $0.role, text: $0.text) }
        // A model that doesn't see gets the words: it may be one you switched
        // to after the photos.
        let sees = sees
        let conversation = [ChatMessage(role: .system, text: instructions)]
            + lines.map { line in
                ChatMessage(
                    role: line.role, text: line.id == mine.id ? asked : line.text,
                    pictures: sees ? line.photos.compactMap(Photos.data) : []
                )
            }
        var answer = Line(role: .assistant, text: "")
        // Ask and Agent work in the open project: Scratch if there's none.
        if mode != .chat, project == nil, let scratch = try? Project.scratch() {
            open(scratch)
        }
        let working = mode == .chat ? nil : folder
        if working != nil {
            answer.project = project?.id
        }
        lines.append(answer)
        save()
        let (id, chat) = (answer.id, chatID)
        if let working {
            work(asked, files: files, earlier: earlier, in: working, model: model, answer: id, chat: chat)
            return
        }
        let eased = easingNow()
        let options = ReplyOptions(
            maxTokens: eased.maxTokens,
            temperature: nil,
            thinking: eased.thinking,
            web: web ? search : nil,
            memory: memory ? Folders.anvil.path : nil,
            attachments: files.map { Attachment(name: $0.name, text: $0.text) },
            plugins: plugins.options,
            webKey: web ? webKey : nil,
            documents: documents.folders.isEmpty ? nil : documents.library,
            heard: heard,
            flashcards: Folders.anvil.path
        )
        let stop = Stop()
        stopper = stop
        replying = true
        // Pieces arrive on the engine's thread, in order: the main queue keeps it.
        let listener = Listener(
            text: { piece in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.add(piece, to: id, thinking: false) }
                }
            },
            thinking: { piece in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.add(piece, to: id, thinking: true) }
                }
            },
            card: { index, card in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.put(card, at: Int(index), in: id) }
                }
            },
            ask: { title, detail, answer in
                if ChatSession.allowed(title, detail) {
                    answer(true)
                    return
                }
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        self.question = Question(title: title, detail: detail, answer: answer)
                    }
                }
            }
        )
        Task.detached(priority: .userInitiated) {
            let result = Result {
                try model.reply(
                    conversation: conversation,
                    options: options,
                    listener: listener,
                    stop: stop
                )
            }
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self.finish(result, for: id, in: chat) }
            }
        }
    }

    /// Ask and Agent: the model works in the project, as on a computer.
    private func work(
        _ task: String, files: [Attached], earlier: [ChatMessage], in folder: URL, model: Model,
        answer id: UUID, chat: UUID
    ) {
        // A task's steps write files: they stay as long as they need.
        let options = WorkOptions(
            thinking: easingNow().thinking,
            web: web ? search : nil,
            edits: mode == .agent || mode == .auto,
            attachments: files.map { Attachment(name: $0.name, text: $0.text) },
            plugins: plugins.options,
            auto: mode == .auto,
            webKey: web ? webKey : nil,
            maxSteps: UInt32(max(steps, 1)),
            heard: heard,
            flashcards: Folders.anvil.path
        )
        let stop = Stop()
        stopper = stop
        replying = true
        let onMain: @Sendable (@escaping @MainActor () -> Void) -> Void = { act in
            DispatchQueue.main.async { MainActor.assumeIsolated { act() } }
        }
        let worker = Worker(
            text: { piece in onMain { self.add(piece, to: id, thinking: false) } },
            thinking: { piece in onMain { self.add(piece, to: id, thinking: true) } },
            card: { index, card in onMain { self.put(card, at: Int(index), in: id) } },
            ask: { title, detail, answer in
                if ChatSession.allowed(title, detail) {
                    answer(true)
                    return
                }
                onMain { self.question = Question(title: title, detail: detail, answer: answer) }
            },
            answer: { question, answer in
                onMain { self.inquiry = Inquiry(question: question, answer: answer) }
            }
        )
        let path = folder.path
        Task.detached(priority: .userInitiated) {
            let result = Result {
                try model.work(
                    folder: path, task: task, conversation: earlier, options: options,
                    listener: worker, stop: stop
                )
            }
            onMain { self.finish(result, for: id, in: chat) }
        }
    }

    private func finish(_ result: Result<Work, Error>, for id: UUID, in chat: UUID) {
        let reply = result.map { work in
            Reply(
                text: work.summary, thinking: work.thinking, finish: work.finish, promptTokens: work.promptTokens,
                cachedTokens: work.cachedTokens, generatedTokens: work.generatedTokens,
                tokensPerSecond: work.tokensPerSecond, secondsToFirstToken: nil, seconds: 0
            )
        }
        let changes = (try? result.get())?.changes.map { Changed(path: $0.path, before: $0.before) } ?? []
        finish(reply, for: id, in: chat) { line in
            line.changes = changes
        }
    }

    /// A card, new or changed.
    private func put(_ card: Card, at index: Int, in id: UUID) {
        guard let line = lines.firstIndex(where: { $0.id == id }) else {
            return
        }
        let step = Step(card)
        if index < lines[line].cards.count {
            lines[line].cards[index] = step
        } else {
            lines[line].cards.append(step)
        }
    }

    private func add(_ piece: String, to id: UUID, thinking: Bool) {
        guard let index = lines.firstIndex(where: { $0.id == id }) else {
            return
        }
        if thinking {
            lines[index].thinking += piece
        } else {
            lines[index].text += piece
        }
    }

    private func finish(
        _ result: Result<Reply, Error>, for id: UUID, in chat: UUID,
        also: (inout Line) -> Void = { _ in }
    ) {
        defer { letGo() }
        replying = false
        stopper = nil
        question = nil
        inquiry = nil
        // The model may have made one, with your yes, or a new file.
        plugins.refresh()
        if folder != nil {
            listFiles()
        }
        if case .success(let reply) = result {
            usage = Usage(
                read: reply.promptTokens, cached: reply.cachedTokens, written: reply.generatedTokens,
                speed: reply.tokensPerSecond
            )
        }
        if chat == chatID, let index = lines.firstIndex(where: { $0.id == id }) {
            Self.write(result, into: &lines[index])
            also(&lines[index])
            if pausedAnswer == id, lines[index].outcome == "stopped" {
                lines[index].note = lines[index].project == nil
                    ? "paused while you were away"
                    : "paused while you were away: say go on"
            }
            save()
        } else if var kept = SavedChat.load(chat), let index = kept.lines.firstIndex(where: { $0.id == id }) {
            // You went to another chat meanwhile: the answer goes with its own.
            Self.write(result, into: &kept.lines[index])
            also(&kept.lines[index])
            kept.save()
        }
    }

    private static func write(_ result: Result<Reply, Error>, into line: inout Line) {
        switch result {
        case .success(let reply):
            line.text = reply.text
            line.thinking = reply.thinking
            var note: [String] = []
            if let tokens = reply.generatedTokens {
                note.append("\(tokens) tokens")
            }
            if let speed = reply.tokensPerSecond {
                note.append(String(format: "%.0f tokens/s", speed))
            }
            switch reply.finish {
            case .stopped:
                note.append("stopped")
                line.outcome = "stopped"
            case .length:
                // Work ends so only at the steps you allow.
                note.append(line.project == nil ? "cut short: the conversation is full" : "out of steps")
                line.outcome = "length"
            case .done, .other:
                line.outcome = "done"
            }
            line.note = note.joined(separator: ", ")
        case .failure(let error):
            line.note = message(error)
            line.outcome = "failed"
        }
        // A step still going when it ended didn't finish, nor did the plan:
        // its steps get their checkmarks only when the work is done.
        for index in line.cards.indices where ["running", "waiting"].contains(line.cards[index].state) {
            line.cards[index].state = "failed"
        }
    }

    /// You looked at a line's changes.
    func reviewed(_ id: UUID) {
        if let index = lines.firstIndex(where: { $0.id == id }), !lines[index].reviewed {
            lines[index].reviewed = true
            save()
        }
    }

    /// What the chat on screen waits for, if anything.
    var status: Status? {
        if replying {
            return question != nil || inquiry != nil ? .needsYou : .running
        }
        return Self.status(of: lines)
    }

    /// What a kept chat waits for: its last answer's changes to review, or
    /// how its work ended. None for a conversation.
    static func status(of lines: [Line]) -> Status? {
        guard let last = lines.last, last.role == .assistant else {
            return nil
        }
        if !last.changes.isEmpty && !last.reviewed {
            return .readyToReview
        }
        switch last.outcome {
        case "stopped", "failed": return .stopped
        case "done", "length": return last.project == nil ? nil : .done
        default: return nil
        }
    }

    /// Keeps the chat on screen, unless it's empty. Photos it no longer has
    /// are deleted, but for `photos`.
    func save(keeping photos: [String] = []) {
        SavedChat.forgetPhotos(of: chatID, keeping: lines.flatMap(\.photos) + photos)
        guard !lines.isEmpty else {
            SavedChat.delete(chatID, keeping: photos)
            return
        }
        SavedChat(id: chatID, title: title ?? "Chat", updated: Date(), lines: lines).save()
    }

    func rename(to title: String) {
        let title = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else {
            return
        }
        self.title = title
        save()
    }

    /// What the model is asked: your words, or, for files sent without any,
    /// what they say.
    static func asked(_ text: String, files: [Attached]) -> String {
        guard text.isEmpty, !files.isEmpty else {
            return text
        }
        return files.count == 1 ? "What does the attached file say?" : "What do the attached files say?"
    }

    /// The start of your first message, as a chat's name.
    static func title(of text: String) -> String {
        let line = text.split(whereSeparator: \.isNewline).first.map(String.init) ?? text
        return line.count > 48 ? String(line.prefix(47)) + "…" : line
    }
}

/// A chat as it's kept: Application Support/Anvil/chats, one file each. None
/// of it leaves the device.
struct SavedChat: Codable, Identifiable {
    var id: UUID
    var title: String
    var updated: Date
    var lines: [ChatSession.Line]

    static var folder: URL { Folders.anvil.appendingPathComponent("chats", isDirectory: true) }

    private static func file(_ id: UUID) -> URL {
        folder.appendingPathComponent("\(id.uuidString).json")
    }

    func save() {
        try? FileManager.default.createDirectory(at: Self.folder, withIntermediateDirectories: true)
        if let data = try? JSONEncoder().encode(self) {
            try? data.write(to: Self.file(id), options: .atomic)
        }
    }

    static func load(_ id: UUID) -> SavedChat? {
        (try? Data(contentsOf: file(id))).flatMap { try? JSONDecoder().decode(SavedChat.self, from: $0) }
    }

    static func delete(_ id: UUID, keeping photos: [String] = []) {
        forgetPhotos(of: id, keeping: photos)
        try? FileManager.default.removeItem(at: file(id))
    }

    /// The photos of the chat as it was kept, but for `photos`: after you
    /// deleted it, or took it back to before them.
    static func forgetPhotos(of id: UUID, keeping photos: [String]) {
        guard let kept = load(id) else {
            return
        }
        let still = Set(photos)
        Photos.forget(kept.lines.flatMap(\.photos).filter { !still.contains($0) })
    }

    /// The chat as Markdown, to share.
    var markdown: String {
        var text = "# \(title)\n"
        for line in lines {
            let who = line.role == .user ? "You" : "Anvil"
            text += "\n**\(who):**"
            if !line.files.isEmpty {
                text += " (attached: \(line.files.map(\.name).joined(separator: ", ")))"
            }
            if !line.photos.isEmpty {
                text += line.photos.count == 1 ? " (a photo)" : " (\(line.photos.count) photos)"
            }
            text += "\n\n\(line.text)\n"
        }
        return text
    }

    /// Whether `words` are in its name or anywhere in it.
    func contains(_ words: String) -> Bool {
        let words = words.trimmingCharacters(in: .whitespaces)
        return words.isEmpty || title.localizedCaseInsensitiveContains(words)
            || lines.contains { $0.text.localizedCaseInsensitiveContains(words) }
    }

    /// Every kept chat, the latest first.
    static func all() -> [SavedChat] {
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        return files
            .filter { $0.pathExtension == "json" }
            .compactMap { try? JSONDecoder().decode(SavedChat.self, from: Data(contentsOf: $0)) }
            .sorted { $0.updated > $1.updated }
    }
}

/// Hears a reply as the engine writes it.
final class Listener: ReplyListener {
    private let onText: @Sendable (String) -> Void
    private let onThinking: @Sendable (String) -> Void
    private let onCard: @Sendable (UInt32, Card) -> Void
    private let onAsk: @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void

    init(
        text: @escaping @Sendable (String) -> Void,
        thinking: @escaping @Sendable (String) -> Void,
        card: @escaping @Sendable (UInt32, Card) -> Void = { _, _ in },
        ask: @escaping @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void = { _, _, answer in
            answer(false)
        }
    ) {
        onText = text
        onThinking = thinking
        onCard = card
        onAsk = ask
    }

    /// Waits, on the reply's own thread, for your answer on screen.
    func ask(question: String, detail: String) -> Bool {
        let answer = Waiting(false)
        onAsk(question, detail) { answer.give($0) }
        return answer.wait()
    }

    func card(index: UInt32, card: Card) {
        onCard(index, card)
    }

    func text(piece: String) {
        onText(piece)
    }

    func thinking(piece: String) {
        onThinking(piece)
    }
}

/// Hears Ask and Agent as they work.
final class Worker: WorkListener {
    private let onText: @Sendable (String) -> Void
    private let onThinking: @Sendable (String) -> Void
    private let onCard: @Sendable (UInt32, Card) -> Void
    private let onAsk: @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void
    private let onAnswer: @Sendable (String, @escaping @Sendable (String) -> Void) -> Void

    init(
        text: @escaping @Sendable (String) -> Void,
        thinking: @escaping @Sendable (String) -> Void,
        card: @escaping @Sendable (UInt32, Card) -> Void,
        ask: @escaping @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void,
        answer: @escaping @Sendable (String, @escaping @Sendable (String) -> Void) -> Void
    ) {
        onText = text
        onThinking = thinking
        onCard = card
        onAsk = ask
        onAnswer = answer
    }

    func text(piece: String) {
        onText(piece)
    }

    func thinking(piece: String) {
        onThinking(piece)
    }

    func card(index: UInt32, card: Card) {
        onCard(index, card)
    }

    func ask(question: String, detail: String) -> Bool {
        let answer = Waiting(false)
        onAsk(question, detail) { answer.give($0) }
        return answer.wait()
    }

    func answer(question: String) -> String {
        let answer = Waiting("")
        onAnswer(question) { answer.give($0) }
        return answer.wait()
    }
}

/// An answer the engine's thread waits for, given on screen.
final class Waiting<Value>: @unchecked Sendable {
    private let done = DispatchSemaphore(value: 0)
    private var value: Value

    init(_ value: Value) {
        self.value = value
    }

    func give(_ value: Value) {
        self.value = value
        done.signal()
    }

    func wait() -> Value {
        done.wait()
        return value
    }
}
