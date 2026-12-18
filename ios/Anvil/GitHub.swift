import SwiftUI

/// A repository on GitHub, brought in as a project of Anvil's own: its files,
/// with no git, as other agent apps give you a workspace of a repository.
struct GitHubOpenView: View {
    /// Called with the new project, once its files are here.
    let opened: (Project) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var address = ""
    @State private var branch = ""
    @State private var working = false
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("owner/repository, or its link", text: $address)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                    TextField("Branch (its own if empty)", text: $branch)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                } footer: {
                    Text(githubHasToken()
                        ? "With your GitHub plugin's token: private repositories too, and changes can go back as a pull request."
                        : "Public repositories only, until you add the GitHub plugin with a token. It's needed to send changes back too.")
                }
                .listRowBackground(Anvil.surface)
                if let problem {
                    Section {
                        Text(problem).foregroundStyle(Anvil.bad)
                    }
                    .listRowBackground(Anvil.surface)
                }
                Section {
                    Button {
                        open()
                    } label: {
                        if working {
                            HStack {
                                ProgressView()
                                Text("Bringing its files…")
                            }
                        } else {
                            Text("Open")
                        }
                    }
                    .disabled(working || address.trimmingCharacters(in: .whitespaces).isEmpty)
                }
                .listRowBackground(Anvil.surface)
            }
            .anvilForm()
            .navigationTitle("Open from GitHub")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(working)
                }
            }
            .interactiveDismissDisabled(working)
        }
    }

    private func open() {
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let branch = branch.trimmingCharacters(in: .whitespacesAndNewlines)
        problem = nil
        let name: String
        do {
            name = Self.freeName(try githubName(address: address))
        } catch {
            problem = message(error)
            return
        }
        working = true
        let folder = Project.own.appendingPathComponent(name, isDirectory: true)
        Task {
            do {
                _ = try await Task.detached(priority: .userInitiated) {
                    try githubOpen(folder: folder.path, address: address, branch: branch.isEmpty ? nil : branch)
                }.value
                opened(Project(name: name, own: name))
                dismiss()
            } catch {
                problem = message(error)
            }
            working = false
        }
    }

    /// `name`, or "name 2" and on if a project of Anvil's has it already.
    static func freeName(_ name: String, in folder: URL = Project.own) -> String {
        var free = name
        var number = 2
        while FileManager.default.fileExists(atPath: folder.appendingPathComponent(free).path) {
            free = "\(name) \(number)"
            number += 1
        }
        return free
    }
}

/// What changed in a project from GitHub, sent back on a branch of its own
/// with a pull request, for you to look at and merge on GitHub.
struct GitHubSendView: View {
    let folder: URL
    @State private var origin: GitHubOrigin?
    @State private var changes: [ChangedFile] = []
    @State private var title = ""
    @State private var branch = ""
    /// You typed a branch: it's no longer named after the title.
    @State private var namedBranch = false
    @State private var body_ = ""
    @State private var working = false
    @State private var problem: String?
    @State private var sent: URL?

    var body: some View {
        Form {
            if let origin {
                Section {
                    LabeledContent("From", value: "\(origin.address), \(origin.branch)")
                    if let pull = origin.pullRequest.flatMap(URL.init(string:)) {
                        Link("The last pull request", destination: pull)
                    }
                }
                .listRowBackground(Anvil.surface)
            }
            Section(changes.isEmpty ? "Nothing changed" : "\(changes.count) changed") {
                ForEach(changes, id: \.path) { file in
                    Label(file.path, systemImage: Self.symbol(file.change))
                        .foregroundStyle(Self.color(file.change))
                        .font(.anvilSmall)
                }
            }
            .listRowBackground(Anvil.surface)
            if !changes.isEmpty {
                Section {
                    TextField("What it does", text: $title)
                        .onChange(of: title) {
                            if !namedBranch, origin?.sentBranch == nil {
                                branch = githubBranchFor(title: title)
                            }
                        }
                    TextField("Branch", text: Binding(get: { branch }, set: {
                        branch = $0
                        namedBranch = true
                    }))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    TextField("More about it (optional)", text: $body_, axis: .vertical)
                        .lineLimit(2...6)
                } footer: {
                    Text(origin?.sentBranch == branch
                        ? "Adds to the pull request these changes went to last."
                        : "A new branch with a pull request into \(origin?.branch ?? "its branch"). Nothing changes on GitHub until you merge it.")
                }
                .listRowBackground(Anvil.surface)
            }
            if let problem {
                Section {
                    Text(problem).foregroundStyle(Anvil.bad)
                }
                .listRowBackground(Anvil.surface)
            }
            if let sent {
                Section {
                    Link("Open the pull request", destination: sent)
                }
                .listRowBackground(Anvil.surface)
            }
            if !changes.isEmpty {
                Section {
                    Button {
                        send()
                    } label: {
                        if working {
                            HStack {
                                ProgressView()
                                Text("Sending…")
                            }
                        } else {
                            Text("Send as a pull request")
                        }
                    }
                    .disabled(working || branch.trimmingCharacters(in: .whitespaces).isEmpty)
                }
                .listRowBackground(Anvil.surface)
            }
        }
        .anvilForm()
        .navigationTitle("Send to GitHub")
        .navigationBarTitleDisplayMode(.inline)
        .task { load() }
        .refreshable { load() }
    }

    private func load() {
        origin = githubOrigin(folder: folder.path)
        do {
            changes = try githubChanges(folder: folder.path)
        } catch {
            changes = []
            problem = message(error)
        }
        if branch.isEmpty {
            branch = origin?.sentBranch ?? githubBranchFor(title: title)
        }
    }

    private func send() {
        let (path, branch, title, body) = (folder.path, branch, title, body_)
        working = true
        problem = nil
        Task {
            do {
                let url = try await Task.detached(priority: .userInitiated) {
                    try githubSend(folder: path, branch: branch, title: title, body: body)
                }.value
                sent = URL(string: url)
                load()
            } catch {
                problem = message(error)
            }
            working = false
        }
    }

    static func symbol(_ change: FileChange) -> String {
        switch change {
        case .added: "plus.circle"
        case .changed: "pencil.circle"
        case .deleted: "minus.circle"
        }
    }

    static func color(_ change: FileChange) -> Color {
        switch change {
        case .added: Anvil.good
        case .changed: Anvil.text
        case .deleted: Anvil.bad
        }
    }
}
