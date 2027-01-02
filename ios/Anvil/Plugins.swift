import AuthenticationServices
import SwiftUI
import UniformTypeIdentifiers

/// The plugins on this device and which are on, as on a computer. They're
/// kept in Anvil's folder; which are on is kept here.
@Observable
@MainActor
final class PluginShelf {
    private(set) var all: [PluginInfo] = []
    /// The ones that are on, by name.
    private(set) var on: Set<String>
    /// Every one seen so far: one that's new (the model made it, say) comes on.
    private var known: Set<String>

    init() {
        on = Set(UserDefaults.standard.stringArray(forKey: "plugins.on") ?? [])
        known = Set(UserDefaults.standard.stringArray(forKey: "plugins.known") ?? [])
        refresh()
    }

    /// Reads them again, after one was added or removed.
    func refresh() {
        all = plugins(folder: Folders.anvil.path)
        let names = Set(all.map(\.name))
        for name in names.subtracting(known) {
            on.insert(name)
        }
        known = names
        on.formIntersection(names)
        save()
    }

    func isOn(_ name: String) -> Bool {
        on.contains(name)
    }

    func set(_ name: String, on wanted: Bool) {
        if wanted {
            on.insert(name)
        } else {
            on.remove(name)
        }
        save()
    }

    /// What you can type, from the plugins that are on.
    var commands: [PluginCommand] {
        all.filter { on.contains($0.name) }.flatMap(\.commands)
    }

    /// For a reply or a piece of work: the ones on, and the model may make one
    /// when you say yes.
    var options: PluginsOn {
        PluginsOn(folder: Folders.anvil.path, names: on.sorted(), adding: true)
    }

    private func save() {
        UserDefaults.standard.set(on.sorted(), forKey: "plugins.on")
        UserDefaults.standard.set(known.sorted(), forKey: "plugins.known")
    }
}

