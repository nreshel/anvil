import AVFoundation
import NaturalLanguage
import Observation
import Speech
import SwiftUI
import UIKit

/// Talking with Anvil: your speech becomes the message, as you say it, and
/// answers are read aloud, by a natural voice if you downloaded it, else by
/// iOS's own. All of it on this device: nothing you say leaves it. In a
/// conversation both also go on by themselves, as on the desktop
/// (`app/voice.rs` in anvil-gui).
@Observable
@MainActor
final class Voice {
    /// When an answer is read without your asking.
    enum Aloud: String, CaseIterable, Identifiable {
        case never, spoken, always

        var id: Self { self }

        var name: String {
            switch self {
            case .never: "Never"
            case .spoken: "When I talk"
            case .always: "Always"
            }
        }
    }

    enum Listening {
        case off
        /// Asking for permission, and starting the microphone.
        case starting
        case on
        /// The microphone is off; the last words are on their way.
        case finishing
    }

    /// Why it can't listen.
    struct Problem: Equatable, Sendable {
        let text: String
        /// It's yours to allow, in Settings.
        var permission = false
    }

    var aloud = Aloud(rawValue: UserDefaults.standard.string(forKey: "voice.aloud") ?? "") ?? .spoken {
        didSet { UserDefaults.standard.set(aloud.rawValue, forKey: "voice.aloud") }
    }
    private(set) var listening = Listening.off
    var problem: Problem?
    /// The answer being read aloud.
    private(set) var reading: UUID?

