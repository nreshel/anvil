import SwiftUI

/// What Agent mode changed, file by file, as the desktop's Changes panel
/// shows it: undo any part, a file, or all of it. What you don't undo stays.
struct ReviewView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    let changes: [ChatSession.Changed]
    @State private var files: [Reviewed] = []
    @State private var problem: String?

    /// A changed file as it is now.
    struct Reviewed: Identifiable {
        let change: ChatSession.Changed
        /// None: it's gone.
        let now: String?
        let hunks: [Hunk]
        var id: String { change.path }

        var counts: (added: Int, removed: Int) {
            let lines = hunks.flatMap(\.lines)
            return (lines.filter { $0.kind == .added }.count, lines.filter { $0.kind == .removed }.count)
        }
    }

    /// Whether `problem` is on screen.
    private var failed: Binding<Bool> {
        Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })
    }

    var body: some View {
        NavigationStack {
            List {
                ForEach(files) { file in
                    Section {
                        if file.hunks.isEmpty {
                            Text(file.now == nil && file.change.before == nil
                                ? "Undone: it's gone again."
                                : "Nothing changed now: undone, or changed back.")
                                .foregroundStyle(.secondary)
                        }
                        ForEach(Array(file.hunks.enumerated()), id: \.offset) { index, hunk in
                            VStack(alignment: .leading, spacing: 0) {
                                ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                                    DiffRow(line: line)
                                }
                            }
                            .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                            .swipeActions {
                                Button("Undo this part", systemImage: "arrow.uturn.backward") {
                                    undo(hunk: index, of: file)
                                }
                            }
                            .contextMenu {
                                Button("Undo this part", systemImage: "arrow.uturn.backward") {
                                    undo(hunk: index, of: file)
                                }
                            }
                        }
                    } header: {
                        HStack {
                            Text(file.change.path).textCase(nil).lineLimit(1).truncationMode(.middle)
                            Spacer()
                            let (added, removed) = file.counts
                            if added + removed > 0 {
                                Text("+\(added) −\(removed)").monospacedDigit()
                            }
                        }
                    } footer: {
                        if !file.hunks.isEmpty {
                            Button(file.change.before == nil ? "Undo: delete it" : "Undo the whole file") {
                                undo(file)
                            }
                            .font(.footnote)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .navigationTitle("Changes")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
                ToolbarItem(placement: .bottomBar) {
                    Button("Undo everything", role: .destructive) {
                        files.forEach { undo($0) }
                    }
                    .disabled(files.allSatisfy(\.hunks.isEmpty))
                }
            }
            .alert("That didn't work", isPresented: failed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(problem ?? "")
            }
        }
        .task { load() }
    }

    private var folder: URL? { library.chat.folder }

    private func load() {
        guard let folder else {
            return
        }
        files = changes.map { change in
            let url = folder.appendingPathComponent(change.path)
            let now = (try? Data(contentsOf: url)).flatMap { String(data: $0, encoding: .utf8) }
            return Reviewed(change: change, now: now, hunks: diff(before: change.before ?? "", after: now ?? ""))
        }
    }

    /// The file with one part as it was.
    private func undo(hunk index: Int, of file: Reviewed) {
        let kept = file.hunks.indices.map { $0 != index }
        let text = merge(before: file.change.before ?? "", after: file.now ?? "", kept: kept)
        write(text, to: file)
    }

    /// The whole file as it was, or gone if the agent made it.
    private func undo(_ file: Reviewed) {
        guard !file.hunks.isEmpty, let folder else {
            return
        }
        if let before = file.change.before {
            write(before, to: file)
        } else {
            do {
                try FileManager.default.removeItem(at: folder.appendingPathComponent(file.change.path))
            } catch {
                problem = error.localizedDescription
            }
            load()
        }
    }

    private func write(_ text: String, to file: Reviewed) {
        guard let folder else {
            return
        }
        let url = folder.appendingPathComponent(file.change.path)
        do {
            try FileManager.default.createDirectory(
                at: url.deletingLastPathComponent(), withIntermediateDirectories: true
            )
            try text.write(to: url, atomically: true, encoding: .utf8)
        } catch {
            problem = error.localizedDescription
        }
        load()
    }
}

/// One line of a diff: removed in red, added in green, with its number.
struct DiffRow: View {
    let line: DiffLine

    /// Its sign, and the color behind it.
    private var look: (mark: String, color: Color) {
        switch line.kind {
        case .added: ("+", .green)
        case .removed: ("−", .red)
        case .same: (" ", .clear)
        }
    }

    var body: some View {
        let (mark, color) = look
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text((line.new ?? line.old).map { "\($0)" } ?? "")
                .foregroundStyle(.tertiary)
                .frame(width: 34, alignment: .trailing)
            Text(mark).foregroundStyle(line.kind == .same ? Color.secondary : color)
            Text(line.text.isEmpty ? " " : line.text)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
        }
        .font(.system(.caption, design: .monospaced))
        .padding(.vertical, 1)
        .padding(.trailing, 8)
        .background(color.opacity(0.15))
    }
}