/// The desktop's Plugins page: those you have, each with its switch, and a
/// way to add one.
struct PluginsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    /// iOS's own browser page for signing in: it tells only Anvil where it ends.
    @Environment(\.webAuthenticationSession) private var browser
    @State private var picking = false
    @State private var making = false
    @State private var connecting = false
    @State private var problem: String?
    @State private var added: String?
    /// A suggested server that takes keys: they're asked for first.
    @State private var adding: ServerSuggestion?
    /// Searching the MCP Registry, as on a computer.
    @State private var query = ""
    @State private var searching = false
    @State private var found: FoundServers?
    /// The plugin you're signing in for.
    @State private var signingIn: String?

    private var shelf: PluginShelf { library.chat.plugins }

    /// The desktop's suggested tool servers that are sites, less those on
    /// the phone already: read again when the plugins change.
    private var suggested: [ServerSuggestion] {
        let have = Set(shelf.all.map(\.name))
        return suggestedServers(folder: Folders.anvil.path).filter { !have.contains($0.id) }
    }

    /// Whether `problem` is on screen.
    private var failed: Binding<Bool> {
        Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    HStack(alignment: .firstTextBaseline) {
                        Text("Plugins").font(.inter(28, semibold: true))
                        Spacer()
                        Menu {
                            Button("From a folder in Files…", systemImage: "folder") { picking = true }
                            Button("Make one…", systemImage: "square.and.pencil") { making = true }
                            Button("Connect a tool server…", systemImage: "globe") { connecting = true }
                        } label: {
                            Label("Add plugin", systemImage: "plus")
                                .font(.inter(15, semibold: true))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 14)
                                .padding(.vertical, 9)
                                .background(Anvil.accentFill, in: RoundedRectangle(cornerRadius: Anvil.radius))
                        }
                    }
                    if let added {
                        Label(added, systemImage: "info.circle")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.text)
                            .padding(12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Anvil.info.opacity(0.12), in: RoundedRectangle(cornerRadius: Anvil.radius))
                            .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.info.opacity(0.5)))
                    }
                    Text("A plugin brings skills, how-tos the model follows when your message fits "
                        + "them, and commands you type, like /quiz. Turned on, it works in every chat.")
                        .font(.inter(14))
                        .foregroundStyle(Anvil.text2)
                    if shelf.all.isEmpty {
                        empty
                    } else {
                        SectionLabel(text: "On this \(UIDevice.current.model)")
                            .padding(.top, 6)
                        ForEach(shelf.all, id: \.name) { plugin in
                            PluginCard(plugin: plugin, signingIn: signingIn == plugin.name) { site in
                                signIn(plugin.name, site)
                            }
                        }
                    }
                    if !suggested.isEmpty {
                        SectionLabel(text: "Suggested tool servers")
                            .padding(.top, 6)
                        Text("Sites that give the model tools. What it sends them goes there, and "
                            + "it asks you before each use.")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.text2)
                        ForEach(suggested) { server in
                            ServerCard(server: server) { add(server) }
                        }
                    }
                    registry
                }
                .padding(16)
            }
            .background(Anvil.bg)
            .foregroundStyle(Anvil.text)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .fileImporter(isPresented: $picking, allowedContentTypes: [.folder]) { picked in
                install(picked)
            }
            .sheet(isPresented: $making) {
                MakePlugin { name in
                    added = "Made \(name). It's on."
                }
            }
            .sheet(isPresented: $connecting) {
                ConnectServer { name in
                    shelf.refresh()
                    added = "Added \(name). Ask what its tools can do. If it wants you to sign in, "
                        + "that's in the ••• menu of its card."
                }
            }
            .sheet(item: $adding) { server in
                AddServer(server: server) {
                    shelf.refresh()
                    added = "Added \(server.name). Try: \(server.example)"
                }
            }
            .alert("That didn't work", isPresented: failed) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(problem ?? "")
            }
        }
        .task { shelf.refresh() }
    }

    private var empty: some View {
        VStack(spacing: 10) {
            Image(systemName: "powerplug")
                .font(.system(size: 28))
                .foregroundStyle(Anvil.accent)
            Text("No plugins yet").font(.inter(17, semibold: true))
            Text("Add one from a folder in Files: one with a plugin.json, skills, commands or an "
                + "AGENTS.md. Or make your own: what it's for, and what the model should do.")
                .font(.inter(14))
                .foregroundStyle(Anvil.text2)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .card(padding: 20, radius: 10)
    }

    /// The desktop's search of the MCP Registry: its servers on the web.
    @ViewBuilder
    private var registry: some View {
        SectionLabel(text: "MCP Registry")
            .padding(.top, 6)
        HStack(spacing: 8) {
            Image(systemName: "magnifyingglass").foregroundStyle(Anvil.text3)
            TextField("Search the MCP Registry", text: $query)
                .font(.inter(15))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .submitLabel(.search)
                .onSubmit { search() }
            if searching {
                ProgressView()
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .background(Anvil.surface, in: RoundedRectangle(cornerRadius: Anvil.radius))
        .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.border))
        if let found {
            let have = Set(shelf.all.map(\.name))
            let shown = found.servers.filter { !have.contains($0.id) }
            ForEach(Array(shown.enumerated()), id: \.offset) { _, server in
                ServerCard(server: server) { add(server) }
            }
            if shown.isEmpty && found.other == 0 {
                Text("Nothing there for “\(query)”.").font(.inter(14)).foregroundStyle(Anvil.text3)
            }
            if found.other > 0 {
                Text("\(found.other) more \(found.other == 1 ? "needs" : "need") a computer: "
                    + "they're programs, which iOS lets no app start.")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
            }
        } else {
            Text("Anyone can add to the registry, and Anvil doesn't check what's there: read a "
                + "server's page before you add it.")
                .font(.inter(13))
                .foregroundStyle(Anvil.text3)
        }
    }

    private func search() {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, !searching else {
            return
        }
        searching = true
        let folder = Folders.anvil.path
        Task {
            do {
                found = try await Task.detached(priority: .userInitiated) {
                    try searchServers(folder: folder, text: text)
                }.value
            } catch {
                problem = message(error)
            }
            searching = false
        }
    }

    /// One with no keys is added at once; one with keys asks for them.
    private func add(_ server: ServerSuggestion) {
        guard server.keys.isEmpty else {
            adding = server
            return
        }
        do {
            let plugin = try ServerCard.add(server, keys: [:])
            shelf.refresh()
            if server.signsIn, let site = plugin.servers.first {
                signIn(plugin.name, site, then: "Try: \(server.example)")
            } else {
                added = "Added \(server.name). Try: \(server.example)"
            }
        } catch {
            problem = message(error)
        }
    }

    /// Shows the site's sign-in page, and keeps what it gives in the keychain.
    private func signIn(_ plugin: String, _ site: PluginSite, then next: String? = nil) {
        guard signingIn == nil else {
            return
        }
        signingIn = plugin
        added = nil
        let folder = Folders.anvil.path
        let name = site.name
        Task {
            do {
                let asking = try await Task.detached(priority: .userInitiated) {
                    try startSignIn(folder: folder, plugin: plugin, server: name)
                }.value
                if let page = URL(string: asking.page()) {
                    let end = try await browser.authenticate(
                        using: page, callbackURLScheme: asking.scheme()
                    )
                    _ = try await Task.detached(priority: .userInitiated) {
                        try asking.finish(answer: end.absoluteString)
                    }.value
                    added = ["You're signed in to \(plugin).", next].compactMap { $0 }
                        .joined(separator: " ")
                }
            } catch let error as ASWebAuthenticationSessionError where error.code == .canceledLogin {
                // You closed the page: its card still has Sign in.
            } catch {
                problem = message(error)
            }
            shelf.refresh()
            signingIn = nil
        }
    }

    private func install(_ picked: Result<URL, Error>) {
        do {
            let url = try picked.get()
            let opened = url.startAccessingSecurityScopedResource()
            defer {
                if opened {
                    url.stopAccessingSecurityScopedResource()
                }
            }
            let names = try installPlugins(folder: Folders.anvil.path, from: url.path)
            shelf.refresh()
            added = "Installed \(names.joined(separator: ", ")). "
                + (names.count == 1 ? "It's on." : "They're on.")
        } catch {
            problem = message(error)
        }
    }
}

