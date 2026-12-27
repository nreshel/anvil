import SwiftUI
import UIKit

/// Your message, as the desktop shows it: on the right, raised, its corner
/// nearest you squared off.
struct UserBubble: View {
    let line: ChatSession.Line

    var body: some View {
        VStack(alignment: .trailing, spacing: 6) {
            if !line.photos.isEmpty {
                HStack(spacing: 6) {
                    ForEach(line.photos, id: \.self) { photo in
                        PhotoThumb(name: photo, side: line.photos.count == 1 ? 160 : 96)
                    }
                }
            }
            if !line.files.isEmpty {
                HStack(spacing: 6) {
                    ForEach(line.files, id: \.self) { file in
                        FileChip(name: file.name)
                    }
                }
            }
            if !line.text.isEmpty {
                Text(line.text)
                    .font(.inter(16))
                    .foregroundStyle(Anvil.text)
                    .textSelection(.enabled)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .background(
                        Anvil.raised,
                        in: UnevenRoundedRectangle(
                            topLeadingRadius: 16, bottomLeadingRadius: 16, bottomTrailingRadius: 5,
                            topTrailingRadius: 16, style: .continuous
                        )
                    )
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, 40)
    }
}

/// An attached file's name.
struct FileChip: View {
    let name: String
    var remove: (() -> Void)?

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: "doc.text").font(.system(size: 12))
            Text(name).lineLimit(1)
            if let remove {
                Button("Remove \(name)", systemImage: "xmark", action: remove)
                    .labelStyle(.iconOnly)
                    .font(.system(size: 10, weight: .semibold))
            }
        }
        .font(.inter(13))
        .foregroundStyle(Anvil.text2)
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .background(Anvil.raised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).stroke(Anvil.border))
    }
}

/// Anvil's answer, as the desktop shows a task: what it thought, its plan,
/// each step as a card, then the answer itself in plain Markdown.
struct AnswerView: View {
    @Environment(Library.self) private var library
    let line: ChatSession.Line
    @State private var reviewing = false

    private var plan: ChatSession.Step? { line.cards.first { $0.tool == "plan" } }
    private var steps: [ChatSession.Step] { line.cards.filter { $0.tool != "plan" } }
    private var going: Bool { line.outcome == nil && line.note == nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !line.thinking.isEmpty {
                let thinking = going && line.text.isEmpty
                ThoughtRow(
                    text: line.thinking, going: thinking,
                    answerNow: thinking && library.chat.canAnswerNow(line.id)
                        ? { library.chat.answerNow() } : nil
                )
            }
            if let plan {
                PlanCard(card: plan)
            }
            if !steps.isEmpty {
                ToolList(cards: steps)
            }
            if !line.text.isEmpty {
                MarkdownView(text: line.text)
                    .textSelection(.enabled)
                if line.project != nil && line.outcome != nil {
                    ReadButton(line: line)
                }
            } else if going && !line.cards.contains(where: { $0.state == "running" || $0.state == "waiting" }) {
                Working()
            }
            if !line.changes.isEmpty {
                review
            }
            ending
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .sheet(isPresented: $reviewing, onDismiss: { library.chat.reviewed(line.id) }) {
            ReviewView(changes: line.changes)
        }
    }

    /// Agent mode's changes: to look at, and undo what you don't want.
    @ViewBuilder
    private var review: some View {
        let count = line.changes.count
        let files = count == 1 ? line.changes[0].path : "\(count) files"
        HStack(spacing: 12) {
            Image(systemName: "doc.badge.ellipsis")
                .font(.system(size: 18))
                .foregroundStyle(line.reviewed ? Anvil.text3 : Anvil.info)
            VStack(alignment: .leading, spacing: 2) {
                Text("Changed \(files)")
                    .font(.inter(15, semibold: true))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(line.project == library.chat.project?.id
                    ? (line.reviewed ? "Reviewed. You can still undo any part." : "Keep it, or undo any part.")
                    : "Open its project to review it.")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
            }
            Spacer(minLength: 8)
            if line.project == library.chat.project?.id {
                Button("Review") { reviewing = true }
                    .buttonStyle(PrimaryButton())
            }
        }
        .card(padding: 12, radius: 10)
    }

