import SwiftUI
import UniformTypeIdentifiers

/// A folder Ask and Agent work in: one of Anvil's own (Files: On My iPhone,
/// Anvil, Projects), or one you picked elsewhere, in iCloud Drive say.
struct Project: Codable, Hashable, Identifiable {
    var id = UUID()
    var name: String
    /// One of Anvil's own: its name in `Project.own`.
    var own: String?
    /// Picked in Files: how to find it again. iOS lets Anvil in only
    /// through this.
    var bookmark: Data?

    /// Anvil's own projects, which the Files app shows.
    static var own: URL {
        let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first
            ?? URL.temporaryDirectory
        return documents.appendingPathComponent("Projects", isDirectory: true)
    }

    /// Where it is now, opened: until `close(_:)`. None if it's gone.
    func open() -> URL? {
        if let own {
            let url = Self.own.appendingPathComponent(own, isDirectory: true)
            return FileManager.default.fileExists(atPath: url.path) ? url : nil
        }
        guard let bookmark else {
            return nil
        }
        var stale = false
        guard let url = try? URL(resolvingBookmarkData: bookmark, bookmarkDataIsStale: &stale),
              url.startAccessingSecurityScopedResource() else {
            return nil
        }
        return url
    }

    func close(_ url: URL) {
        if bookmark != nil {
            url.stopAccessingSecurityScopedResource()
        }
    }

    /// A folder you picked in Files, to find again.
    static func picked(_ url: URL) throws -> Project {
        let opened = url.startAccessingSecurityScopedResource()
        defer {
            if opened {
                url.stopAccessingSecurityScopedResource()
            }
        }
        let bookmark = try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        return Project(name: url.lastPathComponent, bookmark: bookmark)
    }

    /// A new, empty project of Anvil's own.
    static func new(named name: String) throws -> Project {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "/", with: "-")
        guard !name.isEmpty, !name.hasPrefix(".") else {
            throw CocoaError(.fileWriteInvalidFileName)
        }
        let url = own.appendingPathComponent(name, isDirectory: true)
        guard !FileManager.default.fileExists(atPath: url.path) else {
            throw CocoaError(.fileWriteFileExists)
        }
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return Project(name: name, own: name)
    }

    /// Where Ask and Agent work until you open a project, as other agent
    /// apps give you a workspace of their own: one of Anvil's, "Scratch",
    /// made the first time.
    static func scratch() throws -> Project {
        let name = "Scratch"
        let url = own.appendingPathComponent(name, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        return recent.first { $0.own == name } ?? Project(name: name, own: name)
    }

    /// The projects you opened, the latest first.
    static var recent: [Project] {
        get {
            UserDefaults.standard.data(forKey: "projects")
                .flatMap { try? JSONDecoder().decode([Project].self, from: $0) } ?? []
        }
        set {
            UserDefaults.standard.set(try? JSONEncoder().encode(newValue), forKey: "projects")
        }
    }
}