/// A plugin: what it is, what's in it, and its switch.
struct PluginCard: View {
    @Environment(Library.self) private var library
    let plugin: PluginInfo
    let signingIn: Bool
    let signIn: (PluginSite) -> Void
    @State private var removing = false
    @State private var choosing = false
    @State private var problem: String?

    private var shelf: PluginShelf { library.chat.plugins }

    private var contents: String {
        var parts: [String] = []
        let count = { (n: Int, one: String, many: String) in "\(n) \(n == 1 ? one : many)" }
        if !plugin.skills.isEmpty {
            parts.append(count(plugin.skills.count, "skill", "skills"))
        }
        if !plugin.commands.isEmpty {
            parts.append(plugin.commands.map { "/\($0.name)" }.joined(separator: " "))
        }
        if plugin.always {
            parts.append("adds to every message")
        }
        if !plugin.sites.isEmpty {
            let hosts = plugin.sites.map { URLComponents(string: $0)?.host ?? $0 }
            parts.append("tools from " + hosts.joined(separator: ", "))
        }
        return parts.isEmpty ? "Nothing the phone uses" : parts.joined(separator: " · ")
    }

    var body: some View {
        let on = Binding(get: { shelf.isOn(plugin.name) }, set: { shelf.set(plugin.name, on: $0) })
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top) {
                Image(systemName: "powerplug")
                    .font(.system(size: 17))
                    .foregroundStyle(Anvil.accent)
                Spacer()
                Menu {
                    Text(plugin.origin)
                    if !plugin.servers.isEmpty {
                        Button("Tools…", systemImage: "slider.horizontal.3") { choosing = true }
                    }
                    ForEach(plugin.servers.filter(\.signsIn), id: \.name) { site in
                        if site.signedIn {
                            Button("Sign in to \(site.host) again…", systemImage: "person.badge.key") {
                                signIn(site)
                            }
                            Button("Sign out of \(site.host)", systemImage: "person.slash") {
                                leave(site)
                            }
                        } else {
                            Button("Sign in to \(site.host)…", systemImage: "person.badge.key") {
                                signIn(site)
                            }
                        }
                    }
                    Button("Remove", systemImage: "trash", role: .destructive) { removing = true }
                } label: {
                    Image(systemName: "ellipsis")
                        .font(.system(size: 15))
                        .foregroundStyle(Anvil.text3)
                        .frame(width: 30, height: 24)
                }
                .accessibilityLabel("More about \(plugin.name)")
            }
            Text(plugin.name).font(.inter(17, semibold: true))
            if !plugin.description.isEmpty {
                Text(plugin.description).font(.inter(15)).foregroundStyle(Anvil.text2)
            }
            if let problem = plugin.problem {
                Label(problem, systemImage: "exclamationmark.triangle")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.warn)
            }
            ForEach(plugin.unused, id: \.self) { part in
                Text(part).font(.inter(13)).foregroundStyle(Anvil.text3)
            }
            if signingIn {
                HStack(spacing: 8) {
                    ProgressView()
                    Text("Signing in…").font(.inter(14)).foregroundStyle(Anvil.text2)
                }
            } else {
                // Those that do nothing before you sign in. Others may not
                // even have accounts: they're in the menu.
                ForEach(plugin.servers.filter { $0.wantsSignIn && !$0.signedIn }, id: \.name) { site in
                    HStack {
                        Label("It works once you sign in.", systemImage: "person.badge.key")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.warn)
                        Spacer()
                        Button("Sign in") { signIn(site) }
                            .buttonStyle(SecondaryButton())
                            .accessibilityLabel("Sign in to \(plugin.name)")
                    }
                }
            }
            if let problem {
                Text(problem).font(.inter(13)).foregroundStyle(Anvil.bad)
            }
            HStack(spacing: 10) {
                Toggle("On", isOn: on)
                    .labelsHidden()
                    .tint(Anvil.accentFill)
                Text(contents)
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
                    .lineLimit(2)
            }
            .padding(.top, 4)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .card(padding: 14, radius: 10)
        .sheet(isPresented: $choosing, onDismiss: { shelf.refresh() }) {
            SiteTools(plugin: plugin)
        }
        .confirmationDialog("Remove \(plugin.name)?", isPresented: $removing, titleVisibility: .visible) {
            Button("Remove", role: .destructive) {
                try? removePlugin(folder: Folders.anvil.path, name: plugin.name)
                shelf.refresh()
            }
        } message: {
            Text("Its files go from this device. Anything you made with it stays, your flashcards too: "
                + "you delete a deck under Flashcards.")
        }
    }

    private func leave(_ site: PluginSite) {
        do {
            _ = try signOut(folder: Folders.anvil.path, plugin: plugin.name, server: site.name)
            problem = nil
        } catch {
            problem = message(error)
        }
        shelf.refresh()
    }
}

