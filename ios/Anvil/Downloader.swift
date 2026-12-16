import Foundation

/// Downloads models with a background session: iOS carries on while you use
/// other apps, and even after it has stopped Anvil, then hands the files back.
/// Nothing is kept unless its size and checksum are right.
final class Downloader: NSObject, URLSessionDownloadDelegate, @unchecked Sendable {
    enum Failure: LocalizedError {
        case status(Int)
        case damaged(String)

        var errorDescription: String? {
            switch self {
            case .status(let code): "The download failed (HTTP \(code))."
            case .damaged(let name): "\(name) arrived damaged. Try again."
            }
        }
    }

    /// What happened to a file, by its name.
    enum Event: Sendable {
        /// Still on its way after Anvil started again: the bytes so far.
        case found(String, Int64)
        /// The bytes so far.
        case progress(String, Int64)
        /// Downloaded and checked, or why not.
        case finished(String, Error?)
    }

    /// The app's own. iOS knows its downloads by this name.
    static let shared = Downloader(
        identifier: (Bundle.main.bundleIdentifier ?? "dev.anvil.Anvil") + ".downloads",
        folder: Folders.models
    )

    /// The background session's name. `nil`: an ordinary session, which stops
    /// with the app. Tests use one, as the simulator gives them no background
    /// downloads.
    let identifier: String?
    /// Where the files go.
    let folder: URL
    private let lock = NSLock()
    private var listener: (@Sendable (Event) -> Void)?
    /// When each download last said how far it was.
    private var told: [Int: Date] = [:]
    /// What iOS waits for after waking Anvil for finished downloads.
    private var woken: (() -> Void)?
    private var delivered = false
    private lazy var session: URLSession = {
        let configuration: URLSessionConfiguration
        if let identifier {
            configuration = .background(withIdentifier: identifier)
            configuration.sessionSendsLaunchEvents = true
            configuration.isDiscretionary = false
        } else {
            configuration = .default
        }
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 1
        return URLSession(configuration: configuration, delegate: self, delegateQueue: queue)
    }()

    init(identifier: String?, folder: URL) {
        self.identifier = identifier
        self.folder = folder
        super.init()
        // At once, so what iOS kept for Anvil comes back now.
        _ = session
    }

    /// `listener` hears every file's progress and end, on any thread.
    func listen(_ listener: @escaping @Sendable (Event) -> Void) {
        lock.withLock { self.listener = listener }
    }

    private func tell(_ event: Event) {
        lock.withLock { listener }?(event)
    }

    /// Starts downloading `file`. The listener hears how it goes.
    func download(_ file: ModelFile) {
        if FileManager.default.fileExists(atPath: checking(file).path) {
            // It arrived before iOS stopped the app, but wasn't checked.
            check(file)
            return
        }
        guard let url = URL(string: file.url), let description = Self.describe(file) else {
            tell(.finished(file.name, Failure.damaged(file.name)))
            return
        }
        let task = session.downloadTask(with: url)
        task.taskDescription = description
        task.countOfBytesClientExpectsToReceive = Int64(clamping: file.bytes)
        task.resume()
    }

    /// Stops the downloads of these files.
    func cancel(_ names: Set<String>) {
        session.getAllTasks { tasks in
            for task in tasks where Self.file(of: task).map({ names.contains($0.name) }) == true {
                task.cancel()
            }
        }
    }

    /// Tells the listener what is still on its way: iOS carries on with
    /// downloads while Anvil isn't running.
    func reconnect() {
        session.getAllTasks { [self] tasks in
            for task in tasks where task.state == .running || task.state == .suspended {
                if let file = Self.file(of: task) {
                    tell(.found(file.name, task.countOfBytesReceived))
                }
            }
        }
    }

    /// iOS started Anvil in the background because downloads finished. `done`
    /// tells it Anvil has them.
    func wake(_ identifier: String, done: @escaping () -> Void) {
        guard identifier == self.identifier else {
            done()
            return
        }
        let already = lock.withLock {
            woken = done
            return delivered
        }
        if already {
            urlSessionDidFinishEvents(forBackgroundURLSession: session)
        }
    }