    /// How it ended: work ends with a line across, as on a computer.
    @ViewBuilder
    private var ending: some View {
        if line.project != nil, let outcome = line.outcome {
            switch outcome {
            case "done": Ended(text: "Done.", icon: "checkmark", color: Anvil.good)
            case "stopped" where line.note?.hasPrefix("paused") == true:
                Ended(text: "Paused while you were away: say go on.", icon: "pause.fill", color: Anvil.warn)
            case "stopped": Ended(text: "Stopped.", icon: "stop.fill", color: Anvil.bad)
            case "length": Ended(text: "Stopped at its steps: say go on.", icon: "exclamationmark.triangle", color: Anvil.warn)
            default: Text(line.note ?? "That didn't work.").font(.inter(14)).foregroundStyle(Anvil.bad)
            }
        } else if !going {
            HStack(spacing: 8) {
                if !line.text.isEmpty {
                    ReadButton(line: line)
                }
                if let note = line.note {
                    Text(note)
                        .font(.inter(12))
                        .foregroundStyle(line.outcome == "failed" ? Anvil.bad : Anvil.text3)
                }
            }
        }
    }
}

/// "✓ Done." across the thread.
struct Ended: View {
    let text: String
    let icon: String
    let color: Color

    var body: some View {
        HStack(spacing: 10) {
            Rectangle().fill(Anvil.border).frame(height: 1)
            Label(text, systemImage: icon)
                .font(.inter(13))
                .foregroundStyle(color)
                .fixedSize()
            Rectangle().fill(Anvil.border).frame(height: 1)
        }
        .padding(.vertical, 4)
    }
}

/// It's on its way.
struct Working: View {
    var body: some View {
        HStack(spacing: 8) {
            ProgressView().controlSize(.small)
            Text("Working…").font(.inter(14)).foregroundStyle(Anvil.text3)
        }
    }
}

/// "› Thought": what it thought before answering, folded away.
struct ThoughtRow: View {
    let text: String
    let going: Bool
    /// While it thinks: stop thinking and answer.
    var answerNow: (() -> Void)? = nil
    @State private var open = false
    /// Tapped: it's ending the thinking.
    @State private var asked = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Button {
                    withAnimation(.easeOut(duration: 0.15)) { open.toggle() }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                            .rotationEffect(.degrees(open ? 90 : 0))
                        Text(going ? "Thinking…" : "Thought").font(.inter(14))
                    }
                    .foregroundStyle(Anvil.text3)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(open ? "Shown" : "Hidden")
                if let answerNow {
                    Spacer()
                    Button(asked ? "Answering…" : "Answer now") {
                        asked = true
                        answerNow()
                    }
                    .font(.inter(13, semibold: true))
                    .foregroundStyle(Anvil.text2)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .overlay(Capsule().stroke(Anvil.borderStrong))
                    .buttonStyle(.plain)
                    .disabled(asked)
                    .accessibilityHint("Stops the thinking, and the model answers with what it has thought so far")
                }
            }
            if open {
                MarkdownView(text: text)
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text2)
                    .padding(.leading, 12)
                    .overlay(alignment: .leading) {
                        Rectangle().fill(Anvil.borderStrong).frame(width: 2)
                    }
            }
        }
    }
}

/// The plan, each step with its circle.
struct PlanCard: View {
    let card: ChatSession.Step

    var body: some View {
        let steps = card.detail.split(separator: "\n").map(String.init)
        let done = card.state == "done"
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label("Plan", systemImage: "list.bullet")
                    .font(.inter(15, semibold: true))
                Spacer()
                Text(card.meta).font(.inter(12)).foregroundStyle(Anvil.text3)
            }
            ForEach(steps.indices, id: \.self) { index in
                HStack(alignment: .top, spacing: 10) {
                    ZStack {
                        Circle().stroke(done ? Anvil.good : Anvil.borderStrong, lineWidth: 1.5)
                        if done {
                            Image(systemName: "checkmark").font(.system(size: 9, weight: .bold))
                                .foregroundStyle(Anvil.good)
                        } else {
                            Text("\(index + 1)").font(.inter(11)).foregroundStyle(Anvil.text3)
                        }
                    }
                    .frame(width: 18, height: 18)
                    .padding(.top, 1)
                    Text(steps[index])
                        .font(.inter(15))
                        .foregroundStyle(Anvil.text2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
        .card(padding: 14, radius: 10)
    }
}

/// The steps, one card under another, as the desktop groups them.
struct ToolList: View {
    let cards: [ChatSession.Step]

    var body: some View {
        VStack(spacing: 0) {
            ForEach(cards.indices, id: \.self) { index in
                if index > 0 {
                    Rectangle().fill(Anvil.border).frame(height: 1)
                }
                ToolRow(card: cards[index])
            }
        }
        .background(Anvil.surface)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.border))
    }
}

/// One step: "Edited `src/lib.rs` +1 −1", a mark for how it went, and its
/// output to open.
struct ToolRow: View {
    let card: ChatSession.Step
    @State private var open = false