extension PluginSite {
    /// "calendarmcp.googleapis.com", to name it by.
    var host: String { URLComponents(string: address)?.host ?? name }
}

/// The tools of a plugin's sites, each with its switch, as on a computer:
/// every one that's on goes into every message.
struct SiteTools: View {
    @Environment(\.dismiss) private var dismiss
    let plugin: PluginInfo
    /// The same plugin, once something here changed it.
    @State private var changed: PluginInfo?
    /// The sites that are being asked.
    @State private var asking: Set<String> = []
    @State private var problem: String?

    private var sites: [PluginSite] { (changed ?? plugin).servers }

    private var total: Int {
        sites.flatMap(\.tools).filter(\.on).reduce(0) { $0 + Int($1.tokens) }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text("Every tool that's on goes into every message. Switch off the ones you "
                        + "don't need: answers start sooner, and the model picks the right one more often.")
                    if total > 0 {
                        Text("On now: about \(total) tokens of each message.")
                            .foregroundStyle(Anvil.text2)
                    }
                }
                .listRowBackground(Anvil.surface)
                ForEach(sites, id: \.name) { site in
                    Section {
                        if asking.contains(site.name) {
                            HStack(spacing: 8) {
                                ProgressView()
                                Text("Asking which tools it has…")
                            }
                        }
                        ForEach(site.tools, id: \.name) { tool in
                            Toggle(isOn: isOn(tool, of: site)) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(tool.title)
                                    if !tool.description.isEmpty {
                                        Text(tool.description)
                                            .font(.inter(13))
                                            .foregroundStyle(Anvil.text2)
                                            .lineLimit(3)
                                    }
                                    Text("about \(tool.tokens) tokens")
                                        .font(.inter(12))
                                        .foregroundStyle(Anvil.text3)
                                }
                            }
                            .tint(Anvil.accentFill)
                        }
                    } header: {
                        SectionLabel(text: site.host)
                    }
                    .listRowBackground(Anvil.surface)
                }
                if let problem {
                    Text(problem).foregroundStyle(Anvil.bad)
                        .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .navigationTitle("Tools")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .task {
            for site in sites where site.tools.isEmpty {
                await ask(site.name)
            }
        }
    }

    private func isOn(_ tool: SiteTool, of site: PluginSite) -> Binding<Bool> {
        Binding(get: { tool.on }, set: { wanted in
            do {
                changed = try setTool(
                    folder: Folders.anvil.path, plugin: plugin.name, server: site.name,
                    tool: tool.name, on: wanted
                )
            } catch {
                problem = message(error)
            }
        })
    }

    private func ask(_ site: String) async {
        let folder = Folders.anvil.path
        let name = plugin.name
        asking.insert(site)
        do {
            changed = try await Task.detached(priority: .userInitiated) {
                try readTools(folder: folder, plugin: name, server: site)
            }.value
        } catch {
            problem = message(error)
        }
        asking.remove(site)
    }
}