    func urlSessionDidFinishEvents(forBackgroundURLSession _: URLSession) {
        // They may all be in before iOS says it woke Anvil for them.
        let done = lock.withLock {
            defer { woken = nil }
            delivered = woken == nil
            return woken
        }
        if let done {
            DispatchQueue.main.async(execute: done)
        }
    }

    // MARK: Each file

    /// Where a downloaded file waits while its checksum is checked.
    private func checking(_ file: ModelFile) -> URL {
        folder.appendingPathComponent(file.name).appendingPathExtension("checking")
    }

    /// The file a download is for. iOS keeps this with the download, so it's
    /// known after a restart.
    private struct Described: Codable {
        let name: String
        let url: String
        let bytes: UInt64
        let sha256: String
    }

    private static func describe(_ file: ModelFile) -> String? {
        let described = Described(name: file.name, url: file.url, bytes: file.bytes, sha256: file.sha256)
        return (try? JSONEncoder().encode(described)).map { String(decoding: $0, as: UTF8.self) }
    }

    private static func file(of task: URLSessionTask) -> ModelFile? {
        guard let text = task.taskDescription,
              let described = try? JSONDecoder().decode(Described.self, from: Data(text.utf8)) else {
            return nil
        }
        return ModelFile(
            name: described.name, url: described.url, bytes: described.bytes, sha256: described.sha256
        )
    }

    /// Checks the file, then puts it in place. Hashing gigabytes takes
    /// seconds, so Anvil asks iOS for the time, which it may not give: then
    /// the check carries on when you next open Anvil.
    private func check(_ file: ModelFile) {
        let (checking, destination) = (checking(file), folder.appendingPathComponent(file.name))
        let checked = DispatchSemaphore(value: 0)
        ProcessInfo.processInfo.performExpiringActivity(withReason: "Checking \(file.name)") { expired in
            if !expired {
                checked.wait()
            }
        }
        DispatchQueue.global(qos: .utility).async { [self] in
            defer { checked.signal() }
            guard fileIsWhole(path: checking.path, file: file) else {
                try? FileManager.default.removeItem(at: checking)
                tell(.finished(file.name, Failure.damaged(file.name)))
                return
            }
            do {
                try? FileManager.default.removeItem(at: destination)
                try FileManager.default.moveItem(at: checking, to: destination)
                tell(.finished(file.name, nil))
            } catch {
                tell(.finished(file.name, error))
            }
        }
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didWriteData _: Int64,
        totalBytesWritten: Int64,
        totalBytesExpectedToWrite _: Int64
    ) {
        // Four times a second is enough to see.
        let now = Date()
        let due = lock.withLock {
            if let last = told[downloadTask.taskIdentifier], now.timeIntervalSince(last) < 0.25 {
                return false
            }
            told[downloadTask.taskIdentifier] = now
            return true
        }
        if due, let file = Self.file(of: downloadTask) {
            tell(.progress(file.name, totalBytesWritten))
        }
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didFinishDownloadingTo location: URL
    ) {
        guard let file = Self.file(of: downloadTask) else {
            return
        }
        if let response = downloadTask.response as? HTTPURLResponse,
           !(200..<300).contains(response.statusCode) {
            tell(.finished(file.name, Failure.status(response.statusCode)))
            return
        }
        // The file is gone once this returns: move it now, check it after.
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: checking(file))
            try FileManager.default.moveItem(at: location, to: checking(file))
        } catch {
            tell(.finished(file.name, error))
            return
        }
        // All of it, which the last progress may not have said.
        tell(.progress(file.name, Int64(clamping: file.bytes)))
        check(file)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        lock.withLock { told[task.taskIdentifier] = nil }
        if let error, let file = Self.file(of: task) {
            tell(.finished(file.name, error))
        }
    }
}
