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
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    Text("Anvil changed these files in your project. Keep what you want; reject a "
                        + "part to put it back as it was.")
                        .font(.inter(14))
                        .foregroundStyle(Anvil.text2)
                    ForEach(files) { file in
                        section(file)
                    }
                }
                .padding(14)
            }
            .background(Anvil.bg)
            .foregroundStyle(Anvil.text)
            .safeAreaInset(edge: .bottom, spacing: 0) { footer }
            .navigationTitle("Changes")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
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

    /// As the desktop's Changes panel ends: all of it, one way or the other.
    private var footer: some View {
        HStack(spacing: 10) {
            Spacer()
            Button("Reject all") { files.forEach { undo($0) } }
                .buttonStyle(SecondaryButton())
                .disabled(files.allSatisfy(\.hunks.isEmpty))
            Button("Keep all") { dismiss() }
                .buttonStyle(PrimaryButton())
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Anvil.bg)
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
    }

    /// A file: its name and counts, then each part of the change.
    private func section(_ file: Reviewed) -> some View {
        let (added, removed) = file.counts
        let path = file.change.path
        let slash = path.lastIndex(of: "/").map { path.index(after: $0) } ?? path.startIndex
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(file.change.before == nil ? "A" : "M")
                    .font(.inter(12, semibold: true))
                    .foregroundStyle(file.change.before == nil ? Anvil.good : Anvil.warn)
                (Text(path[..<slash]).foregroundStyle(Anvil.text3) + Text(path[slash...]))
                    .font(.inter(14))
                    .lineLimit(1)
                    .truncationMode(.head)
                Spacer()
                if added + removed > 0 {
                    (Text("+\(added) ").foregroundStyle(Anvil.good) + Text("−\(removed)").foregroundStyle(Anvil.bad))
                        .font(.inter(13))
                        .monospacedDigit()
                }
            }
            .padding(12)
            if file.hunks.isEmpty {
                Text(file.now == nil && file.change.before == nil
                    ? "Rejected: it's gone again."
                    : "Nothing changed now: rejected, or changed back.")
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text3)
                    .padding([.horizontal, .bottom], 12)
            }
            ForEach(Array(file.hunks.enumerated()), id: \.offset) { index, hunk in
                hunkView(hunk, index: index, of: file)
            }
            if !file.hunks.isEmpty {
                Button(file.change.before == nil ? "Reject the file: delete it" : "Reject the whole file") {
                    undo(file)
                }
                .font(.inter(13))
                .foregroundStyle(Anvil.text2)
                .padding(12)
            }
        }
        .background(Anvil.surface)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.border))
    }

    /// "@@ line 3", kept unless you reject it, and its lines.
    private func hunkView(_ hunk: Hunk, index: Int, of file: Reviewed) -> some View {
        let first = hunk.lines.first.flatMap { $0.new ?? $0.old }.map { "@@ line \($0)" } ?? "@@"
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(first).font(.mono(12)).foregroundStyle(Anvil.text3)
                Spacer()
                Text("Kept")
                    .font(.inter(12))
                    .foregroundStyle(Anvil.good)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(Anvil.good.opacity(0.14), in: RoundedRectangle(cornerRadius: 5))
                Button("Reject") { undo(hunk: index, of: file) }
                    .font(.inter(12))
                    .foregroundStyle(Anvil.text2)
                    .padding(.horizontal, 6)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(Anvil.raised)
            ScrollView(.horizontal, showsIndicators: false) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(hunk.lines.enumerated()), id: \.offset) { _, line in
                        DiffRow(line: line)
                    }
                }
            }
            .background(Anvil.code)
        }
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
        .contextMenu {
            Button("Reject this part", systemImage: "arrow.uturn.backward") { undo(hunk: index, of: file) }
        }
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

/// One line of a diff, as the desktop's: its numbers, its sign, and red or
/// green behind what went and came.
struct DiffRow: View {
    let line: DiffLine

    /// Its sign, its color and the color behind it.
    private var look: (mark: String, color: Color, behind: Color) {
        switch line.kind {
        case .added: ("+", Anvil.good, Anvil.added)
        case .removed: ("-", Anvil.bad, Anvil.removed)
        case .same: (" ", Anvil.text3, .clear)
        }
    }

    var body: some View {
        let (mark, color, behind) = look
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Text(line.old.map { "\($0)" } ?? "")
                .foregroundStyle(Anvil.text3)
                .frame(width: 30, alignment: .trailing)
            Text(line.new.map { "\($0)" } ?? "")
                .foregroundStyle(Anvil.text3)
                .frame(width: 30, alignment: .trailing)
            Text(mark).foregroundStyle(color)
            Text(line.text.isEmpty ? " " : line.text)
                .foregroundStyle(Anvil.text)
                .fixedSize()
                .textSelection(.enabled)
        }
        .font(.mono(12))
        .padding(.vertical, 2)
        .padding(.trailing, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(behind)
    }
}
