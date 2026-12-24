import SwiftUI

/// What a chat changed on your computer, file by file, as the computer's
/// Changes panel shows it: reject the parts you don't want, then apply the
/// rest to the project, or discard all of it.
struct RemoteReviewView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var files: [File] = []
    @State private var canSettle = false
    /// What the computer calls the changes shown. None: its Anvil is older,
    /// and applies all or nothing.
    @State private var revision: String?
    @State private var loading = true
    @State private var working = false
    @State private var discarding = false
    @State private var problem: String?

    private var computer: ComputerSession { library.computer }

    /// A changed file, and the parts that changed.
    struct File: Identifiable {
        let diff: RemoteFileDiff
        let hunks: [Hunk]
        /// Which parts to apply: one per hunk, or one for the whole file.
        var kept: [Bool]
        var id: String { diff.path }

        /// With your choices in `earlier` if the file is still the same;
        /// otherwise with the window's.
        init(_ file: RemoteFileDiff, earlier: [File] = []) {
            diff = file
            hunks = file.leftOut ? [] : parts(of: file)
            let same = earlier.first {
                $0.diff.path == file.path && $0.diff.before == file.before
                    && $0.diff.after == file.after && $0.kept.count == file.kept.count
            }
            kept = same?.kept ?? file.kept
        }

        /// The computer sees the same parts as this phone, so each can be
        /// chosen by itself.
        var byPart: Bool { !hunks.isEmpty && hunks.count == kept.count }
        var rejected: Bool { !kept.isEmpty && !kept.contains(true) }

        mutating func keepAll(_ keep: Bool) {
            kept = kept.map { _ in keep }
        }

        var counts: (added: Int, removed: Int) {
            let lines = hunks.flatMap(\.lines)
            return (lines.filter { $0.kind == .added }.count, lines.filter { $0.kind == .removed }.count)
        }
    }

    /// The computer takes choices: parts can be rejected here.
    private var choosing: Bool { revision != nil && canSettle }
    private var allRejected: Bool { !files.isEmpty && files.allSatisfy(\.rejected) }

    /// Whether `problem` is on screen.
    private var failed: Binding<Bool> {
        Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    Text("This chat changed these files in its sandbox on \(computer.name). "
                        + (choosing ? "Reject the parts you don't want. Apply puts the rest in the project; "
                            : "Apply puts them in the project; ")
                        + "Discard throws everything away.")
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
                    ForEach($files) { $file in
                        section($file)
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

    /// As the computer's Changes panel ends: apply what's kept, or discard
    /// everything.
    private var footer: some View {
        HStack(spacing: 10) {
            if working {
                ProgressView().controlSize(.small)
            }
            if allRejected {
                Text("You rejected every change: discard them instead.")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text2)
            }
            Spacer()
            Button("Discard", role: .destructive) { discarding = true }
                .buttonStyle(SecondaryButton())
            Button("Apply") { settle(apply: true) }
                .buttonStyle(PrimaryButton())
                .disabled(allRejected)
        }
        .disabled(!canSettle || working || files.isEmpty)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(Anvil.bg)
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
    }

    /// A file: what happened to it, its name and counts, then each part.
    private func section(_ shown: Binding<File>) -> some View {
        let file = shown.wrappedValue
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
            ForEach(Array(file.hunks.enumerated()), id: \.offset) { index, hunk in
                hunkView(hunk, index: index, of: shown)
            }
            if choosing, !file.kept.isEmpty {
                Button(file.rejected ? "Keep the file's changes" : "Reject the whole file") {
                    shown.wrappedValue.keepAll(file.rejected)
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

    /// "@@ line 3", kept or rejected, and its lines.
    private func hunkView(_ hunk: Hunk, index: Int, of shown: Binding<File>) -> some View {
        let file = shown.wrappedValue
        let first = hunk.lines.first.flatMap { $0.new ?? $0.old }.map { "@@ line \($0)" } ?? "@@"
        let kept = file.byPart ? file.kept[index] : !file.rejected
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(first).font(.mono(12)).foregroundStyle(Anvil.text3)
                Spacer()
                if choosing {
                    Text(kept ? "Kept" : "Rejected")
                        .font(.inter(12))
                        .foregroundStyle(kept ? Anvil.good : Anvil.bad)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(
                            (kept ? Anvil.good : Anvil.bad).opacity(0.14),
                            in: RoundedRectangle(cornerRadius: 5)
                        )
                    if file.byPart {
                        Button(kept ? "Reject" : "Keep") { shown.wrappedValue.kept[index] = !kept }
                            .font(.inter(12))
                            .foregroundStyle(Anvil.text2)
                            .padding(.horizontal, 6)
                    }
                }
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
            .opacity(kept ? 1 : 0.4)
        }
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
    }

    private func load() async {
        loading = true
        let (found, why) = await computer.changes()
        loading = false
        guard let found else {
            problem = why
            return
        }
        show(found)
    }

    /// After a no: the changes may not be the ones shown any more. Your
    /// choices stay, and so does what's on screen if they can't be had.
    private func reload() async {
        if let found = await computer.changes().0 {
            show(found)
        }
    }

    private func show(_ found: RemoteChanges) {
        canSettle = found.canSettle
        revision = found.revision
        files = found.files.map { File($0, earlier: files) }
    }

    private func settle(apply: Bool) {
        working = true
        let kept = files.map { RemoteKept(path: $0.diff.path, kept: $0.kept) }
        Task {
            let why = await computer.settle(apply: apply, revision: revision, files: kept)
            working = false
            if let why {
                problem = why
                await reload()
            } else {
                dismiss()
            }
        }
    }
}

/// Outside the view, where `diff` would be the file's own.
private func parts(of file: RemoteFileDiff) -> [Hunk] {
    diff(before: file.before, after: file.after)
}
