import SwiftUI

/// What a chat changed on your computer, file by file, as the computer's
/// Changes panel shows it: apply all of it to the project, or discard it.
/// Undoing a part is done on the computer.
struct RemoteReviewView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var files: [File] = []
    @State private var canSettle = false
    @State private var loading = true
    @State private var working = false
    @State private var discarding = false
    @State private var problem: String?

    private var computer: ComputerSession { library.computer }

    /// A changed file, and the parts that changed.
    struct File: Identifiable {
        let diff: RemoteFileDiff
        let hunks: [Hunk]
        var id: String { diff.path }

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
                    Text("This chat changed these files in its sandbox on \(computer.name). "
                        + "Apply puts them in the project; Discard throws them away.")
                        .font(.inter(14))
                        .foregroundStyle(Anvil.text2)
                    if loading {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text("Getting the changes…").font(.inter(14)).foregroundStyle(Anvil.text2)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 30)
                    } else if files.isEmpty {
                        Text("Nothing is left to review: it was applied or discarded.")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.text3)
                    }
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
            .confirmationDialog("Discard these changes?", isPresented: $discarding, titleVisibility: .visible) {
                Button("Discard", role: .destructive) { settle(apply: false) }
            } message: {
                Text("Everything this chat changed is thrown away on \(computer.name).")
            }
            .alert("That didn't work", isPresented: failed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(problem ?? "")
            }
        }
        .task { await load() }
    }

    /// As the computer's Changes panel ends: all of it, one way or the other.
    private var footer: some View {
        HStack(spacing: 10) {
            if working {
                ProgressView().controlSize(.small)
            }
            Spacer()
            Button("Discard", role: .destructive) { discarding = true }
                .buttonStyle(SecondaryButton())
            Button("Apply") { settle(apply: true) }
                .buttonStyle(PrimaryButton())
        }
        .disabled(!canSettle || working || files.isEmpty)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Anvil.bg)
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
    }

    /// A file: what happened to it, its name and counts, then each part.
    private func section(_ file: File) -> some View {
        let (added, removed) = file.counts
        let path = file.diff.path
        let slash = path.lastIndex(of: "/").map { path.index(after: $0) } ?? path.startIndex
        let (letter, color): (String, Color) = switch file.diff.kind {
        case "added": ("A", Anvil.good)
        case "deleted": ("D", Anvil.bad)
        default: ("M", Anvil.warn)
        }
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(letter)
                    .font(.inter(12, semibold: true))
                    .foregroundStyle(color)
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
            if file.diff.leftOut {
                Text("Not shown here: it isn't text, or it's too large. See it on \(computer.name).")
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text3)
                    .padding([.horizontal, .bottom], 12)
            }
            ForEach(Array(file.hunks.enumerated()), id: \.offset) { _, hunk in
                VStack(alignment: .leading, spacing: 0) {
                    let first = hunk.lines.first.flatMap { $0.new ?? $0.old }.map { "@@ line \($0)" } ?? "@@"
                    Text(first)
                        .font(.mono(12))
                        .foregroundStyle(Anvil.text3)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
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
            }
        }
        .background(Anvil.surface)
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Anvil.border))
    }

    private func load() async {
        loading = true
        let (found, why) = await computer.changes()
        loading = false
        guard let found else {
            problem = why
            return
        }
        canSettle = found.canSettle
        files = found.files.map { file in
            File(diff: file, hunks: file.leftOut ? [] : diff(before: file.before, after: file.after))
        }
    }

    private func settle(apply: Bool) {
        working = true
        Task {
            let why = await computer.settle(apply: apply)
            working = false
            if let why {
                problem = why
            } else {
                dismiss()
            }
        }
    }
}
