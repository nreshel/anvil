import Foundation
import Observation

/// The models: which suit this device, downloading them, and the one in use.
@Observable
@MainActor
final class Library {
    /// What the tuner offers, best first.
    var recommendations: [Recommendation] = []
    /// The day the model list was made.
    var listDate = ""
    var purpose: Purpose = .chat {
        didSet { Task { await retune() } }
    }
    var device: DeviceInfo?
    /// What's happening, to show: "Loading granite 4.2 3b…".
    var status: String?
    var error: String?
    /// Bytes downloaded so far, by model name.
    var downloading: [String: UInt64] = [:]
    /// The model being loaded.
    var loading: String?
    let chat = ChatSession()

    /// Application Support/Anvil: the list, and the models in `models`.
    let folder: URL
    var models: URL { folder.appendingPathComponent("models", isDirectory: true) }
    private var list: URL { folder.appendingPathComponent("model-list.json") }
    private let downloader = Downloader()
    private var tasks: [String: Task<Void, Never>] = [:]
    private static let lastModel = "lastModel"

    init() {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)
        folder = (support.first ?? URL.temporaryDirectory).appendingPathComponent("Anvil", isDirectory: true)
        var models = folder.appendingPathComponent("models", isDirectory: true)
        try? FileManager.default.createDirectory(at: models, withIntermediateDirectories: true)
        // Gigabytes anyone can download again: not for iCloud backups.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? models.setResourceValues(values)
    }

    /// At launch: the newest list, the recommendations, and the model you used
    /// last, if it's still a good fit.
    func start() async {
        await retune()
        if let last = UserDefaults.standard.string(forKey: Self.lastModel),
           let model = recommendations.first(where: { $0.path == last && $0.onDevice }),
           model.problem == nil {
            await load(model)
        }
        await refreshList()
    }

    /// Asks the tuner again: memory and disk change.
    func retune() async {
        let (folder, purpose) = (folder, purpose)
        let saved = try? Data(contentsOf: list)
        do {
            let (device, found) = try await Task.detached(priority: .userInitiated) {
                let device = Device.info(folder: folder)
                let found = try recommend(
                    device: device, folder: folder.path, list: saved, purpose: purpose
                )
                return (device, found)
            }.value
            self.device = device
            recommendations = found.models
            listDate = found.listDate
        } catch {
            self.error = message(error)
        }
    }

    /// Downloads a newer model list, twice a day at most. It's public: nothing
    /// about this device is sent.
    func refreshList() async {
        let age = (try? list.resourceValues(forKeys: [.contentModificationDateKey]))?
            .contentModificationDate.map { -$0.timeIntervalSinceNow } ?? .infinity
        guard age > 12 * 60 * 60, let url = URL(string: listUrl()) else {
            return
        }
        do {
            let (data, _) = try await URLSession.shared.data(from: url)
            let built = try checkList(list: data)
            if built > listDate {
                try data.write(to: list, options: .atomic)
                await retune()
            } else {
                // Not newer: ask again in twelve hours.
                try? FileManager.default.setAttributes(
                    [.modificationDate: Date()], ofItemAtPath: list.path
                )
            }
        } catch {
            // The one we have will do.
        }
    }

    func download(_ model: Recommendation) {
        guard tasks[model.name] == nil else {
            return
        }
        downloading[model.name] = 0
        error = nil
        tasks[model.name] = Task {
            defer {
                tasks[model.name] = nil
                downloading[model.name] = nil
            }
            var done: UInt64 = 0
            do {
                for file in model.files {
                    let destination = models.appendingPathComponent(file.name)
                    let path = destination.path
                    let whole = await Task.detached { fileIsWhole(path: path, file: file) }.value
                    if whole {
                        done += file.bytes
                        continue
                    }
                    let before = done
                    try await downloader.download(file, to: destination) { bytes in
                        Task { @MainActor in
                            self.downloading[model.name] = before + UInt64(max(bytes, 0))
                        }
                    }
                    done += file.bytes
                }
                await retune()
            } catch is CancellationError {
            } catch let error as URLError where error.code == .cancelled {
            } catch {
                self.error = message(error)
            }
        }
    }

    func cancelDownload(_ model: Recommendation) {
        tasks[model.name]?.cancel()
    }

    /// Loads a downloaded model, with the settings the tuner chose for it.
    func load(_ model: Recommendation) async {
        chat.unload()
        loading = model.name
        error = nil
        defer { loading = nil }
        let (path, settings) = (model.path, model.settings)
        do {
            let loaded = try await Task.detached(priority: .userInitiated) {
                try Model.load(path: path, settings: settings)
            }.value
            chat.use(loaded, named: model.name)
            UserDefaults.standard.set(model.path, forKey: Self.lastModel)
        } catch {
            self.error = message(error)
        }
    }

    func delete(_ model: Recommendation) async {
        guard model.onDevice || !model.files.isEmpty else {
            return
        }
        if chat.name == model.name {
            chat.unload()
        }
        let names = model.files.isEmpty
            ? [URL(fileURLWithPath: model.path).lastPathComponent]
            : model.files.map(\.name)
        for name in names {
            try? FileManager.default.removeItem(at: models.appendingPathComponent(name))
        }
        await retune()
    }

    /// Back to choosing a model.
    func unload() {
        chat.unload()
        UserDefaults.standard.removeObject(forKey: Self.lastModel)
        Task { await retune() }
    }
}

/// An error as people read it.
func message(_ error: Error) -> String {
    if case .Failed(let message) = error as? MobileError {
        return message
    }
    return error.localizedDescription
}
