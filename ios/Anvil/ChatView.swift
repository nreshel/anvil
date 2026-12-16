import SwiftUI

/// Talking with the loaded model.
struct ChatView: View {
    @Environment(Library.self) private var library
    @State private var draft = ""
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
                        Bubble(line: line).id(line.id)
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
        .navigationTitle(chat.name ?? "Anvil")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button("Models") { library.unload() }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let details = chat.details, details.thinking.count >= 2 {
                    thinking(details)
                }
                Button("New chat", systemImage: "square.and.pencil") { chat.clear() }
                    .disabled(chat.lines.isEmpty)
            }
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
                    + "\(details.context) tokens of conversation.")
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.top, 40)
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 8) {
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
            if !line.thinking.isEmpty {
                DisclosureGroup("Thinking", isExpanded: $showThinking) {
                    Text(line.thinking).font(.footnote).foregroundStyle(.secondary)
                }
                .font(.footnote)
            }
            if line.text.isEmpty && line.note == nil {
                ProgressView()
            } else {
                Text(LocalizedStringKey(line.text))
                    .textSelection(.enabled)
                    .padding(10)
                    .background(
                        mine ? Color.accentColor.opacity(0.2) : Color.secondary.opacity(0.12),
                        in: RoundedRectangle(cornerRadius: 14)
                    )
            }
            if let note = line.note {
                Text(note).font(.caption).foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: mine ? .trailing : .leading)
    }
}