    /// `natural`: tests have their own.
    init(natural: NaturalVoice? = nil) {
        let natural = natural ?? NaturalVoice()
        self.natural = natural
        ear.done = { [weak self] utterance in
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated { self?.said(utterance) }
            }
        }
        synthesizer.delegate = ear
        natural.said = { [weak self] in self?.said($0) }
        natural.gaveUp = { [weak self] rest in
            guard let self else {
                return
            }
            self.naturally = false
            for utterance in rest {
                self.synthesizer.speak(utterance)
            }
        }
        let center = NotificationCenter.default
        // A call, or another app's sound.
        watchers.append(center.addObserver(
            forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
        ) { [weak self] note in
            let began = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                == AVAudioSession.InterruptionType.began.rawValue
            MainActor.assumeIsolated {
                if began {
                    self?.interrupted()
                }
            }
        })
        // Headphones put on or taken off: the microphone is another one now.
        watchers.append(center.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.changedMicrophone() }
        })
    }

    @ObservationIgnored private var watchers: [NSObjectProtocol] = []

    // MARK: A conversation

    /// Whose turn it is, talking hands-free.
    enum Turn {
        case yours
        /// Your last words are written down, or the answer is on its way.
        case working
        case speaking
        /// It asks something that takes a tap.
        case needsYou
    }

    /// In a conversation, Anvil sends what you said when you stop talking,
    /// reads the answer, and listens again. Nil: there's none.
    private(set) var turn: Turn?
    var conversing: Bool { turn != nil }

    /// Where your words go, and what sends them.
    @ObservationIgnored private var talk: (box: Binding<String>, send: () -> Void)?
    /// The newest of the chat.
    @ObservationIgnored private var now = Now(nil, writing: false, grows: false)
    /// It said that you're needed at the screen.
    @ObservationIgnored private var noticed = false
    /// When your turn ends if you say nothing, and since when it listens.
    @ObservationIgnored private var giveUp = ContinuousClock.now
    @ObservationIgnored private var since = ContinuousClock.now

    /// A conversation ends after this long without a word.
    private static let patience = Duration.seconds(30)

    /// Starts one. `send` sends what's in `box`.
    func converse(into box: Binding<String>, send: @escaping () -> Void) {
        guard !conversing else {
            return
        }
        stop()
        talk = (box, send)
        // What it last followed may be your computer's chat.
        now = Now(nil, writing: false, grows: false)
        noticed = false
        yourTurn()
    }

    /// Stops reading the answer: it's your turn, once it's no longer written.
    func interrupt() {
        stopReading()
        goOn()
    }

    /// Goes on with the conversation, if there's one: whose turn is it?
    private func goOn() {
        guard conversing else {
            return
        }
        if !now.asks {
            noticed = false
        }
        if listening == .starting || listening == .on {
            take(.yours)
        } else if !waiting.isEmpty {
            take(.speaking)
        } else if now.asks {
            take(.needsYou)
            if !noticed {
                noticed = true
                notice("I need you at the screen.")
            }
        } else if listening == .finishing || now.writing || reading != nil || expecting.0 {
            take(.working)
        } else if now.failed {
            // The chat says why.
            endConversation()
        } else {
            // The end of its own voice isn't yours.
            yourTurn(after: .milliseconds(250))
        }
    }

    private func take(_ turn: Turn) {
        if self.turn != turn {
            self.turn = turn
        }
        // A locked phone stops Anvil, and you aren't touching this one. It
        // may lock while it waits for a tap.
        UIApplication.shared.isIdleTimerDisabled = turn != .needsYou
    }

    private func yourTurn(after pause: Duration = .zero) {
        guard let talk else {
            return
        }
        take(.yours)
        giveUp = ContinuousClock.now + Self.patience
        listen(into: talk.box, after: pause)
    }

    /// Your turn is over: what you said goes. If you said nothing, or
    /// goodbye, that was it.
    private func turnIsOver(said: String, before: String) {
        guard let talk else {
            return
        }
        if Self.isGoodbye(said) {
            talk.box.wrappedValue = before
            dictated = false
            endConversation()
        } else if !said.isEmpty {
            talk.send()
        } else if giveUp - ContinuousClock.now > .seconds(1) {
            // iOS stops by itself when it hears nothing, sooner than you do.
            // If that was at once, headphones may still be switching on.
            let brief = ContinuousClock.now - since < .seconds(1)
            listen(into: talk.box, after: brief ? .milliseconds(500) : .zero)
        } else {
            endConversation()
        }
    }

    /// The microphone and the voice are off by now.
    private func endConversation() {
        guard conversing else {
            return
        }
        turn = nil
        talk = nil
        hush()
        UIApplication.shared.isIdleTimerDisabled = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Words that end a conversation, if you say nothing else.
    static func isGoodbye(_ said: String) -> Bool {
        var words = Transcript.words(said)
        if words.count > 1, words.last == "anvil" {
            words.removeLast()
        }
        return ["stop", "stop listening", "goodbye", "bye", "bye bye", "end the conversation"]
            .contains(words.joined(separator: " "))
    }

    /// How long without a new word after `said` ends your turn. iOS often
    /// writes the full stop only at the very end, so a sentence without one
    /// may well be whole.
    static func pause(after said: String) -> Duration {
        // Nobody stops here.
        let hanging: Set = ["and", "or", "but", "so", "because", "the", "a", "um", "uh", "hmm"]
        guard let last = said.last, let word = Transcript.words(said).last else {
            return patience
        }
        if hanging.contains(word) || last == "," || last == "…" || said.hasSuffix("..") {
            return .milliseconds(3500)
        }
        return ".!?。！？؟।".contains(last) ? .milliseconds(1500) : .milliseconds(2000)
    }

    // MARK: Listening

    /// Whether you allow it, and the microphone itself, for a conversation or
    /// not. Tests have their own, without a sound.
    @ObservationIgnored var permission: () async -> Problem? = { await Microphone.permission() }
    @ObservationIgnored var switchOn: (Bool, @escaping @Sendable (Microphone.News) -> Void) throws -> any Hearing = {
        try Microphone.start(conversing: $0, $1)
    }
    @ObservationIgnored private var microphone: (any Hearing)?
    @ObservationIgnored private var transcript = Transcript()
    /// The message box, what was in it, and what listening last put there.
    @ObservationIgnored private var box: Binding<String>?
    @ObservationIgnored private var before: String?
    @ObservationIgnored private var written: String?
    /// The message in the box has words you said.
    @ObservationIgnored private var dictated = false
    /// Which listening it is: what comes late from the one before is dropped.
    @ObservationIgnored private var round = 0
    @ObservationIgnored private var patience: Task<Void, Never>?

    /// It switches off by itself after this long without a new word.
    private static let silence = Duration.seconds(10)
    /// How long the last words may take once the microphone is off.
    private static let last = Duration.seconds(2)

    /// Listens, and writes what you say into `box`, after what's there.
    /// `pause`: how long it waits first.
    func listen(into box: Binding<String>, after pause: Duration = .zero) {
        guard listening == .off else {
            return
        }
        stopReading()
        round += 1
        let round = round
        listening = .starting
        self.box = box
        before = nil
        written = nil
        transcript = Transcript()
        Task {
            if pause > .zero {
                try? await Task.sleep(for: pause)
            }
            let problem = await permission()
            guard self.round == round else {
                return
            }
            if let problem {
                fail(problem)
                return
            }
            do {
                microphone = try switchOn(conversing) { news in
                    DispatchQueue.main.async {
                        MainActor.assumeIsolated { self.heard(news, in: round) }
                    }
                }
                listening = .on
                since = ContinuousClock.now
                wait(conversing ? giveUp - ContinuousClock.now : Self.silence)
            } catch let error as Microphone.Unavailable {
                fail(Problem(text: error.reason))
            } catch {
                fail(Problem(text: error.localizedDescription))
            }
        }
    }

    /// You're done talking: the last words still come.
    func finishListening() {
        switch listening {
        case .on:
            listening = .finishing
            microphone?.finish()
            wait(Self.last)
            goOn()
        case .starting: end()
        case .off, .finishing: break
        }
    }

    /// Stops at once: the box keeps what's in it.
    private func end() {
        round += 1
        patience?.cancel()
        patience = nil
        microphone?.cancel()
        microphone = nil
        box = nil
        listening = .off
    }

    /// The last words are in: in a conversation, they go.
    private func over() {
        let (said, before) = (transcript.text, self.before ?? "")
        end()
        if conversing {
            turnIsOver(said: said, before: before)
        }
    }

    private func fail(_ problem: Problem) {
        end()
        endConversation()
        self.problem = problem
    }

    private func heard(_ news: Microphone.News, in round: Int) {
        guard round == self.round else {
            return
        }
        switch news {
        case .words(let text, let ended):
            transcript.take(text, ended: ended)
            guard let box, !transcript.text.isEmpty else {
                return
            }
            let before = before ?? box.wrappedValue
            self.before = before
            let now = Transcript.join(before, transcript.text)
            if now != written {
                written = now
                box.wrappedValue = now
                dictated = true
                if listening == .on {
                    wait(conversing ? Self.pause(after: transcript.text) : Self.silence)
                }
            }
        case .finished: over()
        case .failed(let reason):
            // Once it has your words, how it ended doesn't matter.
            if transcript.text.isEmpty {
                fail(Problem(text: reason))
            } else {
                over()
            }
        }
    }

    /// Switches off, unless something new comes first.
    private func wait(_ time: Duration) {
        patience?.cancel()
        let round = round
        patience = Task {
            try? await Task.sleep(for: time)
            if !Task.isCancelled, self.round == round {
                if listening == .on {
                    finishListening()
                } else {
                    over()
                }
            }
        }
    }

    /// The box changed. If it was you, typing, that's the message now.
    func edited(_ draft: String) {
        // In a conversation the box is empty but for what you said.
        if conversing, !draft.isEmpty, draft != written {
            stop()
            return
        }
        if let written, listening != .off, draft != written {
            end()
        }
        if draft.isEmpty {
            dictated = false
        }
    }

    private func interrupted() {
        if conversing {
            stop()
            return
        }
        finishListening()
        stopReading()
    }

    private func changedMicrophone() {
        guard listening == .on, let microphone else {
            return
        }
        do {
            try microphone.reconnect()
        } catch {
            finishListening()
        }
    }

    // MARK: Reading aloud

    /// Says something; nil: the synthesizer does. Tests have their own.
    @ObservationIgnored var speak: ((AVSpeechUtterance) -> Void)?
    @ObservationIgnored private let synthesizer = AVSpeechSynthesizer()
    /// The natural voice, once you downloaded it.
    let natural: NaturalVoice
    /// Whether that one reads this answer. Nil: nothing of it was said yet.
    /// One voice reads all of an answer, unless it can't go on.
    @ObservationIgnored private var naturally: Bool?
    @ObservationIgnored private let ear = Ear()
    /// The message is sent, and its answer is to be read: the last line
    /// before it, if there was one.
    @ObservationIgnored private var expecting: (Bool, after: UUID?) = (false, nil)
    /// What was said of the answer, and what's still to be heard of it.
    @ObservationIgnored private var spoken: [String] = []
    @ObservationIgnored private var waiting: [AVSpeechUtterance] = []
    /// The answer is written, and all of it handed over.
    @ObservationIgnored private var whole = false
    @ObservationIgnored private var voices: [String: AVSpeechSynthesisVoice] = [:]

    /// A message is on its way, after `last`: its answer is read aloud if
    /// that's what you chose, or you're in a conversation.
    func sent(after last: UUID?) {
        let asked = conversing || aloud == .always || (aloud == .spoken && dictated)
        end()
        stopReading()
        dictated = false
        expecting = (asked, last)
        goOn()
    }

    /// The newest line of the thread, as it's written.
    struct Now: Equatable {
        var id: UUID?
        var answer = false
        var text = ""
        var writing = false
        /// Its text only grows, so it's read while it's written. Work's is
        /// replaced by its summary: that's read at the end.
        var grows = false
        /// It waits for your answer, by a tap.
        var asks = false
        var failed = false

        init(_ line: ChatSession.Line?, writing: Bool, grows: Bool, asks: Bool = false) {
            self.asks = asks
            self.writing = writing
            guard let line else {
                return
            }
            id = line.id
            answer = line.role == .assistant
            text = line.text
            failed = line.outcome == "failed"
            self.grows = grows && line.project == nil
        }
    }

    func follow(_ now: Now) {
        self.now = now
        readOn()
        goOn()
    }

    /// Reads on, as the answer is written.
    private func readOn() {
        guard let id = now.id, now.answer else {
            return
        }
        if expecting.0, id != expecting.after {
            begin(id, asked: false)
        }
        guard reading == id, !whole, !now.writing || now.grows else {
            return
        }
        say(Spoken.passages(in: now.text, done: !now.writing), done: !now.writing)
    }

    /// Reads an answer you asked to hear.
    func read(_ line: ChatSession.Line) {
        end()
        stopReading()
        endConversation()
        begin(line.id, asked: true)
        say(Spoken.passages(in: line.text, done: true), done: true)
    }

    func stopReading() {
        expecting = (false, nil)
        guard reading != nil else {
            return
        }
        waiting = []
        hush()
        rest()
    }

    private func hush() {
        synthesizer.stopSpeaking(at: .immediate)
        natural.stop()
    }

    /// Says a sentence, for you to hear the voice you chose.
    func sample() {
        stop()
        begin(UUID(), asked: true)
        say(["Hi, I'm Anvil. This is how I sound when I read an answer to you."], done: true)
    }

    /// Both: you left the chat, or Anvil.
    func stop() {
        end()
        stopReading()
        endConversation()
        dictated = false
    }

    private func begin(_ id: UUID, asked: Bool) {
        expecting = (false, nil)
        reading = id
        spoken = []
        waiting = []
        whole = false
        naturally = nil
        voices = [:]
        // A conversation has its own, for its whole length.
        guard !conversing else {
            return
        }
        // What you ask to hear plays in Silent Mode too; what's read by
        // itself doesn't.
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(asked ? .playback : .soloAmbient, mode: asked ? .spokenAudio : .default)
        try? session.setActive(true)
    }

    private func say(_ passages: [String], done: Bool) {
        let new = Spoken.new(in: passages, after: spoken)
        if !new.isEmpty {
            spoken += new
            let language = Spoken.language(of: spoken.joined(separator: " "))
            let voice = voice(for: language)
            for passage in new {
                let utterance = AVSpeechUtterance(string: passage)
                utterance.voice = voice
                waiting.append(utterance)
                hand(utterance, in: language)
            }
        }
        whole = done
        if whole && waiting.isEmpty {
            rest()
        }
    }

    private func hand(_ utterance: AVSpeechUtterance, in language: String) {
        if let speak {
            speak(utterance)
            return
        }
        let naturally = naturally ?? natural.speaks(language)
        self.naturally = naturally
        if naturally {
            natural.say(utterance, in: language)
        } else {
            synthesizer.speak(utterance)
        }
    }

    /// Anvil's own words, in a conversation: not an answer's.
    private func notice(_ text: String) {
        let utterance = AVSpeechUtterance(string: text)
        let language = Spoken.language(of: text)
        utterance.voice = voice(for: language)
        hand(utterance, in: language)
    }

    func said(_ utterance: ObjectIdentifier) {
        // One that was stopped isn't waited for any more.
        guard let index = waiting.firstIndex(where: { ObjectIdentifier($0) == utterance }) else {
            return
        }
        waiting.remove(at: index)
        if whole && waiting.isEmpty {
            rest()
        }
        goOn()
    }

    /// Nothing more to read: other apps' sound goes on.
    private func rest() {
        reading = nil
        spoken = []
        whole = false
        guard !conversing else {
            return
        }
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func voice(for language: String) -> AVSpeechSynthesisVoice? {
        if let voice = voices[language] {
            return voice
        }
        let installed = AVSpeechSynthesisVoice.speechVoices()
            // No novelty voices, nor the robotic ones of old.
            .filter { $0.voiceTraits.isEmpty && !$0.identifier.contains("eloquence") }
            .map { Spoken.Installed(id: $0.identifier, language: $0.language, quality: $0.quality.rawValue) }
        let usual = AVSpeechSynthesisVoice(language: language)
        let voice = Spoken.best(for: language, usual: usual?.identifier, among: installed)
            .flatMap(AVSpeechSynthesisVoice.init(identifier:)) ?? usual
        voices[language] = voice
        return voice
    }

    /// Hears from the synthesizer, on whichever thread it says so.
    private final class Ear: NSObject, AVSpeechSynthesizerDelegate {
        var done: (@Sendable (ObjectIdentifier) -> Void)?

        func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
            done?(ObjectIdentifier(utterance))
        }

        func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
            done?(ObjectIdentifier(utterance))
        }
    }
}

