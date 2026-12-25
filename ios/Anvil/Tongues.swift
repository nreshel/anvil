import AVFoundation
import NaturalLanguage
import Observation
import Speech
import SwiftUI

/// The languages you speak with Anvil. With two or three, each time you talk
/// it finds out which one it is. iOS 26 can listen in several at once, on this
/// device; before that, Anvil listens in your iPhone's language.
@Observable
@MainActor
final class Tongues {
    /// More listen at once than this at the cost of speed and battery.
    nonisolated static let most = 3
    private nonisolated static let key = "voice.languages"

    /// Such as "en-CA". Empty: your iPhone's language.
    private(set) var chosen: [String]
    /// Those there are to choose from, once `look` asked.
    private(set) var offered: [String] = []
    /// iOS is getting what it needs to listen in this one.
    private(set) var getting: String?
    var problem: String?

    init() {
        chosen = UserDefaults.standard.stringArray(forKey: Self.key) ?? []
    }

    /// Whether this iPhone can listen in several.
    static var possible: Bool {
        #if compiler(>=6.2)
        if #available(iOS 26, *) {
            return SpeechTranscriber.isAvailable
        }
        #endif
        return false
    }

    /// What to listen in, if that's more than your iPhone's language.
    var several: [String]? {
        Self.possible && !chosen.isEmpty ? chosen : nil
    }

    /// In your own language: "French (Canada)".
    nonisolated static func name(of language: String) -> String {
        Locale.current.localizedString(forIdentifier: language) ?? language
    }

    /// Asks iOS which languages there are.
    func look() async {
        #if compiler(>=6.2)
        if #available(iOS 26, *) {
            offered = await SpeechTranscriber.supportedLocales
                .map { $0.identifier(.bcp47) }
                .sorted { Self.name(of: $0).localizedCompare(Self.name(of: $1)) == .orderedAscending }
        }
        #endif
    }

    func toggle(_ language: String) async {
        problem = nil
        if let index = chosen.firstIndex(of: language) {
            chosen.remove(at: index)
            save()
            #if compiler(>=6.2)
            // iOS lets an app keep only so many.
            if #available(iOS 26, *) {
                _ = await AssetInventory.release(reservedLocale: Locale(identifier: language))
            }
            #endif
        } else if chosen.count < Self.most, getting == nil {
            await add(language)
        }
    }

    private func save() {
        UserDefaults.standard.set(chosen, forKey: Self.key)
    }

    /// iOS downloads what it needs for a language, once, for all apps.
    private func add(_ language: String) async {
        #if compiler(>=6.2)
        guard #available(iOS 26, *) else {
            return
        }
        getting = language
        defer { getting = nil }
        do {
            let transcriber = ManyEars.transcriber(for: Locale(identifier: language))
            if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                try await request.downloadAndInstall()
            }
            if !chosen.contains(language) {
                chosen.append(language)
                save()
            }
        } catch {
            problem = "iOS couldn't get \(Self.name(of: language)): \(error.localizedDescription)"
        }
        #endif
    }

    // MARK: Which one it was

    /// What you said, as one language heard it.
    struct Heard: Equatable, Sendable {
        let language: String
        var text: String
        /// How sure iOS is of these words, from 0 to 1.
        var sure: Double
    }

    /// The language you spoke: the one that is surest of its words, and whose
    /// words read as that language. Heard in another one, speech turns into
    /// words that make no sense. `before`: which it was so far. It stays,
    /// unless another is clearly better.
    nonisolated static func spoken(_ heard: [Heard], before: String? = nil) -> Heard? {
        let some = heard.filter { !$0.text.isEmpty }
        guard some.count > 1 else {
            return some.first
        }
        let scored = some.map { heard in
            var score = (0.2 + heard.sure) * (0.2 + likelihood(of: heard, among: some))
            if heard.language == before {
                score *= 1.15
            }
            return (heard, score)
        }
        return scored.max { $0.1 < $1.1 }?.0
    }

    /// How much its text looks like its language rather than one of the others.
    private nonisolated static func likelihood(of heard: Heard, among all: [Heard]) -> Double {
        let recognizer = NLLanguageRecognizer()
        recognizer.languageConstraints = all.map { written($0.language) }
        recognizer.processString(heard.text)
        return recognizer.languageHypotheses(withMaximum: all.count)[written(heard.language)] ?? 0
    }

    /// "fr" of "fr-CA"; Chinese and Cantonese are told apart by their writing.
    private nonisolated static func written(_ language: String) -> NLLanguage {
        let full = Locale.Language(identifier: language)
        let code = full.languageCode?.identifier ?? language
        guard code == "zh" || code == "yue" else {
            return NLLanguage(code)
        }
        return full.maximalIdentifier.contains("Hant") ? .traditionalChinese : .simplifiedChinese
    }
}

