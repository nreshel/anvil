import Foundation

/// Downloads one file at a time into the models folder, telling how far it is.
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

    private struct Job {
        let file: ModelFile
        let destination: URL
        let progress: @Sendable (Int64) -> Void
        let continuation: CheckedContinuation<Void, Error>
    }

    private let lock = NSLock()
    private var jobs: [Int: Job] = [:]
    private lazy var session: URLSession = {
        let configuration = URLSessionConfiguration.default
        configuration.timeoutIntervalForRequest = 60
        configuration.waitsForConnectivity = true
        return URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
    }()

    /// Downloads `file` to `destination`. `progress` hears the bytes so far.
    func download(
        _ file: ModelFile,
        to destination: URL,
        progress: @escaping @Sendable (Int64) -> Void
    ) async throws {
        guard let url = URL(string: file.url) else {
            throw Failure.damaged(file.name)
        }
        let task = session.downloadTask(with: url)
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                lock.withLock {
                    jobs[task.taskIdentifier] = Job(
                        file: file,
                        destination: destination,
                        progress: progress,
                        continuation: continuation
                    )
                }
                task.resume()
            }
        } onCancel: {
            task.cancel()
        }
    }

    private func job(_ task: URLSessionTask) -> Job? {
        lock.withLock { jobs[task.taskIdentifier] }
    }

    private func finish(_ task: URLSessionTask, _ result: Result<Void, Error>) {
        let job = lock.withLock { jobs.removeValue(forKey: task.taskIdentifier) }
        job?.continuation.resume(with: result)
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didWriteData _: Int64,
        totalBytesWritten: Int64,
        totalBytesExpectedToWrite _: Int64
    ) {
        job(downloadTask)?.progress(totalBytesWritten)
    }

    func urlSession(
        _ session: URLSession,
        downloadTask: URLSessionDownloadTask,
        didFinishDownloadingTo location: URL
    ) {
        guard let job = job(downloadTask) else {
            return
        }
        if let response = downloadTask.response as? HTTPURLResponse,
           !(200..<300).contains(response.statusCode) {
            finish(downloadTask, .failure(Failure.status(response.statusCode)))
            return
        }
        // The file is gone once this returns: move it, then check it.
        let checking = job.destination.appendingPathExtension("checking")
        do {
            try? FileManager.default.removeItem(at: checking)
            try FileManager.default.moveItem(at: location, to: checking)
            guard fileIsWhole(path: checking.path, file: job.file) else {
                try? FileManager.default.removeItem(at: checking)
                throw Failure.damaged(job.file.name)
            }
            try? FileManager.default.removeItem(at: job.destination)
            try FileManager.default.moveItem(at: checking, to: job.destination)
            finish(downloadTask, .success(()))
        } catch {
            finish(downloadTask, .failure(error))
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error {
            finish(task, .failure(error))
        }
    }
}
