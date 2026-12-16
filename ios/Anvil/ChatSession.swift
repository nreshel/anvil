import Foundation
import Observation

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
        let answer: @Sendable (Bool) -> Void

        /// The button that says yes.
        var yes: String {
            switch title {
            case let title where title.hasPrefix("Remember"): "Remember"
            case let title where title.hasPrefix("Open"): "Open"
            case let title where title.hasPrefix("Search"): "Search"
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

    /// As on a computer: Chat talks; Ask reads the project and answers;
    /// Agent also changes its files, for you to review.
    enum Mode: String, CaseIterable, Identifiable {
        case chat, ask, agent

        var id: Self { self }

        var name: String {
            switch self {
            case .chat: "Chat"
            case .ask: "Ask"
            case .agent: "Agent"
            }
        }

        var icon: String {
            switch self {
            case .chat: "bubble.left"
            case .ask: "magnifyingglass"
            case .agent: "hammer"
            }
        }

        var explained: String {
            switch self {
            case .chat: "Talk: it doesn't see your project."
            case .ask: "It reads your project to answer, and changes nothing."
            case .agent: "It changes your project's files. You review them after."
            }
        }
    }

    struct Line: Identifiable, Codable {
        var id = UUID()
        let role: Role
        var text: String
        /// Yours: the files you attached to it.
        var files: [Attached] = []
        var thinking = ""
        /// What it looked up first: "Searching the web for “…”".
        var steps: [String] = []
        /// "212 tokens, 24 tokens/s".
        var note: String?
        /// Agent mode: the files it changed, to review.
        var changes: [Changed] = []
        /// Ask and Agent: the project it worked in.
        var project: UUID?

        init(role: Role, text: String) {
            self.role = role
            self.text = text
        }

        private enum Keys: String, CodingKey { case id, role, text, files, thinking, steps, note, changes, project }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: Keys.self)
            id = try values.decode(UUID.self, forKey: .id)
            role = try values.decode(String.self, forKey: .role) == "user" ? .user : .assistant
            text = try values.decode(String.self, forKey: .text)
            files = try values.decodeIfPresent([Attached].self, forKey: .files) ?? []
            thinking = try values.decodeIfPresent(String.self, forKey: .thinking) ?? ""
            steps = try values.decodeIfPresent([String].self, forKey: .steps) ?? []
            note = try values.decodeIfPresent(String.self, forKey: .note)
            changes = try values.decodeIfPresent([Changed].self, forKey: .changes) ?? []
            project = try values.decodeIfPresent(UUID.self, forKey: .project)
        }

        func encode(to encoder: Encoder) throws {
            var values = encoder.container(keyedBy: Keys.self)
            try values.encode(id, forKey: .id)
            try values.encode(role == .user ? "user" : "assistant", forKey: .role)
            try values.encode(text, forKey: .text)
            try values.encode(files, forKey: .files)
            try values.encode(thinking, forKey: .thinking)
            try values.encode(steps, forKey: .steps)
            try values.encodeIfPresent(note, forKey: .note)
            try values.encode(changes, forKey: .changes)
            try values.encodeIfPresent(project, forKey: .project)
        }
    }

    var lines: [Line] = []
    var replying = false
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
    /// What it knows about you, kept in `memory.md`: it reads it in every
    /// chat, and asks before it adds to it. On unless you switch it off.
    var memory = UserDefaults.standard.object(forKey: "memory") as? Bool ?? true {
        didSet { UserDefaults.standard.set(memory, forKey: "memory") }
    }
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

    init() {
        // The project you had open.
        let last = UserDefaults.standard.string(forKey: "project").flatMap(UUID.init(uuidString:))
        if let last, let project = Project.recent.first(where: { $0.id == last }) {
            open(project)
        }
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
        UserDefaults.standard.removeObject(forKey: "project")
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

    func stop() {
        stopper?.stop()
        // A reply that waits for you can't stop until you've answered.
        answer(false)
        respond("")
    }

    /// Your answer to the model's question. Nothing: stop.
    func respond(_ text: String) {
        let asked = inquiry
        inquiry = nil
        asked?.answer(text)
    }

    func answer(_ yes: Bool) {
        let asked = question
        question = nil
        asked?.answer(yes)
    }

    /// Takes the chat back to before `line`, yours, and gives it back, to
    /// change and send again.
    func rewind(to line: Line) -> Line? {
        guard !replying, line.role == .user, let index = lines.firstIndex(where: { $0.id == line.id }) else {
            return nil
        }
        lines.removeSubrange(index...)
        save()
        return line
    }

    /// The last answer again, written anew.
    func retry() {
        guard !replying, let index = lines.lastIndex(where: { $0.role == .user }) else {
            return
        }
        let (text, files) = (lines[index].text, lines[index].files)
        lines.removeSubrange(index...)
        send(text, files: files)
    }

    func send(_ text: String, files: [Attached] = []) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let model, !replying, !text.isEmpty else {
            return
        }
        var mine = Line(role: .user, text: text)
        mine.files = files
        lines.append(mine)
        if title == nil {
            title = Self.title(of: text)
        }
        let earlier = lines.dropLast().map { ChatMessage(role: $0.role, text: $0.text) }
        let conversation = [ChatMessage(role: .system, text: instructions)]
            + lines.map { ChatMessage(role: $0.role, text: $0.text) }
        var answer = Line(role: .assistant, text: "")
        // Ask and Agent work in the open project.
        let working = mode == .chat ? nil : folder
        if working != nil {
            answer.project = project?.id
        }
        lines.append(answer)
        save()
        let (id, chat) = (answer.id, chatID)
        if let working {
            work(text, files: files, earlier: earlier, in: working, model: model, answer: id, chat: chat)
            return
        }
        let options = ReplyOptions(
            maxTokens: nil,
            temperature: nil,
            thinking: thinking,
            web: web ? search : nil,
            memory: memory ? Folders.anvil.path : nil,
            attachments: files.map { Attachment(name: $0.name, text: $0.text) }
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
            looking: { what in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated {
                        if let index = self.lines.firstIndex(where: { $0.id == id }) {
                            self.lines[index].steps.append(what)
                        }
                    }
                }
            },
            ask: { title, detail, answer in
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
        let options = WorkOptions(
            thinking: thinking,
            web: web ? search : nil,
            edits: mode == .agent,
            attachments: files.map { Attachment(name: $0.name, text: $0.text) }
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
            step: { what in
                onMain {
                    if let index = self.lines.firstIndex(where: { $0.id == id }) {
                        self.lines[index].steps.append(what)
                    }
                }
            },
            ask: { title, detail, answer in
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
                text: work.summary, thinking: work.thinking, finish: work.finish, promptTokens: nil,
                cachedTokens: nil, generatedTokens: work.generatedTokens,
                tokensPerSecond: work.tokensPerSecond, secondsToFirstToken: nil, seconds: 0
            )
        }
        let changes = (try? result.get())?.changes.map { Changed(path: $0.path, before: $0.before) } ?? []
        finish(reply, for: id, in: chat) { line in
            line.changes = changes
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
        replying = false
        stopper = nil
        question = nil
        inquiry = nil
        if chat == chatID, let index = lines.firstIndex(where: { $0.id == id }) {
            Self.write(result, into: &lines[index])
            also(&lines[index])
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
            case .stopped: note.append("stopped")
            case .length: note.append("cut short: the conversation is full")
            case .done, .other: break
            }
            line.note = note.joined(separator: ", ")
        case .failure(let error):
            line.note = message(error)
        }
    }

    /// Keeps the chat on screen, unless it's empty.
    func save() {
        guard !lines.isEmpty else {
            SavedChat.delete(chatID)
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

    static func delete(_ id: UUID) {
        try? FileManager.default.removeItem(at: file(id))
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
    private let onLooking: @Sendable (String) -> Void
    private let onAsk: @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void

    init(
        text: @escaping @Sendable (String) -> Void,
        thinking: @escaping @Sendable (String) -> Void,
        looking: @escaping @Sendable (String) -> Void = { _ in },
        ask: @escaping @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void = { _, _, answer in
            answer(false)
        }
    ) {
        onText = text
        onThinking = thinking
        onLooking = looking
        onAsk = ask
    }

    /// Waits, on the reply's own thread, for your answer on screen.
    func ask(question: String, detail: String) -> Bool {
        let answer = Waiting(false)
        onAsk(question, detail) { answer.give($0) }
        return answer.wait()
    }

    func looking(what: String) {
        onLooking(what)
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
    private let onStep: @Sendable (String) -> Void
    private let onAsk: @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void
    private let onAnswer: @Sendable (String, @escaping @Sendable (String) -> Void) -> Void

    init(
        text: @escaping @Sendable (String) -> Void,
        thinking: @escaping @Sendable (String) -> Void,
        step: @escaping @Sendable (String) -> Void,
        ask: @escaping @Sendable (String, String, @escaping @Sendable (Bool) -> Void) -> Void,
        answer: @escaping @Sendable (String, @escaping @Sendable (String) -> Void) -> Void
    ) {
        onText = text
        onThinking = thinking
        onStep = step
        onAsk = ask
        onAnswer = answer
    }

    func text(piece: String) {
        onText(piece)
    }

    func thinking(piece: String) {
        onThinking(piece)
    }

    func step(what: String) {
        onStep(what)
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
