import SwiftUI
import UIKit

/// Talking with the loaded model.
struct ChatView: View {
    @Environment(Library.self) private var library
    @State private var draft = ""
    @State private var showingChats = false
    @State private var showingSettings = false
    @State private var askingWeb = false
    @AppStorage("web.explained") private var webExplained = false
    @FocusState private var typing: Bool

    private var chat: ChatSession { library.chat }

    var body: some View {
        ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if chat.lines.isEmpty {
                        intro
                    }
                    ForEach(chat.lines) { line in
                        Bubble(line: line)
                            .id(line.id)
                            .contextMenu { actions(for: line) }
                    }
                }
                .padding()
            }
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: chat.lines.last?.text) {
                if let last = chat.lines.last {
                    scroll.scrollTo(last.id, anchor: .bottom)
                }
            }
        }
        .safeAreaInset(edge: .bottom) { composer }
        .navigationTitle(chat.title ?? chat.name ?? "Anvil")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button("Chats", systemImage: "list.bullet") { showingChats = true }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let details = chat.details, details.thinking.count >= 2 {
                    thinking(details)
                }
                Button("New chat", systemImage: "square.and.pencil") { chat.clear() }
                    .disabled(chat.lines.isEmpty)
                Button("Settings", systemImage: "gearshape") { showingSettings = true }
            }
        }
        .sheet(isPresented: $showingChats) { ChatsView() }
        .sheet(isPresented: $showingSettings) { SettingsView() }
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

    /// What you should know before the first search.
    static func webText(_ search: Search) -> String {
        "Before it answers, the model can look things up. Its search words and the pages it "
            + "opens go to \(search.name) (\(search.site)), a company outside this phone. "
            + "Your chats stay here.\n\nThe globe switches it off again, and Settings has "
            + "another search service."
    }

    private var globe: some View {
        Button("Web search", systemImage: chat.web ? "globe.americas.fill" : "globe") {
            if chat.web {
                chat.web = false
            } else if webExplained {
                chat.web = true
            } else {
                askingWeb = true
            }
        }
        .labelStyle(.iconOnly)
        .font(.title2)
        .foregroundStyle(chat.web ? Color.accentColor : Color.secondary)
        .accessibilityValue(chat.web ? "On" : "Off")
        .padding(.bottom, 6)
    }

    @ViewBuilder
    private func actions(for line: ChatSession.Line) -> some View {
        Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = line.text }
        if line.role == .user {
            Button("Edit and send again", systemImage: "pencil") {
                if let text = chat.rewind(to: line) {
                    draft = text
                    typing = true
                }
            }
            .disabled(chat.replying)
        } else if line.id == chat.lines.last?.id {
            Button("Answer again", systemImage: "arrow.clockwise") { chat.retry() }
                .disabled(chat.replying)
        }
    }

    /// How hard the model thinks before it answers: off and on, or levels.
    private func thinking(_ details: ModelDetails) -> some View {
        let chosen = Binding(
            get: { chat.thinking ?? details.thinkingDefault ?? "" },
            set: { chat.thinking = $0 }
        )
        return Menu {
            Picker("Thinking", selection: chosen) {
                ForEach(details.thinking, id: \.self) { level in
                    Text(level.prefix(1).uppercased() + level.dropFirst()).tag(level)
                }
            }
        } label: {
            Label("Thinking", systemImage: chosen.wrappedValue == "off" ? "lightbulb.slash" : "lightbulb")
        }
        .disabled(chat.replying)
    }

    private var intro: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Ask anything.").font(.title2.bold())
            if let details = chat.details {
                Text("\(chat.name ?? "The model") runs on this device, with room for "
                    + "\(details.context) tokens of conversation. Your chats are kept here too.")
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.top, 40)
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 8) {
            globe
            TextField("Message", text: $draft, axis: .vertical)
                .lineLimit(1...6)
                .focused($typing)
                .padding(10)
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 18))
            if chat.replying {
                Button("Stop", systemImage: "stop.circle.fill") { chat.stop() }
                    .labelStyle(.iconOnly)
                    .font(.title)
            } else {
                Button("Send", systemImage: "arrow.up.circle.fill") {
                    chat.send(draft)
                    draft = ""
                }
                .labelStyle(.iconOnly)
                .font(.title)
                .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(.horizontal)
        .padding(.vertical, 8)
        .background(.bar)
    }
}

struct Bubble: View {
    let line: ChatSession.Line
    @State private var showThinking = false

