import AVFoundation
import Observation
import SwiftUI
import UIKit

/// A voice that sounds like a person, made on this device by a small model
/// (`anvil-voice`): you download it once, in Settings. `Voice` gives it what's
/// to be said. What it can't say, iOS's own voice does.
@Observable
@MainActor
final class NaturalVoice {
    /// What to download, and the voices in it.
    let info = try? naturalVoiceInfo()
    /// All its files are here.
    private(set) var here = false
    /// Files on their way, by name: the bytes so far.
    private(set) var inFlight: [String: UInt64] = [:]
    /// Why the download stopped.
    var problem: String?
    /// The last time, the chat's model left it too little memory.
    private(set) var short = false
    /// Which of its voices you chose. Empty: iOS's own instead.
    var chosen: String {
        didSet { UserDefaults.standard.set(chosen, forKey: Self.key) }
    }

    private static let key = "voice.natural"
    /// Where its files go, and what downloads them.
    @ObservationIgnored private let folder: URL
    @ObservationIgnored private let mouth: any Mouth
    @ObservationIgnored private var watcher: NSObjectProtocol?

    /// Something was said to its end.
    @ObservationIgnored var said: (ObjectIdentifier) -> Void = { _ in }
    /// It can't say these, nor anything after them: another voice should.
    @ObservationIgnored var gaveUp: ([AVSpeechUtterance]) -> Void = { _ in }

