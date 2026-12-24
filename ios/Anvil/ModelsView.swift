import SwiftUI
import UniformTypeIdentifiers

/// Which model to use: those that suit this device, best first, as the
/// desktop's setup offers them.
struct ModelsView: View {
    @Environment(Library.self) private var library
    /// Only the best few, unless you ask for more.
    @State private var all = false
    /// Choosing a model file of yours in Files.
    @State private var picking = false

    var body: some View {
        @Bindable var library = library
        let device = library.device?.name ?? "device"
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                HStack(spacing: 10) {
                    BrandMark(size: 30)
                    Text("Anvil").font(.inter(22, semibold: true))
                }
                VStack(alignment: .leading, spacing: 6) {
                    Text("Choose a model").font(.inter(26, semibold: true))
                    Text("Anvil runs it on this \(device). Nothing you write leaves it.")
                        .font(.inter(15))
                        .foregroundStyle(Anvil.text2)
                }
                HStack {
                    Text("For").font(.inter(15)).foregroundStyle(Anvil.text2)
                    Spacer()
                    Segmented(selection: $library.purpose, choices: [(Purpose.chat, "Chat"), (Purpose.coding, "Coding")])
                }
                if let info = library.device {
                    VStack(alignment: .leading, spacing: 8) {
                        SectionLabel(text: "This \(info.name)")
                        Fact(name: "Memory", value: "\(info.ram.bytes), \(info.available.bytes) for Anvil")
                        Fact(name: "Free space", value: info.disk.bytes)
                    }
                    .card(padding: 14, radius: 10)
                }
                ComputerCard()
                if let error = library.error {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.inter(14))
                        .foregroundStyle(Anvil.bad)
                }
                // Every model you have, whatever its rank: switching to
                // another one keeps this one here.
                let here = library.recommendations.filter(\.onDevice)
                if !here.isEmpty {
                    SectionLabel(text: "On this \(device)")
                        .padding(.top, 4)
                    ForEach(here, id: \.path) { model in
                        ModelRow(model: model, best: model.path == library.bestFit)
                    }
                }
                let others = library.recommendations.filter { !$0.onDevice }
                SectionLabel(text: here.isEmpty ? "Best for this \(device) first" : "To download, best first")
                    .padding(.top, 4)
                // The best few, and any on its way in.
                let shown = all ? others : others.enumerated().filter { index, model in
                    index < 5 || library.progress(model) != nil
                }.map(\.element)
                ForEach(shown, id: \.path) { model in
                    ModelRow(model: model, best: model.path == library.bestFit)
                }
                if library.recommendations.isEmpty && library.error == nil {
                    HStack(spacing: 10) {
                        ProgressView()
                        Text("Finding the models that suit this \(device)…")
                            .font(.inter(15))
                            .foregroundStyle(Anvil.text2)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 30)
                }
                HStack(spacing: 10) {
                    if !all && others.count > 5 {
                        Button("Show all \(others.count)") { all = true }
                            .buttonStyle(SecondaryButton())
                    }
                    Button("Use a GGUF file…", systemImage: "doc.badge.plus") { picking = true }
                        .buttonStyle(SecondaryButton())
                        .disabled(library.copying != nil)
                }
                if let copying = library.copying {
                    HStack(spacing: 10) {
                        ProgressView()
                        Text("Copying \(copying)…")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.text2)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                if !library.listDate.isEmpty {
                    Text("Model list of \(library.listDate), from public rankings and Hugging Face. "
                        + "Pull down to check again.")
                        .font(.inter(13))
                        .foregroundStyle(Anvil.text3)
                }
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
        }
        .background(Anvil.bg)
        .foregroundStyle(Anvil.text)
        .toolbar(.hidden, for: .navigationBar)
        .refreshable {
            await library.retune()
        }
        .sheet(item: $library.measured) { measured in
            MeasuredView(measured: measured)
        }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.data], allowsMultipleSelection: true) { picked in
            guard case .success(let files) = picked, !files.isEmpty else {
                return
            }
            Task {
                await library.add(files: files)
                // Yours is in the list, wherever it ranks.
                all = true
            }
        }
    }
}

/// What Measure found: memory and speed, to read and to share.
struct MeasuredView: View {
    @Environment(\.dismiss) private var dismiss
    let measured: Measured

