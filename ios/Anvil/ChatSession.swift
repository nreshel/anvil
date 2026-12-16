import Foundation
import Observation

/// A conversation with the loaded model. Replies stream in as they're written.
@Observable
@MainActor
final class ChatSession {
    struct Line: Identifiable {
        let id = UUID()
        let role: Role
        var text: String
        var thinking = ""
        /// "212 tokens, 24 tokens/s".
        var note: String?
    }

    var lines: [Line] = []
    var replying = false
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
    var instructions = "You are Anvil, a helpful assistant. You run entirely on this device, "
        + "so nothing said here leaves it. Answer clearly and briefly."
    private var stopper: Stop?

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

    func clear() {
        stop()
        lines = []
    }

    func stop() {
        stopper?.stop()
    }

    func send(_ text: String) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let model, !replying, !text.isEmpty else {
            return
        }
        lines.append(Line(role: .user, text: text))
        let conversation = [ChatMessage(role: .system, text: instructions)]
            + lines.map { ChatMessage(role: $0.role, text: $0.text) }
        lines.append(Line(role: .assistant, text: ""))
        let index = lines.count - 1
        let options = ReplyOptions(maxTokens: nil, temperature: nil, thinking: thinking)
        let stop = Stop()
        stopper = stop
        replying = true
        // Pieces arrive on the engine's thread, in order: the main queue keeps it.
        let listener = Listener(
            text: { piece in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.add(piece, at: index, thinking: false) }
                }
            },
            thinking: { piece in
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self.add(piece, at: index, thinking: true) }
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
                MainActor.assumeIsolated { self.finish(result, at: index) }
            }
        }
    }

    private func add(_ piece: String, at index: Int, thinking: Bool) {
        guard lines.indices.contains(index) else {
            return
        }
        if thinking {
            lines[index].thinking += piece
        } else {
            lines[index].text += piece
        }
    }

    private func finish(_ result: Result<Reply, Error>, at index: Int) {
        replying = false
        stopper = nil
        guard lines.indices.contains(index) else {
            return
        }
        switch result {
        case .success(let reply):
            lines[index].text = reply.text
            lines[index].thinking = reply.thinking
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
            lines[index].note = note.joined(separator: ", ")
        case .failure(let error):
            lines[index].note = message(error)
        }
    }
}

/// Hears a reply as the engine writes it.
final class Listener: ReplyListener {
    private let onText: @Sendable (String) -> Void
    private let onThinking: @Sendable (String) -> Void

    init(text: @escaping @Sendable (String) -> Void, thinking: @escaping @Sendable (String) -> Void) {
        onText = text
        onThinking = thinking
    }

    func text(piece: String) {
        onText(piece)
    }

    func thinking(piece: String) {
        onThinking(piece)
    }
}