extension ServerSuggestion: Identifiable {}

/// A tool server Anvil suggests, or the registry has: what it's for, and Add.
struct ServerCard: View {
    let server: ServerSuggestion
    let add: () -> Void

    /// Adds it: one Anvil suggests by its name, one from the registry with
    /// the settings the search gave.
    static func add(_ server: ServerSuggestion, keys: [String: String]) throws -> PluginInfo {
        if server.settings.isEmpty {
            return try addServer(folder: Folders.anvil.path, id: server.id, keys: keys)
        }
        return try addFoundServer(folder: Folders.anvil.path, server: server, keys: keys)
    }

    /// The key it can't do without, if any.
    private var needs: String? {
        server.keys.first { !$0.optional }.map { "Needs your \($0.label.lowercased())." }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Label(server.name, systemImage: "globe")
                    .font(.inter(17, semibold: true))
                    .labelStyle(AccentIcon())
                Spacer()
                Button("Add", action: add)
                    .buttonStyle(SecondaryButton())
                    .accessibilityLabel("Add \(server.name)")
            }
            Text(server.about).font(.inter(15)).foregroundStyle(Anvil.text2)
                .lineLimit(4)
            if !server.address.isEmpty {
                Text(server.address)
                    .font(.mono(12))
                    .foregroundStyle(Anvil.text3)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            if let note = server.note {
                Text(note).font(.inter(13)).foregroundStyle(Anvil.text3)
            }
            if let needs {
                Text(needs).font(.inter(13)).foregroundStyle(Anvil.text3)
            }
            if server.signsIn {
                Text("You sign in on its own page.").font(.inter(13)).foregroundStyle(Anvil.text3)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .card(padding: 14, radius: 10)
    }
}

/// Adding a suggested server that takes keys: each one, where to get it,
/// and what's for.
struct AddServer: View {
    @Environment(\.dismiss) private var dismiss
    let server: ServerSuggestion
    let added: () -> Void
    @State private var keys: [String: String] = [:]
    @State private var problem: String?

    /// Every key it can't do without has something in it.
    private var ready: Bool {
        server.keys.allSatisfy { key in
            key.optional || !(keys[key.name] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text(server.about)
                    if let page = URL(string: server.page) {
                        Link("Its page", destination: page)
                    }
                }
                .listRowBackground(Anvil.surface)
                ForEach(server.keys, id: \.name) { key in
                    let text = Binding(get: { keys[key.name] ?? "" }, set: { keys[key.name] = $0 })
                    Section {
                        if key.secret {
                            SecureField(key.label, text: text)
                        } else {
                            TextField(key.label, text: text)
                        }
                        if let link = URL(string: key.link) {
                            Link("Get one", destination: link)
                        }
                    } header: {
                        SectionLabel(text: key.optional ? "\(key.label), if you like" : key.label)
                    } footer: {
                        Text(key.how + " It stays in this iPhone's keychain.")
                    }
                    .listRowBackground(Anvil.surface)
                }
                if let problem {
                    Text(problem).foregroundStyle(Anvil.bad)
                        .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .navigationTitle("Add \(server.name)")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Add") { add() }.disabled(!ready)
                }
            }
        }
    }

    private func add() {
        do {
            _ = try ServerCard.add(server, keys: keys)
            added()
            dismiss()
        } catch {
            problem = message(error)
        }
    }
}

