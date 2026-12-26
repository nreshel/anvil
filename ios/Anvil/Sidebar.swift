import SwiftUI

/// The desktop's sidebar: Anvil, a new chat, the project, your chats with
/// what each waits for, and Settings with the theme at the bottom.
struct Sidebar: View {
    @Environment(Library.self) private var library
    @Environment(\.colorScheme) private var scheme
    @AppStorage("theme") private var theme = Anvil.Choice.system.rawValue
    @State private var chats: [SavedChat] = []
    @State private var query = ""
    @State private var showingSettings = false
    @State private var showingProjects = false
    @State private var showingFiles = false
    @State private var showingPlugins = false
    @State private var showingFlashcards = false
    @State private var flashcards = FlashcardShelf()
    @State private var renaming: SavedChat?
    @State private var name = ""

    private var chat: ChatSession { library.chat }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                BrandMark(size: 26)
                Text("Anvil").font(.inter(19, semibold: true)).foregroundStyle(Anvil.text)
            }
            .padding(.horizontal, 16)
            .padding(.top, 14)
            .padding(.bottom, 16)
            Button {
                chat.clear()
                library.sidebar = false
            } label: {
                Label("New chat", systemImage: "plus")
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(SecondaryButton())
            .padding(.horizontal, 10)
            if chat.developer {
                project
            }
            chatList
            footer
        }
        .background(Anvil.sidebar.ignoresSafeArea())
        .overlay(alignment: .trailing) {
            Rectangle().fill(Anvil.border).frame(width: 1).ignoresSafeArea()
        }
        .task {
            chats = SavedChat.all()
            flashcards.refresh()
        }
        .onChange(of: chat.chatID) { chats = SavedChat.all() }
        .onChange(of: chat.replying) {
            chats = SavedChat.all()
            // The model may have added some.
            flashcards.refresh()
        }
        .onChange(of: library.sidebar) { flashcards.refresh() }
        .sheet(isPresented: $showingSettings) { SettingsView() }
        .sheet(isPresented: $showingProjects) { ProjectsView() }
        .sheet(isPresented: $showingPlugins) { PluginsView() }
        .sheet(isPresented: $showingFlashcards) { FlashcardsView(shelf: flashcards) }
        .sheet(isPresented: $showingFiles) {
            if let project = chat.project, let folder = chat.folder {
                NavigationStack {
                    FilesView(folder: folder, title: project.name)
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") { showingFiles = false }
                            }
                        }
                }
            }
        }
        .alert("Rename this chat", isPresented: Binding(
            get: { renaming != nil },
            set: { if !$0 { renaming = nil } }
        )) {
            TextField("Name", text: $name)
            Button("Rename") { rename() }
            Button("Cancel", role: .cancel) {}
        }
    }

    /// PROJECT, and the one open: Ask and Agent work in it.
    private var project: some View {
        VStack(alignment: .leading, spacing: 8) {
            SectionLabel(text: "Project")
            Menu {
                ForEach(Project.recent.filter { $0.id != chat.project?.id }) { project in
                    Button(project.name, systemImage: project.own == nil ? "folder" : "iphone") {
                        if !chat.open(project) {
                            showingProjects = true
                        }
                    }
                }
                Divider()
                if chat.project != nil {
                    Button("Its files", systemImage: "doc.text") { showingFiles = true }
                }
                Button("Open or make a project…", systemImage: "folder.badge.plus") { showingProjects = true }
                if chat.project != nil {
                    Button("Close the project", systemImage: "xmark", role: .destructive) { chat.closeProject() }
                }
            } label: {
                HStack {
                    Text(chat.project?.name ?? "No project").lineLimit(1)
                    Spacer()
                    Image(systemName: "chevron.down").font(.system(size: 11, weight: .semibold))
                }
                .font(.inter(15))
                .foregroundStyle(chat.project == nil ? Anvil.text3 : Anvil.text)
                .padding(.horizontal, 10)
                .padding(.vertical, 9)
                .background(Anvil.raised, in: RoundedRectangle(cornerRadius: Anvil.radius))
                .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
            }
            .disabled(chat.replying)
        }
        .padding(.horizontal, 10)
        .padding(.top, 22)
    }

    private var shown: [SavedChat] { chats.filter { $0.contains(query) } }

    /// CHATS: the latest first, each with what it waits for.
    private var chatList: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                SectionLabel(text: "Chats")
                Spacer()
                if !chats.isEmpty {
                    Text("\(chats.count)").font(.inter(12)).foregroundStyle(Anvil.text3)
                }
            }
            .padding(.horizontal, 16)
            if chats.count > 4 {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass").font(.system(size: 13))
                    TextField("Search chats", text: $query)
                }
                .font(.inter(14))
                .foregroundStyle(Anvil.text2)
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                .background(Anvil.raised, in: RoundedRectangle(cornerRadius: Anvil.radius))
                .padding(.horizontal, 10)
            }
            if chats.isEmpty {
                Text("Nothing yet. Ask something to start one.")
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text3)
                    .padding(.horizontal, 16)
                Spacer(minLength: 0)
            } else {
                List {
                    ForEach(shown) { kept in
                        chatRow(kept)
                    }
                }
                .listStyle(.plain)
                .scrollContentBackground(.hidden)
            }
        }
        .padding(.top, 22)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    private func chatRow(_ kept: SavedChat) -> some View {
        let current = kept.id == chat.chatID
        let status = current ? chat.status : ChatSession.status(of: kept.lines)
        let when = kept.updated.formatted(.relative(presentation: .named))
        return HStack(alignment: .top, spacing: 9) {
            Circle()
                .fill(status?.color ?? .clear)
                .frame(width: 7, height: 7)
                .padding(.top, 7)
            VStack(alignment: .leading, spacing: 2) {
                Text(current ? (chat.title ?? kept.title) : kept.title)
                    .font(.inter(15))
                    .foregroundStyle(Anvil.text)
                    .lineLimit(1)
                Text(status.map { "\($0.name) · \(when)" } ?? when)
                    .font(.inter(12))
                    .foregroundStyle(Anvil.text3)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
        }
        .padding(.vertical, 7)
        .padding(.horizontal, 8)
        .background(current ? Anvil.raised : Color.clear, in: RoundedRectangle(cornerRadius: Anvil.radius))
        .contentShape(Rectangle())
        .onTapGesture {
            chat.open(kept)
            library.sidebar = false
        }
        .listRowBackground(Color.clear)
        .listRowSeparator(.hidden)
        .listRowInsets(EdgeInsets(top: 1, leading: 10, bottom: 1, trailing: 10))
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(current ? [.isButton, .isSelected] : .isButton)
        .contextMenu {
            Button("Rename", systemImage: "pencil") {
                name = kept.title
                renaming = kept
            }
            ShareLink(item: kept.markdown, subject: Text(kept.title)) {
                Label("Share", systemImage: "square.and.arrow.up")
            }
            Button("Delete", systemImage: "trash", role: .destructive) { delete(kept) }
        }
    }

    /// Flashcards, Plugins, Settings and the theme: as the desktop's sidebar
    /// ends.
    private var footer: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                showingFlashcards = true
            } label: {
                HStack {
                    Label("Flashcards", systemImage: "rectangle.on.rectangle.angled")
                        .font(.inter(15))
                        .foregroundStyle(Anvil.text)
                    Spacer()
                    if flashcards.today > 0 {
                        Text("\(flashcards.today)")
                            .font(.inter(13))
                            .foregroundStyle(Anvil.accent)
                            .accessibilityLabel("\(flashcards.today) to do today")
                    }
                }
                .padding(.vertical, 8)
                .padding(.horizontal, 8)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.top, 6)
            Button {
                showingPlugins = true
            } label: {
                Label("Plugins", systemImage: "powerplug")
                    .font(.inter(15))
                    .foregroundStyle(Anvil.text)
                    .padding(.vertical, 8)
                    .padding(.horizontal, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            settingsRow
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 8)
        .overlay(alignment: .top) { Rectangle().fill(Anvil.border).frame(height: 1) }
    }

    private var settingsRow: some View {
        HStack {
            Button {
                showingSettings = true
            } label: {
                Label("Settings", systemImage: "gearshape")
                    .font(.inter(15))
                    .foregroundStyle(Anvil.text)
                    .padding(.vertical, 8)
                    .padding(.horizontal, 8)
            }
            .buttonStyle(.plain)
            Spacer()
            Button(scheme == .dark ? "Light theme" : "Dark theme", systemImage: scheme == .dark ? "sun.max" : "moon") {
                theme = (scheme == .dark ? Anvil.Choice.light : Anvil.Choice.dark).rawValue
            }
            .buttonStyle(IconButton())
        }
    }

    private func rename() {
        guard var kept = renaming else {
            return
        }
        if kept.id == chat.chatID {
            chat.rename(to: name)
        } else {
            let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !title.isEmpty else {
                return
            }
            kept.title = title
            kept.save()
        }
        chats = SavedChat.all()
    }

    private func delete(_ kept: SavedChat) {
        if kept.id == chat.chatID {
            chat.clear()
        }
        SavedChat.delete(kept.id)
        chats.removeAll { $0.id == kept.id }
    }
}