    var body: some View {
        let mine = line.role == .user
        VStack(alignment: mine ? .trailing : .leading, spacing: 4) {
            ForEach(Array(line.steps.enumerated()), id: \.offset) { _, step in
                Label(step, systemImage: step.hasPrefix("Reading") ? "doc.text" : "globe")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            if !line.thinking.isEmpty {
                DisclosureGroup("Thinking", isExpanded: $showThinking) {
                    Text(line.thinking).font(.footnote).foregroundStyle(.secondary)
                }
                .font(.footnote)
            }
            if line.text.isEmpty && line.note == nil {
                ProgressView()
            } else if mine {
                Text(line.text)
                    .textSelection(.enabled)
                    .padding(10)
                    .background(Color.accentColor.opacity(0.2), in: RoundedRectangle(cornerRadius: 14))
            } else if !line.text.isEmpty {
                MarkdownView(text: line.text)
                    .textSelection(.enabled)
                    .padding(10)
                    .background(Color.secondary.opacity(0.12), in: RoundedRectangle(cornerRadius: 14))
            }
            if let note = line.note {
                Text(note).font(.caption).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: mine ? .trailing : .leading)
    }
}

/// The chats you've had, latest first. They stay on this device.
struct ChatsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var chats: [SavedChat] = []
    @State private var renaming: SavedChat?
    @State private var name = ""

    var body: some View {
        NavigationStack {
            List {
                ForEach(chats) { kept in
                    Button {
                        library.chat.open(kept)
                        dismiss()
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(kept.title).lineLimit(1).foregroundStyle(.primary)
                            Text(kept.updated, format: .relative(presentation: .named))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .swipeActions {
                        Button("Delete", systemImage: "trash", role: .destructive) { delete(kept) }
                    }
                    .contextMenu {
                        Button("Rename", systemImage: "pencil") {
                            name = kept.title
                            renaming = kept
                        }
                        Button("Delete", systemImage: "trash", role: .destructive) { delete(kept) }
                    }
                }
            }
            .overlay {
                if chats.isEmpty {
                    ContentUnavailableView(
                        "No chats yet", systemImage: "bubble.left.and.bubble.right",
                        description: Text("Your chats are kept here, on this device.")
                    )
                }
            }
            .navigationTitle("Chats")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button("New chat", systemImage: "square.and.pencil") {
                        library.chat.clear()
                        dismiss()
                    }
                }
            }
            .alert("Rename this chat", isPresented: Binding(
                get: { renaming != nil },
                set: { if !$0 { renaming = nil } }
            )) {
                TextField("Name", text: $name)
                Button("Rename") { rename() }
                Button("Cancel", role: .cancel) {}
            }
        }
        .task { chats = SavedChat.all() }
    }

    private func rename() {
        guard var kept = renaming else {
            return
        }
        if kept.id == library.chat.chatID {
            library.chat.rename(to: name)
        } else {
            let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty else {
                return
            }
            kept.title = title
            kept.save()
        }
        chats = SavedChat.all()
    }

    private func delete(_ kept: SavedChat) {
        if kept.id == library.chat.chatID {
            library.chat.clear()
        }
        SavedChat.delete(kept.id)
        chats.removeAll { $0.id == kept.id }
    }
}

/// What the model is told, and what it is.
struct SettingsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var chat = library.chat
        NavigationStack {
            Form {
                Section {
                    TextEditor(text: $chat.instructions)
                        .frame(minHeight: 140)
                    Button("Back to the usual") { chat.instructions = ChatSession.usualInstructions }
                        .disabled(chat.instructions == ChatSession.usualInstructions)
                } header: {
                    Text("Instructions")
                } footer: {
                    Text("The model reads these before every chat: who to be, how to answer.")
                }
                if let details = chat.details {
                    Section("Model") {
                        LabeledContent("Name", value: chat.name ?? details.name ?? "")
                        LabeledContent("Room for", value: "\(details.context) tokens")
                        LabeledContent("Learned up to", value: "\(details.trainedContext) tokens")
                        LabeledContent(
                            "Parameters",
                            value: String(format: "%.1f billion", Double(details.parameters) / 1e9)
                        )
                        LabeledContent("Size", value: details.bytes.bytes)
                    }
                }
                Section {
                    Picker("Search service", selection: $chat.search) {
                        Text(Search.exa.name).tag(Search.exa)
                        Text(Search.parallel.name).tag(Search.parallel)
                    }
                } header: {
                    Text("Web search")
                } footer: {
                    Text("Gets the model's searches when the globe by your message is on. "
                        + "Free, with a limit.")
                }
                Section {
                    Button("Choose another model") {
                        dismiss()
                        library.unload()
                    }
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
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
}
