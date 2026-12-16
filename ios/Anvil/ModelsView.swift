import SwiftUI

/// Which model to use: those that suit this device, best first.
struct ModelsView: View {
    @Environment(Library.self) private var library
    /// Only the best few, unless you ask for more.
    @State private var all = false

    var body: some View {
        @Bindable var library = library
        List {
            Section {
                Picker("For", selection: $library.purpose) {
                    Text("Chat").tag(Purpose.chat)
                    Text("Coding").tag(Purpose.coding)
                }
                .pickerStyle(.segmented)
                if let device = library.device {
                    LabeledContent("This \(device.name)") {
                        Text("\(device.ram.bytes) of memory, \(device.available.bytes) for Anvil")
                            .multilineTextAlignment(.trailing)
                    }
                    LabeledContent("Free space", value: device.disk.bytes)
                }
            } footer: {
                Text("Anvil runs the model on this \(library.device?.name ?? "device"). "
                    + "Nothing you write leaves it.")
            }
            if let error = library.error {
                Section {
                    Text(error).foregroundStyle(.red)
                }
            }
            Section {
                let shown = all ? library.recommendations : Array(library.recommendations.prefix(5))
                ForEach(Array(shown.enumerated()), id: \.element.path) { index, model in
                    ModelRow(model: model, best: index == 0)
                }
                if !all && library.recommendations.count > 5 {
                    Button("Show all \(library.recommendations.count)") { all = true }
                }
            } header: {
                Text("Best for this \(library.device?.name ?? "device") first")
            } footer: {
                if !library.listDate.isEmpty {
                    Text("Model list of \(library.listDate), from public rankings and Hugging Face.")
                }
            }
        }
        .navigationTitle("Models")
        .refreshable {
            await library.retune()
        }
        .overlay {
            if library.recommendations.isEmpty && library.error == nil {
                ProgressView("Finding the models that suit this device…")
            }
        }
    }
}

struct ModelRow: View {
    @Environment(Library.self) private var library
    let model: Recommendation
    let best: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(model.name).font(.headline)
                if best {
                    Text("Best fit")
                        .font(.caption.bold())
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(.tint.opacity(0.15), in: Capsule())
                }
            }
            Text(summary).font(.subheadline).foregroundStyle(.secondary)
            if let problem = model.problem {
                Text(problem).font(.footnote).foregroundStyle(.orange)
            }
            actions
        }
        .padding(.vertical, 4)
    }

    private var summary: String {
        var parts = [model.bytes.bytes]
        if let quant = model.quant {
            parts.append(quant)
        }
        parts.append(String(
            format: model.measured ? "%.0f tokens/s here" : "about %.0f tokens/s", model.tokensPerSecond
        ))
        parts.append("\(model.settings.context / 1024)K context")
        if let publisher = model.publisher {
            parts.append("by \(publisher)")
        }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder
    private var actions: some View {
        if let done = library.progress(model) {
            let total = model.files.reduce(0) { $0 + $1.bytes }
            HStack {
                if done >= total {
                    // Its checksum, before it can be used.
                    ProgressView("Checking…")
                } else {
                    ProgressView(value: Double(done), total: Double(max(total, 1)))
                }
                Button("Cancel") { library.cancelDownload(model) }
                    .buttonStyle(.borderless)
            }
        } else if library.loading == model.name {
            ProgressView("Loading…")
        } else if model.onDevice {
            HStack {
                Button("Use") { Task { await library.load(model) } }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.problem != nil || library.loading != nil)
                Spacer()
                Button("Delete", role: .destructive) { Task { await library.delete(model) } }
                    .buttonStyle(.borderless)
            }
        } else {
            Button("Download \(model.downloadBytes.bytes)") { library.download(model) }
                .buttonStyle(.bordered)
                .disabled(model.problem != nil)
        }
    }
}