/// The microphone, and the audio session it needs.
final class Tap {
    private let engine = AVAudioEngine()
    private var on = false
    private var hears: (@Sendable (AVAudioPCMBuffer) -> Void)?
    /// Anvil talks too, by turns: the audio session is on until that ends.
    private let conversing: Bool

    init(conversing: Bool) {
        self.conversing = conversing
    }

    /// On: `hears` gets the sound, on a thread of its own.
    func open(_ hears: @escaping @Sendable (AVAudioPCMBuffer) -> Void) throws {
        let session = AVAudioSession.sharedInstance()
        if conversing {
            // One for both: changing it each turn takes time, and lets other
            // apps' sound in between. Headphones' own microphone, if they
            // have one: the phone may be in your pocket.
            #if compiler(>=6.2)
            let headphones = AVAudioSession.CategoryOptions.allowBluetoothHFP
            #else
            let headphones = AVAudioSession.CategoryOptions.allowBluetooth
            #endif
            try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker, headphones])
            try? session.setAllowHapticsAndSystemSoundsDuringRecording(true)
        } else {
            try session.setCategory(.record, mode: .measurement, options: .duckOthers)
        }
        try session.setActive(true, options: .notifyOthersOnDeactivation)
        self.hears = hears
        try connect()
    }

    private func connect() throws {
        guard let hears else {
            return
        }
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        // Without this, `installTap` ends the app.
        guard format.sampleRate > 0, format.channelCount > 0 else {
            throw Microphone.Unavailable(reason: "There's no microphone to listen with.")
        }
        on = true
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { sound, _ in hears(sound) }
        engine.prepare()
        try engine.start()
    }

    /// The microphone is another one now, with another format.
    func reconnect() throws {
        engine.stop()
        engine.inputNode.removeTap(onBus: 0)
        try connect()
    }

    func close() {
        guard on else {
            return
        }
        on = false
        engine.stop()
        engine.inputNode.removeTap(onBus: 0)
        guard !conversing else {
            return
        }
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}

#if compiler(>=6.2)
/// Listens in several languages at once, on this device, and says what it
/// heard in the one you speak.
@available(iOS 26, *)
final class ManyEars: Hearing, @unchecked Sendable {
    private let tap: Tap
    private let sound: AsyncStream<Piece>.Continuation
    private let work: Task<Void, Never>

    /// Sound on its way from the microphone's thread; nobody changes it.
    private struct Piece: @unchecked Sendable {
        let buffer: AVAudioPCMBuffer
    }

    private init(tap: Tap, sound: AsyncStream<Piece>.Continuation, work: Task<Void, Never>) {
        self.tap = tap
        self.sound = sound
        self.work = work
    }

    static func start(
        in languages: [String], conversing: Bool, _ heard: @escaping @Sendable (Microphone.News) -> Void
    ) throws -> ManyEars {
        let (pieces, sound) = AsyncStream.makeStream(of: Piece.self)
        let tap = Tap(conversing: conversing)
        do {
            // At once: what you say while the rest starts isn't lost.
            try tap.open { sound.yield(Piece(buffer: $0)) }
        } catch {
            tap.close()
            throw error
        }
        let work = Task.detached(priority: .userInitiated) {
            do {
                try await listen(to: pieces, in: languages, heard)
                heard(.finished)
            } catch let error as Microphone.Unavailable {
                heard(.failed(error.reason))
            } catch {
                heard(.failed(error.localizedDescription))
            }
        }
        return ManyEars(tap: tap, sound: sound, work: work)
    }

