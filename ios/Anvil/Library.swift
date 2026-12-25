import Foundation
import Observation

/// The models: which suit this device, downloading them, and the one in use.
@Observable
@MainActor
final class Library {
    /// The sidebar, beside the chat and pushing it aside: your chats, the
    /// project, Settings.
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
    /// At launch: the model you used last, while it's loaded again. Until
    /// then Anvil shows that, not the list of models.
    var reopening: String? = LastModel.saved?.name
    /// Model files of yours on their way in, by name.
    var copying: String?
    /// The model being measured (Measure on the Models screen).
    var measuring: String?
    /// What stops the measuring, and whether you did.
    private var measureStop: Stop?
    private var measureStopped = false
    /// What Measure found last, to show and share.
    var measured: Measured?
    let chat = ChatSession()
    /// Anvil on your computer, when you use it from here.
    let computer = ComputerSession()
    /// Talking instead of typing, and hearing the answers.
    let voice = Voice()

    let folder = Folders.anvil
    var models: URL { Folders.models }
    private var list: URL { folder.appendingPathComponent("model-list.json") }
    /// Where the model you used last was kept before: its whole path, which
    /// changes when the app is installed again.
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
        chat.documents.resume()
        // The model you used last goes first, as it ran before: the tuner
        // can look at the rest after.
        if let last = LastModel.saved {
            let path = models.appendingPathComponent(last.file).path
            if FileManager.default.fileExists(atPath: path) {
                let projector = last.projector.map { models.appendingPathComponent($0).path }
                    .flatMap { FileManager.default.fileExists(atPath: $0) ? $0 : nil }
                await load(path: path, settings: last.settings, named: last.name, projector: projector)
            } else {
                LastModel.forget()
            }
        }
        reopening = nil
        await retune()
        // Saved the old way, by its whole path: found by its file's name.
        if chat.model == nil, let old = UserDefaults.standard.string(forKey: Self.lastModel) {
            UserDefaults.standard.removeObject(forKey: Self.lastModel)
            let file = URL(fileURLWithPath: old).lastPathComponent
            if let model = recommendations.first(where: { $0.onDevice && Self.file(of: $0.path, in: models) == file }) {
                await load(model)
            }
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
            noteSight()
        } catch {
            self.error = message(error)
        }
    }

    /// The model in use, as the tuner lists it. Nil for none, or one it
    /// doesn't list.
    var current: Recommendation? {
        guard chat.model != nil, let file = LastModel.saved?.file else {
            return nil
        }
        return recommendations.first { $0.onDevice && Self.file(of: $0.path, in: models) == file }
    }

    /// The file that lets the model in use see may come after it was loaded:
    /// it's opened with it the next time.
    private func noteSight() {
        if let seeing = current?.seeing, var last = LastModel.saved, last.projector == nil {
            last.projector = Self.file(of: seeing, in: models)
            last.save()
        }
    }

    /// Downloads a newer model list, twice a day at most. It's public: nothing
    /// about this device is sent.
    func refreshList() async {
        let age = (try? list.resourceValues(forKeys: [.contentModificationDateKey]))?
            .contentModificationDate.map { -$0.timeIntervalSinceNow } ?? .infinity
        // A list from before photos marks no model that sees: a newer one does.
        let marked = recommendations.contains { $0.projector != nil }
        guard age > 12 * 60 * 60 || !marked, let url = URL(string: listUrl()) else {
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
        for file in model.downloads {
            inFlight[file.name] = 0
        }
        let models = models
        Task {
            for file in model.downloads where inFlight[file.name] != nil {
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
        guard model.downloads.contains(where: { inFlight[$0.name] != nil }) else {
            return nil
        }
        // The others are here.
        return model.downloads.reduce(0) { $0 + (inFlight[$1.name] ?? $1.bytes) }
    }

    func cancelDownload(_ model: Recommendation) {
        let names = Set(model.downloads.map(\.name))
        for name in names {
            inFlight[name] = nil
        }
        Downloader.shared.cancel(names)
    }

    private func heard(_ event: Downloader.Event) {
        if voice.natural.heard(event) {
            return
        }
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
            // The rest of that model is no use without it. It reads text
            // without its projector.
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
        await load(
            path: model.path, settings: model.settings, named: model.name, projector: model.seeing,
            checking: checking ? model : nil
        )
    }

    /// Loads the model at `path`. Once it runs it's the one to open next time;
    /// while it loads it isn't, so a model that can't load doesn't stop Anvil
    /// opening. With `model`, it's checked first.
    private func load(
        path: String, settings: LoadSettings, named name: String, projector: String? = nil,
        checking model: Recommendation? = nil
    ) async {
        chat.unload()
        voice.natural.letGo()
        loading = name
        error = nil
        next = nil
        defer {
            loading = nil
            checking = nil
            checkStop = nil
        }
        LastModel.forget()
        do {
            let loaded = try await Task.detached(priority: .userInitiated) {
                try Model.loadSeeing(path: path, settings: settings, projector: projector)
            }.value
            if let model, !passed(model) {
                checking = model.name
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
            chat.use(loaded, named: name)
            LastModel(
                file: Self.file(of: path, in: models), name: name, settings: settings,
                projector: projector.map { Self.file(of: $0, in: models) }
            ).save()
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
        let file = Self.file(of: model.path, in: models)
        let engine = device?.engine ?? Device.engine
        return "\(purpose == .chat ? "chat" : "coding")|\(file)|\(engine)"
    }

    /// Where `path` is in `models`: "ling-3.0-tiny-IQ4_XS.gguf".
    nonisolated static func file(of path: String, in models: URL) -> String {
        let base = models.resolvingSymlinksInPath().path + "/"
        let path = URL(fileURLWithPath: path).resolvingSymlinksInPath().path
        return path.hasPrefix(base) ? String(path.dropFirst(base.count)) : URL(fileURLWithPath: path).lastPathComponent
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
        // Its projector, unless another version of it that's here uses it.
        if let projector = model.projector?.path,
           !recommendations.contains(where: { $0.path != model.path && $0.onDevice && $0.projector?.path == projector }) {
            try? FileManager.default.removeItem(atPath: projector)
        }
        await retune()
    }

    /// Measures what `model` really takes here, and how fast it reads and
    /// writes: the tuner then uses that for it and for the others. Nothing
    /// else is loaded meanwhile.
    func measureModel(_ model: Recommendation) async {
        guard model.onDevice, measuring == nil, loading == nil else {
            return
        }
        chat.unload()
        measuring = model.name
        error = nil
        let stop = Stop()
        measureStop = stop
        measureStopped = false
        defer {
            measuring = nil
            measureStop = nil
        }
        let heat = Device.heat
        do {
            let (path, settings) = (model.path, model.settings)
            let result = try await Task.detached(priority: .userInitiated) {
                try measure(path: path, settings: settings, stop: stop)
            }.value
            measured = Measured(name: model.name, result: result, device: device, heat: heat)
        } catch {
            if !measureStopped {
                self.error = message(error)
            }
        }
        await retune()
    }

    /// Stops measuring: nothing is kept.
    func stopMeasuring() {
        measureStopped = true
        measureStop?.stop()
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
        // You came from there, and the list of models has none.
        sidebar = false
        chat.unload()
        LastModel.forget()
        UserDefaults.standard.removeObject(forKey: Self.lastModel)
        Task { await retune() }
    }
}

/// The model you used last, to open again at launch: its file in the models
/// folder (the folder's own path changes when the app is installed again),
/// its name, and the settings it ran with.
struct LastModel: Codable, Equatable {
    let file: String
    let name: String
    let context: UInt32
    let cacheBits: UInt8
    /// The file that lets it see photos, in the models folder, if it had it.
    var projector: String?

    private static let key = "last model"

    init(file: String, name: String, settings: LoadSettings, projector: String? = nil) {
        self.file = file
        self.name = name
        context = settings.context
        cacheBits = settings.cacheBits
        self.projector = projector
    }

    var settings: LoadSettings { LoadSettings(context: context, cacheBits: cacheBits) }

    static var saved: LastModel? {
        UserDefaults.standard.data(forKey: key).flatMap { try? JSONDecoder().decode(LastModel.self, from: $0) }
    }

    func save() {
        if let data = try? JSONEncoder().encode(self) {
            UserDefaults.standard.set(data, forKey: Self.key)
        }
    }

    static func forget() {
        UserDefaults.standard.removeObject(forKey: key)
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

extension Recommendation {
    /// Its files to download, with the one that lets it see.
    var downloads: [ModelFile] {
        files + (projector?.file.map { [$0] } ?? [])
    }

    /// The path of the file that lets it see, if that's here.
    var seeing: String? {
        projector.map(\.path).flatMap { FileManager.default.fileExists(atPath: $0) ? $0 : nil }
    }
}

/// What Measure found, with what it was measured on.
struct Measured: Identifiable {
    let id = UUID()
    let name: String
    let result: ModelMeasurement
    let device: DeviceInfo?
    /// How warm the device was: a hot one runs slower.
    let heat: String

    /// All of it as text, to share: with Anvil's makers, say, to correct
    /// the tuner for this device.
    var report: String {
        let r = result
        var lines = ["Anvil: Measure"]
        if let device {
            lines.append("Device: \(device.chip), \(device.ram.bytes) RAM, \(device.available.bytes) for Anvil")
            lines.append("App: \(device.engine)")
        }
        lines.append("Model: \(name) (\(r.file)), \(r.modelBytes.bytes)")
        lines.append("Loaded with: \(r.context / 1024)K context, \(r.cacheBits)-bit cache, in \(String(format: "%.1f", r.loadSeconds)) s")
        lines.append("Memory taken: \(r.memoryTaken.map(\.bytes) ?? "can't be read here")")
        lines.append("Prompt: \(r.promptTokens) tokens\(Self.speed(r.promptTokensPerSecond))")
        var reply = "Reply: \(r.generatedTokens) tokens\(Self.speed(r.tokensPerSecond))"
        if let first = r.secondsToFirstToken {
            reply += String(format: ", first word after %.1f s", first)
        }
        lines.append(reply)
        lines.append("Heat: \(heat)")
        return lines.joined(separator: "\n")
    }

    static func speed(_ tokensPerSecond: Double?) -> String {
        tokensPerSecond.map { String(format: " at %.0f tokens/s", $0) } ?? ""
    }
}