// MARK: - The microphone

/// What listens: a microphone.
protocol Hearing: AnyObject {
    /// No more sound; the last words come, then `finished`.
    func finish()
    func cancel()
    /// It's another one now, with another format.
    func reconnect() throws
}

/// The microphone, and iOS making words of it, on this device only. Not on
/// the main actor: sound arrives on a thread of its own.
final class Microphone: Hearing, @unchecked Sendable {
    enum News: Sendable {
        /// What it has heard. `ended`: you paused, and what comes next may
        /// start afresh.
        case words(String, ended: Bool)
        case finished
        case failed(String)
    }

    struct Unavailable: Error {
        let reason: String
    }

    private let engine = AVAudioEngine()
    private let request = SFSpeechAudioBufferRecognitionRequest()
    private let recognizer: SFSpeechRecognizer
    private var task: SFSpeechRecognitionTask?
    /// The microphone is on.
    private var opened = false
    /// Anvil talks too, by turns: the audio session is on until that ends.
    private let conversing: Bool

    private init(_ recognizer: SFSpeechRecognizer, conversing: Bool) {
        self.recognizer = recognizer
        self.conversing = conversing
    }

    /// Asks, the first time, for the microphone and for turning speech into
    /// text. Nil: both are allowed.
    static func permission() async -> Voice.Problem? {
        guard await AVAudioApplication.requestRecordPermission() else {
            return Voice.Problem(text: "Allow Anvil to use the microphone in Settings.", permission: true)
        }
        let status = await withCheckedContinuation {
            (answered: CheckedContinuation<SFSpeechRecognizerAuthorizationStatus, Never>) in
            SFSpeechRecognizer.requestAuthorization { answered.resume(returning: $0) }
        }
        switch status {
        case .authorized: return nil
        case .restricted: return Voice.Problem(text: "Speech recognition is switched off on this device.")
        default: return Voice.Problem(text: "Allow Anvil to use speech recognition in Settings.", permission: true)
        }
    }

