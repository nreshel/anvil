import Foundation
import Observation

/// The models: which suit this device, downloading them, and the one in use.
@Observable
@MainActor
final class Library {
    /// The sidebar, slid in over the chat: your chats, the project, Settings.
    var sidebar = false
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
    /// Files on their way, by name: the bytes so far.
    var inFlight: [String: UInt64] = [:]
    /// The model being loaded.
    var loading: String?
    /// The model being checked after it loaded, as setup does on a computer.
    var checking: String?
    /// What stops the check.
    private var checkStop: Stop?
    /// After a model failed its check: the path of the one to try next.
    var next: String?
    /// Model files of yours on their way in, by name.
    var copying: String?
    let chat = ChatSession()

    let folder = Folders.anvil
    var models: URL { Folders.models }
    private var list: URL { folder.appendingPathComponent("model-list.json") }
    private static let lastModel = "lastModel"
    /// The models that passed their check: purpose, file and app version.
    private static let passed = "passedChecks"

    init() {
        var models = Folders.models
        try? FileManager.default.createDirectory(at: models, withIntermediateDirectories: true)
        // Gigabytes anyone can download again: not for iCloud backups.
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? models.setResourceValues(values)
        Downloader.shared.listen { event in
            // In the order they happened.
            DispatchQueue.main.async {
                MainActor.assumeIsolated { self.heard(event) }
            }
        }
    }