    /// `mouth`: what makes the sound. Tests have their own, without a model.
    init(folder: URL = Folders.models, mouth: (any Mouth)? = nil) {
        self.folder = folder
        self.mouth = mouth ?? ModelMouth(folder: folder)
        chosen = UserDefaults.standard.string(forKey: Self.key) ?? "F1"
        look()
        watcher = NotificationCenter.default.addObserver(
            forName: UIApplication.didReceiveMemoryWarningNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.letGo() }
        }
    }

    private func look() {
        here = info.map { info in
            !info.files.isEmpty && info.files.allSatisfy(isHere)
        } ?? false
    }

    /// A file gets its name only once its checksum was right.
    private func isHere(_ file: ModelFile) -> Bool {
        FileManager.default.fileExists(atPath: folder.appendingPathComponent(file.name).path)
    }

    // MARK: Downloading

    var bytes: UInt64 { info?.files.reduce(0) { $0 + $1.bytes } ?? 0 }

    /// Bytes downloaded so far, while any of its files is on its way.
    var progress: UInt64? {
        guard let info, !inFlight.isEmpty else {
            return nil
        }
        return info.files.reduce(0) { sum, file in
            sum + (inFlight[file.name] ?? (isHere(file) ? file.bytes : 0))
        }
    }

    /// Downloads what isn't here. It carries on when you leave Anvil.
    func download(with downloader: Downloader = .shared) {
        guard let info, inFlight.isEmpty else {
            return
        }
        problem = nil
        let files = info.files.filter { !isHere($0) }
        for file in files {
            inFlight[file.name] = 0
        }
        for file in files {
            downloader.download(file)
        }
    }

    func cancelDownload(with downloader: Downloader = .shared) {
        let names = Set(inFlight.keys)
        inFlight = [:]
        downloader.cancel(names)
    }

    /// Whether that was about one of its files.
    func heard(_ event: Downloader.Event) -> Bool {
        let name = switch event {
        case .found(let name, _), .progress(let name, _), .finished(let name, _): name
        }
        guard info?.files.contains(where: { $0.name == name }) == true else {
            return false
        }
        switch event {
        case .found(_, let bytes):
            inFlight[name] = UInt64(max(bytes, 0))
        case .progress(_, let bytes):
            // Not once it's cancelled.
            if inFlight[name] != nil {
                inFlight[name] = UInt64(max(bytes, 0))
            }
        case .finished(_, nil):
            inFlight[name] = nil
            look()
        case .finished(_, let failure?):
            guard inFlight.removeValue(forKey: name) != nil else {
                return true
            }
            if (failure as? URLError)?.code != .cancelled {
                problem = message(failure)
            }
            // The rest is no use without it; what's here stays.
            cancelDownload()
        }
        return true
    }

    func delete() {
        stop()
        letGo()
        for file in info?.files ?? [] {
            let path = folder.appendingPathComponent(file.name)
            try? FileManager.default.removeItem(at: path)
            try? FileManager.default.removeItem(at: path.appendingPathExtension("checking"))
        }
        look()
    }

    // MARK: Speaking

    private struct Sound {
        let utterance: AVSpeechUtterance
        /// Nil: there was nothing in it to say.
        let player: AVAudioPlayer?
    }

    /// What it has yet to make sound of, and in which language.
    @ObservationIgnored private var words: [(AVSpeechUtterance, String)] = []
    @ObservationIgnored private var making: AVSpeechUtterance?
    /// Made, and not played yet.
    @ObservationIgnored private var sounds: [Sound] = []
    @ObservationIgnored private var playing: Sound?
    /// It failed at the utterance it was making: once what's before that was
    /// heard, it gives up.
    @ObservationIgnored private var failed = false
    /// Which speaking it is: what's made for one that was stopped is dropped.
    @ObservationIgnored private var round = 0
    @ObservationIgnored private var idle: Task<Void, Never>?
    @ObservationIgnored private lazy var ear = Ear { [weak self] player in
        self?.ended(player)
    }

    /// Made ahead: enough that nothing is waited for between sentences.
    private static let ahead = 3
    /// It leaves memory after this long without a word.
    private static let patience = Duration.seconds(90)

    /// Whether it can read an answer in `language`.
    func speaks(_ language: String) -> Bool {
        here && !chosen.isEmpty && naturalVoiceSpeaks(language: language)
    }

    /// Says it, after what it was given before.
    func say(_ utterance: AVSpeechUtterance, in language: String) {
        idle?.cancel()
        words.append((utterance, language))
        make()
    }

    /// Stops at once: nothing more is said, and none of it was `said`.
    func stop() {
        round += 1
        words = []
        making = nil
        sounds = []
        failed = false
        playing?.player?.stop()
        playing = nil
        rest()
    }

    /// Gives the memory back, unless it's speaking.
    func letGo() {
        if words.isEmpty, making == nil {
            mouth.close()
        }
    }

    private func make() {
        guard making == nil, !failed, sounds.count < Self.ahead, !words.isEmpty else {
            return
        }
        let (utterance, language) = words.removeFirst()
        making = utterance
        let (round, voice, text) = (round, chosen, utterance.speechString)
        Task {
            let made: Result<AVAudioPlayer?, Error>
            do {
                let sound = try await mouth.say(text, in: language, as: voice)
                let player = try sound.isEmpty ? nil : AVAudioPlayer(data: sound)
                made = .success(player)
            } catch {
                made = .failure(error)
            }
            guard self.round == round else {
                return
            }
            switch made {
            case .success(let player):
                making = nil
                short = false
                player?.delegate = ear
                player?.prepareToPlay()
                sounds.append(Sound(utterance: utterance, player: player))
            case .failure(let error):
                short = error is NoRoom
                failed = true
            }
            play()
            make()
        }
    }

    /// Plays the next one, if nothing plays.
    private func play() {
        guard playing == nil else {
            return
        }
        guard !sounds.isEmpty else {
            if failed, let first = making {
                let rest = [first] + words.map(\.0)
                stop()
                gaveUp(rest)
            } else if words.isEmpty, making == nil {
                rest()
            }
            return
        }
        let next = sounds.removeFirst()
        playing = next
        if next.player?.play() != true {
            over()
        }
        make()
    }

    private func ended(_ player: ObjectIdentifier) {
        if let now = playing?.player, ObjectIdentifier(now) == player {
            over()
        }
    }

    /// What it played is over: on with the next.
    private func over() {
        guard let done = playing else {
            return
        }
        playing = nil
        let round = round
        said(ObjectIdentifier(done.utterance))
        // Hearing that, someone may have stopped it.
        if self.round == round {
            play()
        }
    }

    /// Nothing to say: soon it leaves memory.
    private func rest() {
        idle?.cancel()
        idle = Task { [weak self] in
            try? await Task.sleep(for: Self.patience)
            if !Task.isCancelled {
                self?.letGo()
            }
        }
    }

    /// Hears from the players, on whichever thread they say so.
    private final class Ear: NSObject, AVAudioPlayerDelegate, @unchecked Sendable {
        private let ended: @MainActor (ObjectIdentifier) -> Void

        init(_ ended: @escaping @MainActor (ObjectIdentifier) -> Void) {
            self.ended = ended
        }

        private func tell(_ player: AVAudioPlayer) {
            let player = ObjectIdentifier(player)
            DispatchQueue.main.async { [ended] in
                MainActor.assumeIsolated { ended(player) }
            }
        }

        func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully _: Bool) {
            tell(player)
        }

        func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error _: Error?) {
            tell(player)
        }
    }
}