    /// One for your language that works without Apple's servers.
    private static func onDevice() throws -> SFSpeechRecognizer {
        let locales = Locale.preferredLanguages.prefix(1).map(Locale.init(identifier:)) + [Locale.current]
        for locale in locales {
            if let recognizer = SFSpeechRecognizer(locale: locale), recognizer.supportsOnDeviceRecognition {
                return recognizer
            }
        }
        let language = locales.first.flatMap { Locale.current.localizedString(forIdentifier: $0.identifier) }
        throw Unavailable(
            reason: "This device can't turn speech into text by itself in \(language ?? "your language") yet, and "
                + "Anvil doesn't send your voice to Apple instead. Try switching on Enable Dictation in Settings, "
                + "General, Keyboard: iOS then downloads what it needs."
        )
    }

    static func start(
        conversing: Bool, _ heard: @escaping @Sendable (News) -> Void
    ) throws -> Microphone {
        let microphone = Microphone(try onDevice(), conversing: conversing)
        do {
            try microphone.open(heard)
        } catch {
            microphone.cancel()
            throw error
        }
        return microphone
    }

    private func open(_ heard: @escaping @Sendable (News) -> Void) throws {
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
        request.shouldReportPartialResults = true
        request.requiresOnDeviceRecognition = true
        request.addsPunctuation = true
        request.taskHint = .dictation
        try connect()
        task = recognizer.recognitionTask(with: request) { result, error in
            if let result {
                heard(.words(
                    result.bestTranscription.formattedString, ended: result.speechRecognitionMetadata != nil
                ))
                if result.isFinal {
                    heard(.finished)
                }
            } else if let error {
                heard(Self.news(of: error as NSError))
            }
        }
    }