    var body: some View {
        VStack(spacing: 0) {
            Button {
                if !card.detail.isEmpty {
                    withAnimation(.easeOut(duration: 0.15)) { open.toggle() }
                }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: icon)
                        .font(.system(size: 14))
                        .foregroundStyle(card.verb == "Check passed" ? Anvil.good : Anvil.text3)
                        .frame(width: 18)
                    Text(Self.title(card))
                        .lineLimit(open ? nil : 1)
                        .truncationMode(.tail)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if !card.meta.isEmpty {
                        Text(card.meta)
                            .font(.inter(12))
                            .foregroundStyle(Anvil.text3)
                            .lineLimit(1)
                            .layoutPriority(-1)
                    }
                    mark
                    if !card.detail.isEmpty {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Anvil.text3)
                            .rotationEffect(.degrees(open ? 90 : 0))
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
            .accessibilityValue(state)
            if open {
                ScrollView([.horizontal, .vertical]) {
                    Text(card.detail)
                        .font(.mono(12))
                        .foregroundStyle(Anvil.text2)
                        .textSelection(.enabled)
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 280)
                .background(Anvil.code)
                .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
            }
        }
    }

    private var icon: String {
        if card.verb == "Check passed" {
            return "checkmark.circle"
        }
        return switch card.tool {
        case "read_file": "doc.text"
        case "list_dir": "folder"
        case "search": "magnifyingglass"
        case "edit": "pencil"
        case "run_command": "terminal"
        case "web_search", "web_read": "globe"
        case "search_documents": "doc.text.magnifyingglass"
        case "read_document": "doc.text"
        case "add_plugin", "server": "powerplug"
        case "remember": "brain"
        case "add_reminder", "list_reminders", "change_reminder": "bell"
        case "add_flashcards": "rectangle.on.rectangle.angled"
        case "skill": "sparkles"
        case "note": "info.circle"
        default: "wrench.and.screwdriver"
        }
    }

    private var state: String {
        switch card.state {
        case "running": "Running"
        case "waiting": "Waits for you"
        case "failed": "Didn't work"
        default: "Done"
        }
    }

    @ViewBuilder
    private var mark: some View {
        switch card.state {
        case "running":
            ProgressView().controlSize(.small)
        case "waiting":
            Circle().fill(Anvil.warn).frame(width: 7, height: 7)
        case "failed":
            Image(systemName: "xmark").font(.system(size: 12, weight: .semibold)).foregroundStyle(Anvil.bad)
        default:
            Image(systemName: "checkmark").font(.system(size: 12, weight: .semibold)).foregroundStyle(Anvil.good)
        }
    }

    /// The verb in bold, then the rest: `code` in mono, counts in color.
    static func title(_ card: ChatSession.Step) -> AttributedString {
        var all = run(card.verb, .inter(15, semibold: true), card.verb == "Check passed" ? Anvil.good : Anvil.text)
        guard !card.rest.isEmpty else {
            return all
        }
        all += run(" ", .inter(15), Anvil.text2)
        for (index, part) in card.rest.components(separatedBy: "`").enumerated() where !part.isEmpty {
            if index % 2 == 1 {
                all += run(part, .mono(13), Anvil.text, behind: Anvil.raised)
                continue
            }
            let words = part.components(separatedBy: " ")
            for (number, word) in words.enumerated() {
                let space = number < words.count - 1 ? " " : ""
                all += run(word + space, .inter(15), color(of: word))
            }
        }
        return all
    }

    /// +3 in green, −1 in red.
    private static func color(of word: String) -> Color {
        let digits = word.dropFirst()
        guard !digits.isEmpty, digits.allSatisfy(\.isNumber) else {
            return Anvil.text2
        }
        switch word.first ?? " " {
        case "+": return Anvil.good
        case "-", "−": return Anvil.bad
        default: return Anvil.text2
        }
    }

