import SwiftUI

/// A folder you picked in Files, for Anvil to answer from.
struct DocumentFolder: Codable, Equatable, Identifiable {
    var id = UUID()
    var name: String
    /// How to find it again. iOS lets Anvil in only through this.
    var bookmark: Data
    /// Where it was last: what's known of it is kept while it can't be opened.
    var path: String
}

/// Your documents: the folders you added, kept open while Anvil runs, and
/// what Anvil has read of them.
@MainActor
@Observable
final class DocumentFolders {
    private(set) var folders: [DocumentFolder]
    private(set) var status: DocumentsStatus
    /// Getting files from iCloud Drive, or wherever they are.
    private(set) var downloading = false
    /// Why a folder couldn't be added, or a file couldn't be downloaded.
    var problem: String?
    /// Reads the folders, and what a reply searches.
    @ObservationIgnored let library: Documents
    /// Anvil is in the background.
    @ObservationIgnored private var away = false
    /// The ones Anvil is let into now.
    private var opened: [UUID: Opened] = [:]
    @ObservationIgnored private let defaults: UserDefaults
    private static let key = "documents.folders"

    private struct Opened {
        let url: URL
        /// Whether iOS wants to hear when Anvil is done with it.
        let scoped: Bool
    }

    init(index: URL = Folders.anvil.appendingPathComponent("documents", isDirectory: true),
         defaults: UserDefaults = .standard) {
        self.defaults = defaults
        folders = defaults.data(forKey: Self.key)
            .flatMap { try? JSONDecoder().decode([DocumentFolder].self, from: $0) } ?? []
        var index = index
        try? FileManager.default.createDirectory(at: index, withIntermediateDirectories: true)
        // A copy of what's in your files, which Anvil can make again: not for
        // backups.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? index.setResourceValues(values)
        let library = Documents(folder: index.path)
        self.library = library
        status = library.status()
    }

    /// You're back in Anvil, or just opened it: what changed is read.
    func resume() {
        away = false
        guard !folders.isEmpty else {
            return
        }
        open()
    }

    /// iOS gives an app in the background only a moment.
    func pause() {
        away = true
        library.pause()
    }

    /// Adds a folder: not twice, and not the ones inside it as well.
    func add(_ url: URL) {
        do {
            let picked = try Project.picked(url)
            guard let bookmark = picked.bookmark else {
                return
            }
            let path = Self.plain(url.path)
            guard !folders.contains(where: { Self.holds($0.path, path) }) else {
                return
            }
            for inside in folders where Self.holds(path, inside.path) {
                close(inside)
            }
            folders.removeAll { Self.holds(path, $0.path) }
            folders.append(DocumentFolder(name: picked.name, bookmark: bookmark, path: path))
            save()
            open()
        } catch {
            problem = error.localizedDescription
        }
    }

    /// Forgets a folder, and all that was read of it.
    func remove(_ folder: DocumentFolder) {
        folders.removeAll { $0.id == folder.id }
        close(folder)
        save()
        tell()
        look()
    }

    func isOpen(_ folder: DocumentFolder) -> Bool {
        opened[folder.id] != nil
    }

    /// How far it is now.
    func look() {
        let now = library.status()
        if now != status {
            status = now
        }
    }

    /// Gets the files that are only in the cloud, one after the other. Reading
    /// one the way iOS asks for downloads it, whoever keeps it.
    func download() {
        guard !downloading, !status.waiting.isEmpty else {
            return
        }
        downloading = true
        problem = nil
        let files = status.waiting
        Task {
            for file in files {
                let failed = await Task.detached(priority: .utility) { Self.get(file) }.value
                problem = failed ?? problem
                if !away {
                    library.update()
                }
            }
            downloading = false
        }
    }

    /// Downloads a file. What went wrong, if something did.
    private nonisolated static func get(_ file: String) -> String? {
        var error: NSError?
        let url = URL(fileURLWithPath: file)
        NSFileCoordinator().coordinate(readingItemAt: url, options: .withoutChanges, error: &error) { _ in }
        return error.map { "\(url.lastPathComponent): \($0.localizedDescription)" }
    }

    /// Lets Anvil into the folders it isn't in yet, then has them read.
    private func open() {
        for (index, folder) in folders.enumerated() where opened[folder.id] == nil {
            var stale = false
            guard let url = try? URL(resolvingBookmarkData: folder.bookmark, bookmarkDataIsStale: &stale) else {
                continue
            }
            // No for a folder of Anvil's own, which needs no letting in.
            let scoped = url.startAccessingSecurityScopedResource()
            guard scoped || FileManager.default.isReadableFile(atPath: url.path) else {
                continue
            }
            opened[folder.id] = Opened(url: url, scoped: scoped)
            folders[index].path = Self.plain(url.path)
            if stale, let fresh = try? url.bookmarkData() {
                folders[index].bookmark = fresh
            }
        }
        save()
        tell()
        look()
    }