    private func connect() throws {
        let input = engine.inputNode
        let format = input.outputFormat(forBus: 0)
        // Without this, `installTap` ends the app.
        guard format.sampleRate > 0, format.channelCount > 0 else {
            throw Unavailable(reason: "There's no microphone to listen with.")
        }
        opened = true
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [request] sound, _ in
            request.append(sound)
        }
        engine.prepare()
        try engine.start()
    }

    /// The microphone is another one now, with another format.
    func reconnect() throws {
        engine.stop()
        engine.inputNode.removeTap(onBus: 0)
        try connect()
    }

    /// The microphone off; the last words come, then `finished`.
    func finish() {
        close()
        request.endAudio()
    }

    func cancel() {
        close()
        task?.cancel()
    }

    private func close() {
        guard opened else {
            return
        }
        opened = false
        engine.stop()
        engine.inputNode.removeTap(onBus: 0)
        guard !conversing else {
            return
        }
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Hearing nothing isn't a failure.
    static func news(of error: NSError) -> News {
        switch (error.domain, error.code) {
        case ("kAFAssistantErrorDomain", 1110), ("kAFAssistantErrorDomain", 203),
             ("kAFAssistantErrorDomain", 216), ("kLSRErrorDomain", 301):
            .finished
        case ("kLSRErrorDomain", 201):
            .failed("Dictation is off on this device. Switch on Enable Dictation in Settings, General, Keyboard.")
        default:
            .failed(error.localizedDescription)
        }
    }
}