/// Too little memory is free for the voice.
struct NoRoom: Error {}

/// Makes sound of words: a WAV file, empty if there's nothing in them to say.
protocol Mouth: AnyObject, Sendable {
    func say(_ text: String, in language: String, as voice: String) async throws -> Data
    /// Gives its memory back.
    func close()
}

/// The model. Loaded when it's first needed.
private final class ModelMouth: Mouth, @unchecked Sendable {
    /// What it takes at most, and as much again for Anvil: iOS ends an app
    /// that takes more than it may.
    private static let room: UInt64 = 1 << 30

    private let folder: URL
    /// One thing after another, off the main thread.
    private let queue = DispatchQueue(label: "dev.anvil.voice", qos: .userInitiated)
    private var speaker: NaturalSpeaker?

    init(folder: URL) {
        self.folder = folder
    }

    func say(_ text: String, in language: String, as voice: String) async throws -> Data {
        try await withCheckedThrowingContinuation { (made: CheckedContinuation<Data, Error>) in
            queue.async { [self] in
                made.resume(with: Result {
                    if speaker == nil {
                        guard Device.available > Self.room else {
                            throw NoRoom()
                        }
                        speaker = try NaturalSpeaker.load(folder: folder.path)
                    }
                    return try speaker?.say(text: text, language: language, voice: voice) ?? Data()
                })
            }
        }
    }

    func close() {
        queue.async { [self] in speaker = nil }
    }
}

// MARK: - On screen

/// In Settings: getting the natural voice, choosing one, hearing it.
struct NaturalVoiceRows: View {
    @Environment(Library.self) private var library

    var body: some View {
        @Bindable var natural = library.voice.natural
        if natural.here {
            Picker("Voice", selection: $natural.chosen) {
                ForEach(natural.info?.voices ?? [], id: \.self) { voice in
                    Text(Self.name(of: voice)).tag(voice)
                }
                Text("iPhone's own").tag("")
            }
            .onChange(of: natural.chosen) { library.voice.sample() }
            Button("Hear it") { library.voice.sample() }
            Button("Delete the natural voice", role: .destructive) {
                library.voice.stopReading()
                natural.delete()
            }
        } else if let progress = natural.progress {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Getting the natural voice")
                    Spacer()
                    Button("Cancel") { natural.cancelDownload() }
                        .buttonStyle(.borderless)
                }
                ProgressView(value: Double(progress), total: Double(max(natural.bytes, 1)))
                    .tint(Anvil.accent)
                Text("\(progress.bytes) of \(natural.bytes.bytes)")
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text2)
            }
        } else if natural.info != nil {
            Button("Get a natural voice (\(natural.bytes.bytes))") { natural.download() }
        }
        if let problem = natural.problem {
            Text(problem).font(.inter(13)).foregroundStyle(Anvil.text2)
        }
    }

    /// "F1" as people read it.
    static func name(of voice: String) -> String {
        let number = voice.dropFirst()
        return voice.hasPrefix("F") ? "Woman \(number)" : "Man \(number)"
    }

    /// What there is to know about voices, for under the rows.
    static func note(_ natural: NaturalVoice) -> LocalizedStringKey {
        let talking = "Tap the microphone in the message box and talk, or the orange button to talk hands-free. "
            + "Your voice stays on this device. In Silent Mode, answers are read by themselves only when you "
            + "talk hands-free: tap the speaker under one to hear it. "
        return LocalizedStringKey(talking + about(natural))
    }

    static func about(_ natural: NaturalVoice) -> String {
        guard let info = natural.info else {
            return ""
        }
        let terms = "It's \(info.name), by Supertone. By using it you agree to [its terms](\(info.terms)), "
            + "which forbid harmful uses such as pretending to be someone else."
        if !natural.here {
            return "The natural voice speaks 31 languages, on this device: what it reads isn't sent to anyone. " + terms
        }
        let room = natural.short
            ? "Last time there was too little memory for it beside your model, so the iPhone's own voice "
                + "read instead: a smaller model leaves it room. "
            : ""
        return room + "The iPhone's own voice reads the languages it doesn't speak, such as Chinese. " + terms
    }
}