    private static func run(_ text: String, _ font: Font, _ color: Color, behind: Color? = nil) -> AttributedString {
        var look = AttributeContainer()
        look[AttributeScopes.SwiftUIAttributes.FontAttribute.self] = font
        look[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = color
        if let behind {
            look[AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = behind
        }
        return AttributedString(text, attributes: look)
    }
}

/// What the assistant asks before it does it, in the thread, as on a
/// computer: "Remember this about you?" with what it would remember.
struct ApprovalCard: View {
    let question: ChatSession.Question
    /// A plugin's tool, or remembering: allow it from now on.
    var always: (() -> Void)?
    /// The always button's words, when the asker says it may be always
    /// allowed: your computer, for a command or a plugin's tool.
    var alwaysTitle: String? = nil
    let answer: (Bool) -> Void

    private var icon: String {
        let title = question.title
        if title.hasPrefix("Remember") {
            return "brain"
        }
        if title.hasPrefix("Add"), title.contains(" flashcard") {
            return "rectangle.on.rectangle.angled"
        }
        if title.hasPrefix("Add") || title.hasPrefix("Change") {
            return "powerplug"
        }
        if title.hasPrefix("Keep going") {
            return "arrow.forward.circle"
        }
        if title.hasPrefix("Use") {
            return "wrench.and.screwdriver"
        }
        if title.hasPrefix("Connect") {
            return "globe"
        }
        if title.hasPrefix("Search") || title.hasPrefix("Open") || title.hasPrefix("Read") {
            return "globe"
        }
        return title.hasPrefix("Run") ? "terminal" : "hand.raised"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(question.title, systemImage: icon)
                .font(.inter(15, semibold: true))
                .foregroundStyle(Anvil.text)
                .labelStyle(AccentIcon())
            if !question.detail.isEmpty {
                Text(question.detail)
                    .font(.mono(13))
                    .foregroundStyle(Anvil.text)
                    .textSelection(.enabled)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Anvil.code, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(Anvil.border))
            }
            HStack(spacing: 8) {
                Button(question.yes) { answer(true) }
                    .buttonStyle(PrimaryButton())
                if let always, let alwaysTitle {
                    Button(alwaysTitle) { always() }
                        .buttonStyle(SecondaryButton())
                } else if let always, question.title == ChatSession.toolQuestion {
                    Button("Always") { always() }
                        .buttonStyle(SecondaryButton())
                } else if let always, question.title == ChatSession.rememberQuestion {
                    Button("Don't ask again") { always() }
                        .buttonStyle(SecondaryButton())
                }
                Button("Deny") { answer(false) }
                    .buttonStyle(.plain)
                    .font(.inter(15))
                    .foregroundStyle(Anvil.text2)
                    .padding(.horizontal, 10)
            }
        }
        .padding(14)
        .background(Anvil.accentSoft, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.accent.opacity(0.75)))
    }
}

/// What the model asks you while it works, answered in the thread.
struct InquiryCard: View {
    let inquiry: ChatSession.Inquiry
    let respond: (String) -> Void
    @State private var said = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("Anvil asks", systemImage: "questionmark.bubble")
                .font(.inter(15, semibold: true))
                .labelStyle(AccentIcon())
            Text(inquiry.question).font(.inter(15)).foregroundStyle(Anvil.text)
            TextField("Your answer", text: $said, axis: .vertical)
                .font(.inter(15))
                .lineLimit(1...4)
                .padding(10)
                .background(Anvil.code, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(Anvil.border))
            HStack(spacing: 8) {
                Button("Answer") { respond(said) }
                    .buttonStyle(PrimaryButton())
                    .disabled(said.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                Button("Stop") { respond("") }
                    .buttonStyle(.plain)
                    .font(.inter(15))
                    .foregroundStyle(Anvil.text2)
                    .padding(.horizontal, 10)
            }
        }
        .padding(14)
        .background(Anvil.accentSoft, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.accent.opacity(0.75)))
    }
}

/// A label whose icon is in the accent.
struct AccentIcon: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 8) {
            configuration.icon.foregroundStyle(Anvil.accent)
            configuration.title
        }
    }
}

/// Chips that wrap onto the next line when the row is full.
struct Flow: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let rows = arrange(width: proposal.width ?? .infinity, subviews: subviews)
        let height = rows.last.map { $0.y + $0.height } ?? 0
        let width = rows.map(\.width).max() ?? 0
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for row in arrange(width: bounds.width, subviews: subviews) {
            // Each row in the middle, as the desktop's.
            var x = bounds.minX + (bounds.width - row.width) / 2
            for index in row.items {
                let size = subviews[index].sizeThatFits(.unspecified)
                subviews[index].place(at: CGPoint(x: x, y: bounds.minY + row.y), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
        }
    }

    private struct Row {
        var items: [Int] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
        var y: CGFloat = 0
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> [Row] {
        var rows = [Row()]
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(.unspecified)
            let last = rows.count - 1
            if !rows[last].items.isEmpty && rows[last].width + spacing + size.width > width {
                rows.append(Row(y: rows[last].y + rows[last].height + spacing))
            }
            let current = rows.count - 1
            rows[current].width += (rows[current].items.isEmpty ? 0 : spacing) + size.width
            rows[current].height = max(rows[current].height, size.height)
            rows[current].items.append(index)
        }
        return rows
    }
}