/// What was said so far. After a pause iOS may start its text afresh, without
/// what came before: that's kept here.
struct Transcript: Equatable {
    private var kept = ""
    private var current = ""
    private var ended = false

    var text: String { Self.join(kept, current) }

    mutating func take(_ text: String, ended: Bool) {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        // The last news may have no words in it.
        guard !text.isEmpty else {
            self.ended = self.ended || ended
            return
        }
        if startsOver(text) {
            kept = self.text
        }
        current = text
        self.ended = ended
    }

    /// `text` isn't the same words with more or better ones, but new ones.
    private func startsOver(_ text: String) -> Bool {
        let (old, new) = (Self.words(current), Self.words(text))
        let same = zip(old, new).prefix { $0 == $1 }.count
        guard !old.isEmpty, same * 2 < old.count else {
            return false
        }
        return ended || (old.count >= 4 && new.count * 2 <= old.count)
    }

    static func join(_ before: String, _ words: String) -> String {
        guard let last = before.last else {
            return words
        }
        return last.isWhitespace ? before + words : before + " " + words
    }

    static func words(_ text: String) -> [String] {
        text.lowercased().split { !$0.isLetter && !$0.isNumber }.map(String.init)
    }
}

// MARK: - An answer as it's said

/// An answer's Markdown as sentences to say.
enum Spoken {
    /// The answer's sentences. While it's written (`done` is false) only
    /// those that are whole: more text adds to them, and changes none.
    static func passages(in text: String, done: Bool) -> [String] {
        let blocks = Markdown.blocks(in: text)
        var passages: [String] = []
        for (index, block) in blocks.enumerated() {
            let whole = done || index < blocks.count - 1
            switch block {
            case .paragraph(let text), .quote(let text):
                passages += sentences(in: text, whole: whole)
            case .heading(_, let text):
                if whole {
                    passages.append(text)
                }
            case .item(let mark, let text, _):
                var said = sentences(in: text, whole: whole)
                if mark != "•", let first = said.first {
                    said[0] = "\(mark) \(first)"
                }
                passages += said
            case .code:
                passages.append("The code is in the chat.")
            case .table(let text):
                if whole {
                    passages += rows(in: text)
                }
            case .rule: break
            }
        }
        return passages.map(clean).filter { $0.contains { $0.isLetter || $0.isNumber } }
    }

    /// What of `passages` wasn't said yet. The finished answer may differ
    /// from what was read as it was written: nothing is said twice then.
    static func new(in passages: [String], after spoken: [String]) -> [String] {
        if passages.starts(with: spoken) {
            return Array(passages.dropFirst(spoken.count))
        }
        let spoken = Set(spoken)
        return passages.filter { !spoken.contains($0) }
    }

    /// A table's rows, their cells one after another.
    private static func rows(in table: String) -> [String] {
        table.split(separator: "\n").compactMap { row in
            let cells = row.split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
            let line = cells.allSatisfy { $0.allSatisfy { "-: ".contains($0) } }
            return line ? nil : cells.joined(separator: ", ")
        }
    }

    private static let short: Set<String> = ["mr", "mrs", "ms", "dr", "st", "vs", "prof", "approx"]

