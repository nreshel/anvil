import SwiftUI

/// What the model is told, what it knows about you, how Anvil looks, and
/// the model itself.
struct SettingsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @AppStorage("theme") private var theme = Anvil.Choice.system.rawValue
    @State private var aboutYou = memoryText(folder: Folders.anvil.path)
    /// Your own key for the search service shown; kept when you leave.
    @State private var key = ""

    var body: some View {
        @Bindable var chat = library.chat
        @Bindable var voice = library.voice
        NavigationStack {
            Form {
                Section {
                    Picker("Theme", selection: $theme) {
                        ForEach(Anvil.Choice.allCases) { choice in
                            Text(choice.name).tag(choice.rawValue)
                        }
                    }
                    .pickerStyle(.segmented)
                } header: {
                    SectionLabel(text: "Appearance")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    TextEditor(text: $chat.instructions)
                        .font(.inter(15))
                        .frame(minHeight: 140)
                    Button("Back to the usual") { chat.instructions = ChatSession.usualInstructions }
                        .disabled(chat.instructions == ChatSession.usualInstructions)
                } header: {
                    SectionLabel(text: "Instructions")
                } footer: {
                    Text("The model reads these before every chat: who to be, how to answer.")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    Toggle("Memory", isOn: $chat.memory)
                    if chat.memory {
                        Toggle("Remember without asking", isOn: $chat.remembersFreely)
                        TextEditor(text: $aboutYou)
                            .font(.inter(15))
                            .frame(minHeight: 100)
                            .accessibilityLabel("About you")
                            .overlay(alignment: .topLeading) {
                                if aboutYou.isEmpty {
                                    Text("Nothing yet. Tell Anvil something about you, or write it here.")
                                        .foregroundStyle(Anvil.text3)
                                        .padding(.top, 8)
                                        .padding(.leading, 5)
                                        .allowsHitTesting(false)
                                }
                            }
                    }
                } header: {
                    SectionLabel(text: "About you")
                } footer: {
                    Text(chat.remembersFreely
                        ? "Anvil reads this in every chat, and adds to it without asking. It stays on this device."
                        : "Anvil reads this in every chat, and asks before it adds to it. It stays on this device.")
                }
                .listRowBackground(Anvil.surface)
                DocumentsSection()
                Section {
                    Picker("Read answers aloud", selection: $voice.aloud) {
                        ForEach(Voice.Aloud.allCases) { choice in
                            Text(choice.name).tag(choice)
                        }
                    }
                } header: {
                    SectionLabel(text: "Voice")
                } footer: {
                    Text("Tap the microphone in the message box and talk, or the orange button to talk hands-free. "
                        + "Your voice stays on this device. "
                        + "In Silent Mode, answers are read by themselves only when you talk hands-free: tap the speaker under one to hear it. "
                        + "For a better voice, download one in the iPhone's Settings, under Accessibility.")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    Toggle("Developer mode", isOn: $chat.developer)
                    if chat.developer {
                        Stepper(value: $chat.steps, in: 4...200, step: 4) {
                            LabeledContent("Steps before asking", value: "\(chat.steps)")
                        }
                    }
                } header: {
                    SectionLabel(text: "Developer")
                } footer: {
                    Text("Adds Ask and Agent, as on a computer: the model reads a project's files to "
                        + "answer, or changes them for you to review. It can't run commands: iOS lets "
                        + "no app start programs." + (chat.developer ? " After the steps, it asks before it goes on." : ""))
                }
                .listRowBackground(Anvil.surface)
                ComputerSection { dismiss() }
                if let details = chat.details {
                    Section {
                        LabeledContent("Name", value: chat.name ?? details.name ?? "")
                        LabeledContent("Room for", value: "\(details.context) tokens")
                        LabeledContent("Learned up to", value: "\(details.trainedContext) tokens")
                        LabeledContent(
                            "Parameters",
                            value: String(format: "%.1f billion", Double(details.parameters) / 1e9)
                        )
                        LabeledContent("Size", value: details.bytes.bytes)
                        Button("Choose another model") {
                            dismiss()
                            library.unload()
                        }
                    } header: {
                        SectionLabel(text: "Model")
                    }
                    .listRowBackground(Anvil.surface)
                }
                if !chat.alwaysAllowed.isEmpty {
                    Section {
                        ForEach(chat.alwaysAllowed, id: \.self) { tool in
                            Text(tool).font(.mono(14))
                        }
                        .onDelete { gone in
                            var kept = chat.alwaysAllowed
                            kept.remove(atOffsets: gone)
                            chat.alwaysAllowed = kept
                        }
                    } header: {
                        SectionLabel(text: "Plugin tools that never ask")
                    } footer: {
                        Text("Swipe one away and it asks again.")
                    }
                    .listRowBackground(Anvil.surface)
                }
                Section {
                    Picker("Search service", selection: $chat.search) {
                        Text(Search.exa.name).tag(Search.exa)
                        Text(Search.parallel.name).tag(Search.parallel)
                    }
                    SecureField("Your own key", text: $key, prompt: Text("Your own key: none, free with a limit"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .onSubmit { Keychain.set(key, for: chat.search.account) }
                } header: {
                    SectionLabel(text: "Web search")
                } footer: {
                    Text("Gets the model's searches when the globe by your message is on. "
                        + "Free, with a limit; with your own key from \(chat.search.site), more. "
                        + "The key stays in this iPhone's keychain.")
                }
                .listRowBackground(Anvil.surface)
            }
            .anvilForm()
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .onAppear { key = Keychain.get(chat.search.account) ?? "" }
            .onChange(of: chat.search) { old, new in
                Keychain.set(key, for: old.account)
                key = Keychain.get(new.account) ?? ""
            }
            .onDisappear {
                Keychain.set(key, for: chat.search.account)
                if aboutYou != memoryText(folder: Folders.anvil.path) {
                    try? setMemoryText(folder: Folders.anvil.path, text: aboutYou)
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .preferredColorScheme(Anvil.Choice(rawValue: theme)?.scheme)
    }
}