    private func close(_ folder: DocumentFolder) {
        if let was = opened.removeValue(forKey: folder.id), was.scoped {
            was.url.stopAccessingSecurityScopedResource()
        }
    }

    /// One that can't be opened now is named too, so what's known of it stays.
    private func tell() {
        library.setFolders(folders: folders.map(\.path))
    }

    private func save() {
        if let data = try? JSONEncoder().encode(folders) {
            defaults.set(data, forKey: Self.key)
        }
    }

    /// One way to write a folder's path: iOS gives the same one as "/var/…"
    /// and as "/private/var/…".
    nonisolated static func plain(_ path: String) -> String {
        let short = path.hasPrefix("/private/var/") ? String(path.dropFirst("/private".count)) : path
        return short.count > 1 && short.hasSuffix("/") ? String(short.dropLast()) : short
    }

    /// Whether `inner` is `outer`, or a folder in it.
    nonisolated static func holds(_ outer: String, _ inner: String) -> Bool {
        inner == outer || inner.hasPrefix(outer + "/")
    }

    /// As the desktop says it.
    nonisolated static func progress(_ status: DocumentsStatus) -> String {
        if let reading = status.reading {
            return "Reading \(reading.done + 1) of \(reading.all). You can ask about the ones it has read."
        }
        switch status.files {
        case 0: return "No documents found in there yet."
        case 1: return "1 document to ask about."
        default: return "\(status.files) documents to ask about."
        }
    }
}

/// Settings: the folders, how far Anvil is with them, and what it couldn't
/// read.
struct DocumentsSection: View {
    @Environment(Library.self) private var library
    @State private var picking = false

    var body: some View {
        let documents = library.chat.documents
        Section {
            ForEach(documents.folders) { folder in
                VStack(alignment: .leading, spacing: 2) {
                    Label(folder.name, systemImage: "folder")
                    if !documents.isOpen(folder) {
                        Text("Can't be opened now. If you deleted it, remove it here too.")
                            .font(.inter(13))
                            .foregroundStyle(Anvil.text2)
                    }
                }
                .swipeActions {
                    Button("Remove", role: .destructive) { documents.remove(folder) }
                }
                .contextMenu {
                    Button("Remove", systemImage: "trash", role: .destructive) { documents.remove(folder) }
                }
            }
            if !documents.folders.isEmpty {
                state(documents)
            }
            Button("Add a folder…") { picking = true }
                .fileImporter(isPresented: $picking, allowedContentTypes: [.folder]) { picked in
                    switch picked {
                    case .success(let url): documents.add(url)
                    case .failure(let error): documents.problem = error.localizedDescription
                    }
                }
                .task {
                    // While you look at it.
                    while !Task.isCancelled {
                        documents.look()
                        try? await Task.sleep(for: .milliseconds(500))
                    }
                }
        } header: {
            SectionLabel(text: "Your documents")
        } footer: {
            Text("In Chat, Anvil looks in these folders when you ask about something in them, and says which "
                + "file it's from. It reads PDF, Word, PowerPoint, OpenDocument, web pages, Markdown and text. "
                + "The copy it searches stays on this device, and goes when you remove the folder: swipe it away.")
        }
        .listRowBackground(Anvil.surface)
    }

    @ViewBuilder
    private func state(_ documents: DocumentFolders) -> some View {
        let status = documents.status
        Text(DocumentFolders.progress(status))
            .font(.inter(14))
            .foregroundStyle(Anvil.text2)
        if !status.waiting.isEmpty {
            let count = status.waiting.count
            VStack(alignment: .leading, spacing: 6) {
                Text(count == 1
                    ? "1 more isn't on this device, but in iCloud Drive or another app's cloud."
                    : "\(count) more aren't on this device, but in iCloud Drive or another app's cloud.")
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text2)
                Button(documents.downloading ? "Downloading…" : "Download to read") { documents.download() }
                    .disabled(documents.downloading)
            }
        }
        if !status.problems.isEmpty {
            DisclosureGroup(
                status.problems.count == 1 ? "1 file couldn't be read" : "\(status.problems.count) files couldn't be read"
            ) {
                ForEach(status.problems, id: \.path) { problem in
                    Text("\(URL(fileURLWithPath: problem.path).lastPathComponent): \(problem.reason)")
                        .font(.inter(13))
                        .foregroundStyle(Anvil.text2)
                }
            }
            .font(.inter(14))
        }
        if let problem = documents.problem ?? status.error {
            Text(problem)
                .font(.inter(14))
                .foregroundStyle(Anvil.bad)
        }
    }
}