    var body: some View {
        let r = measured.result
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(measured.name).font(.inter(20, semibold: true))
                    VStack(alignment: .leading, spacing: 8) {
                        Fact(name: "Memory taken", value: r.memoryTaken.map(\.bytes) ?? "Can't be read here")
                        Fact(name: "Reading a prompt", value: Self.rate(r.promptTokensPerSecond))
                        Fact(name: "Writing", value: Self.rate(r.tokensPerSecond))
                        Fact(name: "Loading", value: String(format: "%.1f s", r.loadSeconds))
                        Fact(name: "Context", value: "\(r.context / 1024)K, \(r.cacheBits)-bit cache")
                        Fact(name: "Heat", value: measured.heat)
                    }
                    .card(padding: 14, radius: 10)
                    Text("Anvil now uses this to choose models for this device: their speed, "
                        + "and the memory they take beside their file.")
                        .font(.inter(14))
                        .foregroundStyle(Anvil.text2)
                    ShareLink(item: measured.report) {
                        Label("Share the results", systemImage: "square.and.arrow.up")
                    }
                    .buttonStyle(SecondaryButton())
                }
                .padding(18)
            }
            .background(Anvil.bg)
            .foregroundStyle(Anvil.text)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }

    static func rate(_ tokensPerSecond: Double?) -> String {
        tokensPerSecond.map { String(format: "%.0f tokens/s", $0) } ?? "Not measured"
    }
}

/// A fact about the device: its name, and its value on the right.
struct Fact: View {
    let name: String
    let value: String

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(name).foregroundStyle(Anvil.text2)
            Spacer()
            Text(value).multilineTextAlignment(.trailing)
        }
        .font(.inter(15))
    }
}

struct ModelRow: View {
    @Environment(Library.self) private var library
    let model: Recommendation
    let best: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(model.name).font(.inter(17, semibold: true)).lineLimit(2)
                if best {
                    Text(library.next == model.path ? "Next to try" : "Best fit")
                        .font(.inter(12, semibold: true))
                        .foregroundStyle(Anvil.accent)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(Anvil.accentSoft, in: Capsule())
                }
                Spacer(minLength: 0)
            }
            Text(summary).font(.inter(14)).foregroundStyle(Anvil.text2)
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.warn)
            }
            if model.failed {
                Label("Failed its check here. Trying it again may go the same way.", systemImage: "xmark.octagon")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.warn)
            }
            actions
                .padding(.top, 2)
        }
        .card(padding: 14, radius: 10)
        .overlay {
            if best {
                RoundedRectangle(cornerRadius: 10).stroke(Anvil.accent.opacity(0.6))
            }
        }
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
        if model.projector != nil {
            parts.append("sees photos")
        }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder
    private var actions: some View {
        if let done = library.progress(model) {
            let total = model.downloads.reduce(0) { $0 + $1.bytes }
            HStack(spacing: 12) {
                if done >= total {
                    // Its checksum, before it can be used.
                    ProgressView().controlSize(.small)
                    Text("Checking…").font(.inter(14)).foregroundStyle(Anvil.text2)
                } else {
                    ProgressView(value: Double(done), total: Double(max(total, 1)))
                        .tint(Anvil.accent)
                    Text("\(done.bytes) of \(total.bytes)")
                        .font(.inter(12))
                        .foregroundStyle(Anvil.text3)
                        .fixedSize()
                }
                Button("Cancel") { library.cancelDownload(model) }
                    .buttonStyle(SecondaryButton())
            }
        } else if library.checking == model.name {
            // As setup does on a computer: a simple question, or a read and
            // an edit for coding.
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text(library.purpose == .chat ? "Checking a reply…" : "Testing a read and an edit…")
                    .font(.inter(14))
                    .foregroundStyle(Anvil.text2)
                Spacer()
                Button("Cancel") { library.stopChecking() }
                    .buttonStyle(SecondaryButton())
            }
        } else if library.measuring == model.name {
            // Loading it, reading a long prompt, and writing a reply.
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text("Measuring memory and speed…").font(.inter(14)).foregroundStyle(Anvil.text2)
                Spacer()
                Button("Cancel") { library.stopMeasuring() }
                    .buttonStyle(SecondaryButton())
            }
        } else if library.loading == model.name {
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text("Loading…").font(.inter(14)).foregroundStyle(Anvil.text2)
            }
        } else if model.onDevice {
            HStack {
                Button("Use") { Task { await library.load(model, checking: true) } }
                    .buttonStyle(PrimaryButton())
                    .disabled(model.problem != nil || library.loading != nil || library.measuring != nil)
                Button("Measure") { Task { await library.measureModel(model) } }
                    .buttonStyle(SecondaryButton())
                    .disabled(model.problem != nil || library.loading != nil || library.measuring != nil)
                Spacer()
                Button("Delete", role: .destructive) { Task { await library.delete(model) } }
                    .buttonStyle(.plain)
                    .font(.inter(15))
                    .foregroundStyle(Anvil.bad)
            }
            // Downloaded before Anvil knew it could see.
            if let file = model.projector?.file {
                Button("Add photos · \(file.bytes.bytes)") { library.download(model) }
                    .buttonStyle(SecondaryButton())
                    .disabled(library.loading != nil || library.measuring != nil)
            }
        } else if best {
            Button("Download \(model.downloadBytes.bytes)") { library.download(model) }
                .buttonStyle(PrimaryButton())
                .disabled(model.problem != nil)
        } else {
            Button("Download \(model.downloadBytes.bytes)") { library.download(model) }
                .buttonStyle(SecondaryButton())
                .disabled(model.problem != nil)
        }
    }
}