    /// Words as you say them, and how sure it is of them.
    static func transcriber(for locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(
            locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults],
            attributeOptions: [.transcriptionConfidence]
        )
    }

    private static func listen(
        to pieces: AsyncStream<Piece>, in languages: [String],
        _ heard: @escaping @Sendable (Microphone.News) -> Void
    ) async throws {
        // iOS may have removed what it needs for one.
        let installed = Set(await SpeechTranscriber.installedLocales.map { $0.identifier(.bcp47) })
        let here = languages.filter(installed.contains)
        guard !here.isEmpty else {
            throw Microphone.Unavailable(
                reason: "iOS no longer has the languages you speak on this device. "
                    + "Choose them again in Anvil's Settings, under Voice."
            )
        }
        let ears = here.map { (language: $0, transcriber: transcriber(for: Locale(identifier: $0))) }
        let modules = ears.map(\.transcriber)
        guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: modules) else {
            throw Microphone.Unavailable(reason: "This device can't listen in these languages at once.")
        }
        let analyzer = SpeechAnalyzer(modules: modules)
        let (input, feed) = AsyncStream.makeStream(of: AnalyzerInput.self)
        let judge = Judge(here, heard)
        do {
            try await analyzer.start(inputSequence: input)
            try await withThrowingTaskGroup(of: Void.self) { group in
                for ear in ears {
                    group.addTask {
                        for try await result in ear.transcriber.results {
                            await judge.take(result, in: ear.language)
                        }
                    }
                }
                group.addTask {
                    let converter = Converter(to: format)
                    for await piece in pieces {
                        if let buffer = try converter.convert(piece.buffer) {
                            feed.yield(AnalyzerInput(buffer: buffer))
                        }
                    }
                    feed.finish()
                    try Task.checkCancellation()
                    try await analyzer.finalizeAndFinishThroughEndOfInput()
                }
                try await group.waitForAll()
            }
        } catch {
            feed.finish()
            await analyzer.cancelAndFinishNow()
            throw error
        }
    }

    /// Keeps what each language heard, and tells of the one you speak.
    private actor Judge {
        /// Of one language: what's sure to stay, and what may still change.
        private struct Words {
            var kept = Tally()
            var latest = Tally()
        }

        private struct Tally {
            var text = ""
            /// How sure it is of each character, added up.
            var sure = 0.0

            static func + (one: Tally, other: Tally) -> Tally {
                Tally(text: one.text + other.text, sure: one.sure + other.sure)
            }
        }

        private let languages: [String]
        private let heard: @Sendable (Microphone.News) -> Void
        private var words: [String: Words] = [:]
        private var leader: String?

        init(_ languages: [String], _ heard: @escaping @Sendable (Microphone.News) -> Void) {
            self.languages = languages
            self.heard = heard
        }

        func take(_ result: SpeechTranscriber.Result, in language: String) {
            var tally = Tally()
            for run in result.text.runs {
                let text = String(result.text[run.range].characters)
                tally.text += text
                let sure = run[AttributeScopes.SpeechAttributes.ConfidenceAttribute.self] ?? 0.5
                tally.sure += sure * Double(text.count)
            }
            var now = words[language] ?? Words()
            if result.isFinal {
                now.kept = now.kept + tally
                now.latest = Tally()
            } else {
                now.latest = tally
            }
            words[language] = now
            let all = languages.compactMap { language in
                words[language].map { words in
                    let all = words.kept + words.latest
                    return Tongues.Heard(
                        language: language, text: all.text.trimmingCharacters(in: .whitespacesAndNewlines),
                        sure: all.sure / Double(max(all.text.count, 1))
                    )
                }
            }
            if let spoken = Tongues.spoken(all, before: leader) {
                leader = spoken.language
                heard(.all(spoken.text))
            }
        }
    }

    /// The microphone's sound, as the analyzer takes it.
    private final class Converter {
        private let format: AVAudioFormat
        private var converter: AVAudioConverter?

        init(to format: AVAudioFormat) {
            self.format = format
        }

        func convert(_ sound: AVAudioPCMBuffer) throws -> AVAudioPCMBuffer? {
            if sound.format == format {
                return sound
            }
            // Another microphone has another format.
            if converter?.inputFormat != sound.format {
                converter = AVAudioConverter(from: sound.format, to: format)
                // No quiet put in front of it.
                converter?.primeMethod = .none
            }
            let ratio = format.sampleRate / sound.format.sampleRate
            let room = AVAudioFrameCount((Double(sound.frameLength) * ratio).rounded(.up)) + 16
            guard let converter, let made = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: room) else {
                throw Microphone.Unavailable(reason: "The microphone's sound can't be used here.")
            }
            var given = false
            var failure: NSError?
            converter.convert(to: made, error: &failure) { _, status in
                if given {
                    status.pointee = .noDataNow
                    return nil
                }
                given = true
                status.pointee = .haveData
                return sound
            }
            if let failure {
                throw failure
            }
            return made.frameLength > 0 ? made : nil
        }
    }

    func finish() {
        tap.close()
        sound.finish()
    }

    func cancel() {
        tap.close()
        sound.finish()
        work.cancel()
    }

    func reconnect() throws {
        try tap.reconnect()
    }
}
#endif