    /// At launch: downloads that went on while Anvil wasn't running, the
    /// newest list, the recommendations, and the model you used last, if it's
    /// still a good fit.
    func start() async {
        Downloader.shared.reconnect()
        await retune()
        if let last = UserDefaults.standard.string(forKey: Self.lastModel),
           let model = recommendations.first(where: { $0.path == last && $0.onDevice }),
           model.problem == nil, !model.failed {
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

    /// Downloads what it still needs. It carries on when you leave Anvil.
    func download(_ model: Recommendation) {
        guard progress(model) == nil else {
            return
        }
        error = nil
        // At once, so the button turns into progress.
        for file in model.files {
            inFlight[file.name] = 0
        }
        let models = models
        Task {
            for file in model.files where inFlight[file.name] != nil {
                let path = models.appendingPathComponent(file.name).path
                let whole = await Task.detached(priority: .userInitiated) {
                    fileIsWhole(path: path, file: file)
                }.value
                if whole {
                    inFlight[file.name] = nil
                } else if inFlight[file.name] != nil {
                    Downloader.shared.download(file)
                }
            }
            if progress(model) == nil {
                await retune()
            }
        }
    }

    /// Bytes downloaded so far, while any of its files are on their way.
    func progress(_ model: Recommendation) -> UInt64? {
        guard model.files.contains(where: { inFlight[$0.name] != nil }) else {
            return nil
        }
        // The others are here.
        return model.files.reduce(0) { $0 + (inFlight[$1.name] ?? $1.bytes) }
    }

    func cancelDownload(_ model: Recommendation) {
        let names = Set(model.files.map(\.name))
        for name in names {
            inFlight[name] = nil
        }
        Downloader.shared.cancel(names)
    }

    private func heard(_ event: Downloader.Event) {
        switch event {
        case .found(let name, let bytes):
            inFlight[name] = UInt64(max(bytes, 0))
        case .progress(let name, let bytes):
            // Not once it's cancelled.
            if inFlight[name] != nil {
                inFlight[name] = UInt64(max(bytes, 0))
            }
        case .finished(let name, nil):
            inFlight[name] = nil
            Task { await retune() }
        case .finished(let name, let failure?):
            guard inFlight.removeValue(forKey: name) != nil else {
                return
            }
            if (failure as? URLError)?.code != .cancelled {
                self.error = message(failure)
            }
            // The rest of that model is no use without it.
            if let model = recommendations.first(where: { $0.files.contains { $0.name == name } }) {
                cancelDownload(model)
            }
        }
    }

    /// Loads a downloaded model, with the settings the tuner chose for it.
    /// `checking`: first check it, as setup does on a computer, unless it
    /// passed here before. One that fails isn't used, and the next one that
    /// suits this device is named.
    func load(_ model: Recommendation, checking: Bool = false) async {
        chat.unload()
        loading = model.name
        error = nil
        next = nil
        defer {
            loading = nil
            self.checking = nil
            checkStop = nil
        }
        let (path, settings) = (model.path, model.settings)
        do {
            let loaded = try await Task.detached(priority: .userInitiated) {
                try Model.load(path: path, settings: settings)
            }.value
            if checking && !passed(model) {
                self.checking = model.name
                let stop = Stop()
                checkStop = stop
                let (purpose, instructions) = (purpose, chat.instructions)
                let engine = device?.engine ?? Device.engine
                let checked = try await Task.detached(priority: .userInitiated) {
                    try loaded.check(purpose: purpose, instructions: instructions, engine: engine, stop: stop)
                }.value
                switch checked {
                case .passed:
                    var list = UserDefaults.standard.stringArray(forKey: Self.passed) ?? []
                    list.append(passKey(model))
                    UserDefaults.standard.set(Array(list.suffix(100)), forKey: Self.passed)
                case .failed(let reason):
                    // The check noted it: the list now says so.
                    await retune()
                    moveOn(from: model, because: reason)
                    return
                case .stopped:
                    return
                }
            }
            chat.use(loaded, named: model.name)
            UserDefaults.standard.set(model.path, forKey: Self.lastModel)
        } catch {
            self.error = message(error)
        }
    }

    /// Stops the check: the model isn't used.
    func stopChecking() {
        checkStop?.stop()
    }

    /// The model that suits this device best and hasn't failed its check:
    /// the one to try after `next`, or the best fit.
    var bestFit: String? {
        next ?? recommendations.first { !$0.failed && $0.problem == nil }?.path
    }

    /// Says why `model` isn't used, and which one to try next. Nothing starts
    /// until you choose it.
    private func moveOn(from model: Recommendation, because reason: String) {
        let next = recommendations.first { !$0.failed && $0.problem == nil && $0.path != model.path }
        self.next = next?.path
        var text = "\(model.name) didn't pass its check here: \(reason)."
        if let next {
            let how = next.onDevice ? "It's already here" : "It's a \(next.downloadBytes.bytes) download"
            text += " Next to try: \(next.name). \(how)."
        }
        error = text
    }

    /// True if `model` passed its check here for this purpose, with this
    /// version of Anvil, so it needn't be checked again.
    private func passed(_ model: Recommendation) -> Bool {
        let list = UserDefaults.standard.stringArray(forKey: Self.passed) ?? []
        return !model.failed && list.contains(passKey(model))
    }

    private func passKey(_ model: Recommendation) -> String {
        let file = URL(fileURLWithPath: model.path).lastPathComponent
        let engine = device?.engine ?? Device.engine
        return "\(purpose == .chat ? "chat" : "coding")|\(file)|\(engine)"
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
            try? FileManager.default.removeItem(at: models.appendingPathComponent(name + ".checking"))
        }
        await retune()
    }

    /// Brings in model files you have (GGUF, all the parts of one in parts),
    /// as the desktop's "Choose a GGUF file…": the tuner then lists them, and
    /// tunes them like the rest.
    func add(files: [URL]) async {
        error = nil
        copying = files.map(\.lastPathComponent).joined(separator: ", ")
        defer { copying = nil }
        let models = models
        do {
            try await Task.detached(priority: .userInitiated) {
                try Self.copy(files, into: models)
            }.value
            await retune()
        } catch {
            self.error = message(error)
        }
    }

    /// Copies `files` into `folder`, unless one with its name is there. Only
    /// GGUF files: what Anvil runs.
    nonisolated static func copy(_ files: [URL], into folder: URL) throws {
        if let other = files.first(where: { $0.pathExtension.lowercased() != "gguf" }) {
            throw MobileError.Failed(
                message: "\(other.lastPathComponent) isn't a model file Anvil can run: it runs .gguf files."
            )
        }
        for file in files {
            let opened = file.startAccessingSecurityScopedResource()
            defer {
                if opened {
                    file.stopAccessingSecurityScopedResource()
                }
            }
            let copy = folder.appendingPathComponent(file.lastPathComponent)
            if !FileManager.default.fileExists(atPath: copy.path) {
                try FileManager.default.copyItem(at: file, to: copy)
            }
        }
    }

    /// Back to choosing a model.
    func unload() {
        chat.unload()
        UserDefaults.standard.removeObject(forKey: Self.lastModel)
        Task { await retune() }
    }
}

/// Where Anvil keeps things: Application Support/Anvil, with the models in
/// `models`.
enum Folders {
    static let anvil = (
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL.temporaryDirectory
    ).appendingPathComponent("Anvil", isDirectory: true)
    static let models = anvil.appendingPathComponent("models", isDirectory: true)
}

/// An error as people read it.
func message(_ error: Error) -> String {
    if case .Failed(let message) = error as? MobileError {
        return message
    }
    return error.localizedDescription
}