    /// `text` cut where a sentence or a line ends. The last one, if it isn't
    /// `whole`, may go on: it's left out.
    static func sentences(in text: String, whole: Bool) -> [String] {
        let characters = Array(text)
        var found: [String] = []
        var start = 0
        var index = 0
        func cut(at end: Int) {
            let sentence = String(characters[start..<end]).trimmingCharacters(in: .whitespacesAndNewlines)
            if !sentence.isEmpty {
                found.append(sentence)
            }
            start = end
        }
        while index < characters.count {
            let character = characters[index]
            index += 1
            if character == "\n" || "。！？".contains(character) {
                cut(at: index)
            } else if ".!?…".contains(character) {
                // "stop.)" and "stop.**" end after the bracket.
                var after = index
                while after < characters.count, "\"')]*_”’»".contains(characters[after]) {
                    after += 1
                }
                guard after < characters.count, characters[after].isWhitespace else {
                    continue
                }
                if character == ".", !ends(characters[start..<(index - 1)]) {
                    continue
                }
                cut(at: after)
                index = after
            }
        }
        if whole {
            cut(at: characters.count)
        }
        return found
    }

    /// Whether the dot after `text` ends a sentence: not in "e.g.", "Dr." or
    /// "J. Smith".
    private static func ends(_ text: ArraySlice<Character>) -> Bool {
        let word = text.reversed().prefix { !$0.isWhitespace && $0 != "(" }
        if word.count == 1, let only = word.first, only.isLetter, only != "I" {
            return false
        }
        if word.contains("."), word.allSatisfy({ $0.isLetter || $0 == "." }), word.count <= 5 {
            return false
        }
        return !short.contains(String(word.reversed()).lowercased())
    }