// MARK: - On screen

/// In Settings, under Voice.
struct TonguesRow: View {
    @Environment(Library.self) private var library

    var body: some View {
        if Tongues.possible {
            let chosen = library.voice.tongues.chosen
            NavigationLink {
                TonguesView()
            } label: {
                LabeledContent(
                    "Languages you speak",
                    value: chosen.isEmpty ? "iPhone's" : chosen.map(Tongues.name).joined(separator: ", ")
                )
            }
        }
    }
}

struct TonguesView: View {
    @Environment(Library.self) private var library
    @State private var search = ""

    var body: some View {
        let tongues = library.voice.tongues
        List {
            Section {
                ForEach(shown, id: \.self) { language in
                    row(language)
                }
            } footer: {
                Text("Choose up to \(Tongues.most). When you talk, Anvil finds out which of them it is, on this device. "
                    + "iOS downloads what it needs for each, once. With none chosen, it listens in your iPhone's language.")
            }
            .listRowBackground(Anvil.surface)
        }
        .anvilForm()
        .searchable(text: $search)
        .navigationTitle("Languages you speak")
        .navigationBarTitleDisplayMode(.inline)
        .task { await tongues.look() }
        .alert(
            "That didn't work",
            isPresented: Binding(get: { tongues.problem != nil }, set: { if !$0 { tongues.problem = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(tongues.problem ?? "")
        }
    }

    /// Those you chose first, then the rest.
    private var shown: [String] {
        let tongues = library.voice.tongues
        let all = tongues.chosen + tongues.offered.filter { !tongues.chosen.contains($0) }
        return search.isEmpty ? all : all.filter { Tongues.name(of: $0).localizedCaseInsensitiveContains(search) }
    }

    private func row(_ language: String) -> some View {
        let tongues = library.voice.tongues
        let on = tongues.chosen.contains(language)
        return Button {
            Task { await tongues.toggle(language) }
        } label: {
            HStack {
                Text(Tongues.name(of: language)).foregroundStyle(Anvil.text)
                Spacer()
                if tongues.getting == language {
                    ProgressView()
                } else if on {
                    Image(systemName: "checkmark").foregroundStyle(Anvil.accent)
                }
            }
        }
        .disabled(!on && (tongues.chosen.count >= Tongues.most || tongues.getting != nil))
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}