/// The desktop's "Connect a tool server…": its address, or the settings its
/// page gives you to paste.
struct ConnectServer: View {
    @Environment(\.dismiss) private var dismiss
    let added: (String) -> Void
    @State private var pasted = ""
    @State private var name = ""
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("https://mcp.deepwiki.com/mcp", text: $pasted, axis: .vertical)
                        .font(.mono(14))
                        .lineLimit(1...8)
                } header: {
                    SectionLabel(text: "Address or settings")
                } footer: {
                    Text("A tool server on the web: its address, or the settings its page tells you "
                        + "to paste. A key in them goes to this iPhone's keychain, not into the plugin. "
                        + "Servers that are programs need a computer.")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    TextField("Its name, if you like", text: $name)
                } header: {
                    SectionLabel(text: "Name")
                }
                .listRowBackground(Anvil.surface)
                if let problem {
                    Text(problem).foregroundStyle(Anvil.bad)
                        .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .navigationTitle("Connect a tool server")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Connect") { connect() }
                        .disabled(pasted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    private func connect() {
        do {
            let plugin = try connectServer(folder: Folders.anvil.path, name: name, pasted: pasted)
            added(plugin.name)
            dismiss()
        } catch {
            problem = message(error)
        }
    }
}

/// Making a plugin of your own: one skill, in your words.
struct MakePlugin: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    let made: (String) -> Void
    @State private var name = ""
    @State private var about = ""
    @State private var instructions = ""
    @State private var problem: String?

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Packing lists", text: $name)
                } header: {
                    SectionLabel(text: "Name")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    TextField("Makes a packing list for a trip.", text: $about, axis: .vertical)
                } header: {
                    SectionLabel(text: "What it's for")
                } footer: {
                    Text("The model picks it by this, when your message fits.")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    TextEditor(text: $instructions)
                        .font(.inter(15))
                        .frame(minHeight: 160)
                } header: {
                    SectionLabel(text: "What the model should do")
                } footer: {
                    Text("Step by step, the way you'd tell a person: \"Ask where and for how long, "
                        + "then list what to bring by category.\"")
                }
                .listRowBackground(Anvil.surface)
                if let problem {
                    Text(problem).foregroundStyle(Anvil.bad)
                        .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .navigationTitle("Make a plugin")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Make") { make() }
                        .disabled([name, about, instructions].contains {
                            $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        })
                }
            }
        }
    }

    private func make() {
        do {
            let plugin = try makePlugin(
                folder: Folders.anvil.path, name: name, description: about, instructions: instructions
            )
            library.chat.plugins.refresh()
            made(plugin.name)
            dismiss()
        } catch {
            problem = message(error)
        }
    }
}

/// The project's files to pin, as you type `@`.
struct FileSuggestions: View {
    let paths: [String]
    let pick: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(paths, id: \.self) { path in
                Button {
                    pick(path)
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "doc.text").font(.system(size: 13)).foregroundStyle(Anvil.text3)
                        let slash = path.lastIndex(of: "/").map { path.index(after: $0) } ?? path.startIndex
                        (Text(path[..<slash]).foregroundStyle(Anvil.text3) + Text(path[slash...]).foregroundStyle(Anvil.text))
                            .font(.inter(14))
                            .lineLimit(1)
                            .truncationMode(.head)
                        Spacer()
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.vertical, 4)
        .background(Anvil.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Anvil.borderStrong))
    }
}

/// What you can type, as you type `/`: the desktop's suggestions over the
/// message box.
struct CommandSuggestions: View {
    let commands: [PluginCommand]
    let pick: (PluginCommand) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(commands.prefix(6), id: \.name) { command in
                Button {
                    pick(command)
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text("/\(command.name)").font(.mono(14)).foregroundStyle(Anvil.text)
                            if !command.hint.isEmpty {
                                Text(command.hint).font(.mono(13)).foregroundStyle(Anvil.text3)
                            }
                            Spacer()
                            Text(command.plugin).font(.inter(12)).foregroundStyle(Anvil.text3)
                        }
                        if !command.description.isEmpty {
                            Text(command.description)
                                .font(.inter(13))
                                .foregroundStyle(Anvil.text2)
                                .lineLimit(1)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.vertical, 4)
        .background(Anvil.surface, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Anvil.borderStrong))
    }
}