    /// Without what isn't said: Markdown's marks, addresses, emoji.
    static func clean(_ text: String) -> String {
        var text = String(Markdown.inline(text).characters)
        // Marks whose other half is in another sentence.
        for mark in ["**", "__", "~~", "`"] {
            text = text.replacingOccurrences(of: mark, with: "")
        }
        text = text.replacingOccurrences(of: #"<br\s*/?>"#, with: " ", options: .regularExpression)
        text = text.replacingOccurrences(of: #"\]\([^)\s]*\)"#, with: "", options: .regularExpression)
        text = text.replacingOccurrences(
            of: #"https?://(?:www\.)?([^/\s]+)\S*"#, with: "$1", options: .regularExpression
        )
        text = String(text.filter { character in
            !character.unicodeScalars.contains { $0.properties.isEmojiPresentation || $0.value == 0xFE0F }
        })
        return text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    /// The language to read `text` in, such as "en-CA": yours, unless it's
    /// clearly in another.
    static func language(of text: String, yours: [String] = Locale.preferredLanguages) -> String {
        let first = yours.first ?? "en-US"
        let recognizer = NLLanguageRecognizer()
        recognizer.processString(text)
        guard text.count >= 20, let (found, sure) = recognizer.languageHypotheses(withMaximum: 1).first,
              sure > 0.8 else {
            return first
        }
        if let own = yours.first(where: { base($0) == base(found.rawValue) }) {
            return own
        }
        // Voices go by country here.
        return ["zh-Hans": "zh-CN", "zh-Hant": "zh-TW"][found.rawValue] ?? found.rawValue
    }

    /// A voice on this device.
    struct Installed {
        let id: String
        let language: String
        let quality: Int
    }

    /// The best voice for `language`: one you downloaded if there is one,
    /// then the one for your country. `usual`: what iOS would use.
    static func best(for language: String, usual: String?, among voices: [Installed]) -> String? {
        let fitting = voices.filter { base($0.language) == base(language) }
        guard let top = fitting.map(\.quality).max() else {
            return nil
        }
        let best = fitting.filter { $0.quality == top }
        return (best.first { $0.id == usual } ?? best.first { $0.language == language } ?? best.first)?.id
    }

    private static func base(_ language: String) -> String {
        String(language.prefix { $0 != "-" && $0 != "_" })
    }
}

// MARK: - On screen

/// By the message box: tap it and talk, tap again when you're done.
struct MicButton: View {
    @Environment(Library.self) private var library
    @Binding var draft: String

    var body: some View {
        let voice = library.voice
        let on = voice.listening == .on || voice.listening == .starting
        // A conversation switches it on and off by itself.
        if !voice.conversing {
            Button(on ? "Stop listening" : "Talk", systemImage: on ? "mic.fill" : "mic") {
                if on {
                    voice.finishListening()
                } else {
                    voice.listen(into: $draft)
                }
            }
            .buttonStyle(IconButton(active: on))
            .symbolEffect(.pulse, isActive: voice.listening == .on)
            .disabled(voice.listening == .finishing)
            .sensoryFeedback(.selection, trigger: voice.listening == .on)
        }
    }
}

/// In place of Send while the message box is empty: starts a conversation.
struct ConverseButton: View {
    let start: () -> Void

    var body: some View {
        Button(action: start) {
            Image(systemName: "waveform")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(Color.white)
                .frame(width: 32, height: 32)
                .background(Anvil.accentFill, in: Circle())
        }
        .accessibilityLabel("Talk hands-free")
    }
}

/// Over the message box in a conversation: whose turn it is.
struct ConversationBar: View {
    @Environment(Library.self) private var library
    /// Stops the answer, for you to talk.
    let interrupt: () -> Void

    var body: some View {
        if let turn = library.voice.turn {
            HStack(spacing: 8) {
                Image(systemName: "waveform")
                    .foregroundStyle(turn == .yours ? Anvil.accent : Anvil.text3)
                    .symbolEffect(.variableColor.iterative, isActive: turn == .yours)
                Text(title(turn))
                    .foregroundStyle(Anvil.text)
                    .lineLimit(1)
                    .layoutPriority(1)
                Text(detail(turn))
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
                    .lineLimit(1)
                Spacer(minLength: 4)
                if turn == .speaking || (turn == .working && library.voice.listening == .off) {
                    Button("Interrupt", action: interrupt)
                        .buttonStyle(SecondaryButton())
                        .accessibilityHint("Stops the answer, so you can talk")
                }
                Button("End") { library.voice.stop() }
                    .buttonStyle(SecondaryButton())
                    .accessibilityLabel("End the conversation")
            }
            .font(.inter(14))
            .padding(.horizontal, 6)
            .sensoryFeedback(.selection, trigger: turn == .yours)
        }
    }

    private func title(_ turn: Voice.Turn) -> String {
        switch turn {
        case .yours: "Listening"
        case .working: "Working on it"
        case .speaking: "Speaking"
        case .needsYou: "Your choice"
        }
    }

    private func detail(_ turn: Voice.Turn) -> String {
        switch turn {
        case .yours: "Stop talking, and it's sent"
        case .needsYou: "Tap what it should do"
        case .working, .speaking: ""
        }
    }
}

/// Over the message box while an answer is read.
struct ReadingBar: View {
    @Environment(Library.self) private var library

    var body: some View {
        // A conversation has its own bar.
        if library.voice.reading != nil && !library.voice.conversing {
            HStack(spacing: 8) {
                Image(systemName: "speaker.wave.2").foregroundStyle(Anvil.accent)
                Text("Reading aloud").foregroundStyle(Anvil.text2)
                Spacer()
                Button("Stop") { library.voice.stopReading() }
                    .foregroundStyle(Anvil.accent)
                    .accessibilityLabel("Stop reading")
            }
            .font(.inter(14))
            .padding(.horizontal, 6)
        }
    }
}

/// Under an answer: hear it, or stop.
struct ReadButton: View {
    @Environment(Library.self) private var library
    let line: ChatSession.Line

    var body: some View {
        let reading = library.voice.reading == line.id
        Button {
            if reading {
                library.voice.stopReading()
            } else {
                library.voice.read(line)
            }
        } label: {
            Image(systemName: reading ? "stop.circle" : "speaker.wave.2")
                .font(.system(size: 13))
                .foregroundStyle(reading ? Anvil.accent : Anvil.text3)
                .frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(reading ? "Stop reading" : "Read aloud")
    }
}

/// What a chat's screen does for voice: follows the newest answer to read
/// it, notices your typing, and says why it can't listen.
private struct Talks: ViewModifier {
    @Environment(Library.self) private var library
    @Environment(\.openURL) private var openURL
    let draft: String
    let now: Voice.Now

    func body(content: Content) -> some View {
        let voice = library.voice
        let failed = Binding(get: { voice.problem != nil }, set: { if !$0 { voice.problem = nil } })
        content
            .onChange(of: draft) { _, draft in voice.edited(draft) }
            .onChange(of: now) { _, now in voice.follow(now) }
            .onDisappear { voice.stop() }
            .alert("Anvil can't listen", isPresented: failed, presenting: voice.problem) { problem in
                if problem.permission, let settings = URL(string: UIApplication.openSettingsURLString) {
                    Button("Open Settings") { openURL(settings) }
                }
                Button("OK", role: .cancel) {}
            } message: { problem in
                Text(problem.text)
            }
    }
}

extension View {
    /// `line`: the newest of the thread. `grows`: its text is only added to.
    /// `asks`: it waits for you to tap something.
    func talks(
        draft: String, line: ChatSession.Line?, writing: Bool, grows: Bool, asks: Bool = false
    ) -> some View {
        modifier(Talks(draft: draft, now: Voice.Now(line, writing: writing, grows: grows, asks: asks)))
    }
}