/// Choosing the project: one you had, a folder in Files, or a new one.
struct ProjectsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @State private var recent = Project.recent
    @State private var picking = false
    @State private var naming = false
    @State private var fromGitHub = false
    /// From GitHub, to open once its sheet has gone.
    @State private var brought: Project?
    @State private var name = ""
    @State private var problem: String?

    private var chat: ChatSession { library.chat }

    /// Whether `problem` is on screen.
    private var failed: Binding<Bool> {
        Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })
    }

    var body: some View {
        NavigationStack {
            List {
                if let project = chat.project, let folder = chat.folder {
                    Section("Open") {
                        NavigationLink {
                            FilesView(folder: folder, title: project.name)
                        } label: {
                            Label(project.name, systemImage: "folder.fill")
                        }
                        if githubOrigin(folder: folder.path) != nil {
                            NavigationLink {
                                GitHubSendView(folder: folder)
                            } label: {
                                Label("Send to GitHub", systemImage: "arrow.up.circle")
                            }
                        }
                        Button("Close the project", systemImage: "xmark.circle", role: .destructive) {
                            chat.closeProject()
                        }
                        .disabled(chat.replying)
                    }
                    .listRowBackground(Anvil.surface)
                }
                Section {
                    Button("Open a folder…", systemImage: "folder.badge.plus") { picking = true }
                    Button("Open from GitHub…", systemImage: "arrow.down.circle") { fromGitHub = true }
                    Button("New project", systemImage: "plus") {
                        name = ""
                        naming = true
                    }
                } footer: {
                    Text("A folder in Files, iCloud Drive say, a repository on GitHub, or a new one "
                        + "in Anvil's own: Files, On My iPhone, Anvil, Projects.")
                }
                .listRowBackground(Anvil.surface)
                if !recent.isEmpty {
                    Section("Recent") {
                        ForEach(recent.filter { $0.id != chat.project?.id }) { project in
                            Button {
                                open(project)
                            } label: {
                                Label(project.name, systemImage: project.own == nil ? "folder" : "iphone")
                            }
                            .swipeActions {
                                Button("Forget", systemImage: "minus.circle", role: .destructive) {
                                    recent.removeAll { $0.id == project.id }
                                    Project.recent = recent
                                }
                            }
                        }
                    }
                    .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .navigationTitle("Projects")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .fileImporter(isPresented: $picking, allowedContentTypes: [.folder]) { picked in
                do {
                    open(try Project.picked(picked.get()))
                } catch {
                    problem = error.localizedDescription
                }
            }
            .sheet(isPresented: $fromGitHub, onDismiss: {
                if let project = brought {
                    brought = nil
                    open(project)
                }
            }) {
                GitHubOpenView { project in brought = project }
            }
            .alert("New project", isPresented: $naming) {
                TextField("Name", text: $name)
                Button("Create") {
                    do {
                        open(try Project.new(named: name))
                    } catch {
                        problem = "There's already a project of that name, or it can't be a folder's name."
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .alert("That didn't work", isPresented: failed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(problem ?? "")
            }
        }
    }

    private func open(_ project: Project) {
        if chat.open(project) {
            recent = Project.recent
            dismiss()
        } else {
            problem = "\(project.name) can't be opened: it was moved or deleted, or Anvil "
                + "may no longer read it. Open it again with Open a folder."
        }
    }
}

/// A project's files, as the desktop's Files tab shows them: folders first.
struct FilesView: View {
    let folder: URL
    let title: String
    @State private var entries: [URL] = []

    var body: some View {
        List(entries, id: \.self) { url in
            Group {
                if Self.isFolder(url) {
                    NavigationLink {
                        FilesView(folder: url, title: url.lastPathComponent)
                    } label: {
                        Label(url.lastPathComponent, systemImage: "folder")
                    }
                } else {
                    NavigationLink {
                        FileEditor(url: url)
                    } label: {
                        Label(url.lastPathComponent, systemImage: "doc.text")
                    }
                }
            }
            .listRowBackground(Anvil.surface)
        }
        .anvilForm()
        .overlay {
            if entries.isEmpty {
                ContentUnavailableView("Nothing here yet", systemImage: "folder")
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .task { load() }
        .refreshable { load() }
    }

    private func load() {
        let found = (try? FileManager.default.contentsOfDirectory(
            at: folder, includingPropertiesForKeys: [.isDirectoryKey], options: [.skipsHiddenFiles]
        )) ?? []
        entries = found.sorted { one, other in
            let (a, b) = (Self.isFolder(one), Self.isFolder(other))
            return a != b ? a : one.lastPathComponent.localizedStandardCompare(other.lastPathComponent)
                == .orderedAscending
        }
    }

    static func isFolder(_ url: URL) -> Bool {
        (try? url.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory ?? false
    }
}

/// One file, to read and change.
struct FileEditor: View {
    let url: URL
    @State private var text = ""
    @State private var saved = ""
    @State private var readable = true

    var body: some View {
        Group {
            if readable {
                TextEditor(text: $text)
                    .font(.mono(13))
                    .scrollContentBackground(.hidden)
                    .background(Anvil.code)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
            } else {
                ContentUnavailableView(
                    "Not a text file", systemImage: "doc",
                    description: Text("Anvil reads and changes text files only, up to 1 MB.")
                )
            }
        }
        .navigationTitle(url.lastPathComponent)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            Button("Save") {
                if (try? text.write(to: url, atomically: true, encoding: .utf8)) != nil {
                    saved = text
                }
            }
            .disabled(text == saved)
        }
        .task {
            let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize ?? 0
            let read = size <= 1_000_000 ? (try? Data(contentsOf: url)).flatMap { String(data: $0, encoding: .utf8) } : nil
            readable = read.map { !$0.contains("\u{0}") } ?? false
            text = read ?? ""
            saved = text
        }
    }
}
