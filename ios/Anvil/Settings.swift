import SwiftUI

/// What the model is told, what it knows about you, how Anvil looks, and
/// the model itself.
struct SettingsView: View {
    @Environment(Library.self) private var library
    @Environment(\.dismiss) private var dismiss
    @AppStorage("theme") private var theme = Anvil.Choice.system.rawValue
    @State private var aboutYou = memoryText(folder: Folders.anvil.path)

    var body: some View {
        @Bindable var chat = library.chat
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
                    Text("Anvil reads this in every chat, and asks before it adds to it. "
                        + "It stays on this device.")
                }
                .listRowBackground(Anvil.surface)
                Section {
                    Toggle("Developer mode", isOn: $chat.developer)
                } header: {
                    SectionLabel(text: "Developer")
                } footer: {
                    Text("Adds Ask and Agent, as on a computer: the model reads a project's files to "
                        + "answer, or changes them for you to review. It can't run commands: iOS lets "
                        + "no app start programs.")
                }
                .listRowBackground(Anvil.surface)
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
                Section {
                    Picker("Search service", selection: $chat.search) {
                        Text(Search.exa.name).tag(Search.exa)
                        Text(Search.parallel.name).tag(Search.parallel)
                    }
                } header: {
                    SectionLabel(text: "Web search")
                } footer: {
                    Text("Gets the model's searches when the globe by your message is on. "
                        + "Free, with a limit.")
                }
                .listRowBackground(Anvil.surface)
            }
            .anvilForm()
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .onDisappear {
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
