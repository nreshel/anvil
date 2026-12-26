import AVFoundation
import CryptoKit
import SwiftUI
import UIKit
import XCTest
@testable import Anvil

/// Calls into the Rust library the way the app does, on the simulator.
final class AnvilTests: XCTestCase {
    private func folder() throws -> URL {
        let folder = FileManager.default.temporaryDirectory
            .appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }

    func testAnIPhoneIsOfferedModelsThatFit() throws {
        let iphone = DeviceInfo(
            name: "iPhone", chip: "iPhone17,1", ram: 8 << 30, available: 6 << 30,
            disk: 64 << 30, memorySpeed: 60e9, engine: "Anvil 0.1.0 (1)"
        )
        let found = try recommend(device: iphone, folder: try folder().path, list: nil, purpose: .chat)
        let best = try XCTUnwrap(found.models.first)
        XCTAssertNil(best.problem)
        XCTAssertFalse(best.files.isEmpty)
        XCTAssertLessThanOrEqual(best.settings.context, 32768)
        XCTAssertFalse(found.listDate.isEmpty)
    }

    func testThisDeviceIsMeasured() throws {
        let device = Device.info(folder: try folder())
        XCTAssertGreaterThan(device.ram, 0)
        XCTAssertGreaterThan(device.available, 0)
    }

    func testABrokenListIsRefused() {
        XCTAssertThrowsError(try checkList(list: Data("<html>".utf8)))
    }

    func testAMissingModelSaysWhy() {
        XCTAssertThrowsError(try Model.load(path: "/nowhere/model.gguf", settings: LoadSettings(context: 4096, cacheBits: 8))) { error in
            XCTAssertFalse(message(error).isEmpty)
        }
    }

    func testAPairingLinkNamesItsComputer() throws {
        let link = "anvil://pair?v=1&name=Rod%27s%20Mac&port=47823&hosts=192.168.1.20,100.88.1.2&fp="
            + String(repeating: "ab", count: 32) + "&code=c0de"
        XCTAssertEqual(try remoteLinkName(link: link), "Rod's Mac")
        XCTAssertThrowsError(try remoteLinkName(link: "https://example.com")) { error in
            XCTAssertFalse(message(error).isEmpty)
        }
    }

    func testAComputerThatIsntThereSaysSo() throws {
        let computer = RemoteComputer(
            name: "Nowhere", hosts: ["127.0.0.1"], port: 9, fingerprint: String(repeating: "ab", count: 32), key: "key"
        )
        let remote = try Remote(computer: computer)
        XCTAssertThrowsError(try remote.chats()) { error in
            XCTAssertTrue(message(error).contains("Nowhere"), message(error))
        }
    }

    @MainActor
    func testRejectedPartsOfTheComputersChangesStayRejected() {
        let before = (1...20).map { "line \($0)\n" }.joined()
        let after = before.replacingOccurrences(of: "line 2\n", with: "two\n")
            .replacingOccurrences(of: "line 18\n", with: "eighteen\n")
        func change(_ after: String, kept: [Bool]) -> RemoteFileDiff {
            RemoteFileDiff(path: "a.txt", kind: "modified", before: before, after: after, leftOut: false, kept: kept)
        }
        // As the window has it: the first part was rejected there.
        var file = RemoteReviewView.File(change(after, kept: [false, true]))
        XCTAssertEqual(file.hunks.count, 2)
        XCTAssertTrue(file.byPart)
        XCTAssertEqual(file.kept, [false, true])
        file.kept = [true, false]
        XCTAssertFalse(file.rejected)
        // Read again: the same file keeps your choices, another one doesn't.
        let same = RemoteReviewView.File(change(after, kept: [true, true]), earlier: [file])
        XCTAssertEqual(same.kept, [true, false])
        let other = RemoteReviewView.File(change(after + "more\n", kept: [true, true]), earlier: [file])
        XCTAssertEqual(other.kept, [true, true])
        file.keepAll(false)
        XCTAssertTrue(file.rejected)
        // A computer that sees other parts than this phone: the file as one.
        XCTAssertFalse(RemoteReviewView.File(change(after, kept: [true])).byPart)
    }

    @MainActor
    func testTheComputersTurnsReadAsThisPhonesThread() {
        let step = Card(tool: "run_command", verb: "Ran", rest: "`cargo test`", meta: "", detail: "ok", state: .done)
        let turns = [
            RemoteTurn(you: "Fix it", attached: ["a.txt"], text: "Fixed.", thinking: "", steps: [step], outcome: "done", note: "Done."),
            RemoteTurn(you: "And test it", attached: [], text: "", thinking: "Let me", steps: [], outcome: nil, note: nil),
        ]
        let lines = ComputerSession.lines(turns, chat: 7)
        XCTAssertEqual(lines.map(\.role), [.user, .assistant, .user, .assistant])
        XCTAssertEqual(lines[0].files.map(\.name), ["a.txt"])
        XCTAssertEqual(lines[2].files, [])
        XCTAssertEqual(lines[1].cards.first?.verb, "Ran")
        XCTAssertEqual(lines[1].outcome, "done")
        XCTAssertNotNil(lines[1].project, "work ends with a line across")
        XCTAssertNil(lines[3].project)
        // The same ids each time: the thread doesn't jump as news comes.
        XCTAssertEqual(lines.map(\.id), ComputerSession.lines(turns, chat: 7).map(\.id))
        XCTAssertEqual(Set(lines.map(\.id)).count, 4)
    }

    @MainActor
    func testPhotosAndFilesGoToTheComputer() throws {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8), format: format).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        let photo = try XCTUnwrap(Photos.keep(image))
        let files = [
            ChatSession.Attached(name: "notes.txt", text: "3 pm"),
            ChatSession.Attached(name: "Report.PDF", text: "Its text"),
        ]
        let sent = try XCTUnwrap(ComputerSession.attachments(photos: [photo], files: files))
        // A PDF goes as its text, and says so.
        XCTAssertEqual(sent.map(\.name), ["Photo.jpg", "notes.txt", "Report.PDF.txt"])
        XCTAssertEqual(Array(sent[0].data.prefix(3)), [0xFF, 0xD8, 0xFF])
        XCTAssertEqual(sent[1].data, Data("3 pm".utf8))
        // A photo that's gone isn't left out without a word.
        Photos.forget([photo])
        XCTAssertNil(ComputerSession.attachments(photos: [photo], files: []))

        XCTAssertEqual(ComputerSession.asked("Hi", files: files, photos: 1), "Hi")
        XCTAssertEqual(ComputerSession.asked("", files: [], photos: 0), "")
        XCTAssertEqual(ComputerSession.asked("", files: [], photos: 1), "What's in this photo?")
        XCTAssertFalse(ComputerSession.asked("", files: files, photos: 0).isEmpty)
    }

    func testTheComputerSaysWhatItTakes() {
        func about(attachments: Bool, blind: Bool) -> RemoteAbout {
            RemoteAbout(
                computer: "Mac", version: "0.1.0", developer: false, model: nil, projects: [],
                attachments: attachments, blind: blind
            )
        }
        let old = about(attachments: false, blind: false)
        XCTAssertEqual(Untaken(old, photo: true), .old)
        XCTAssertEqual(Untaken(old, photo: false), .old)
        let blind = about(attachments: true, blind: true)
        XCTAssertEqual(Untaken(blind, photo: true), .blind)
        XCTAssertNil(Untaken(blind, photo: false))
        XCTAssertNil(Untaken(about(attachments: true, blind: false), photo: true))
        // Not heard from yet: sending says.
        XCTAssertNil(Untaken(nil, photo: true))
    }

    func testMarkdownIsReadInBlocks() {
        let text = "# Title\n\nSome **bold** text\nmore.\n\n- one\n  - two\n3. three\n\n"
            + "```swift\nlet x = 1\n```\n> quoted\n| a | b |\n|---|---|\n---\n```py\nopen"
        XCTAssertEqual(Markdown.blocks(in: text), [
            .heading(1, "Title"),
            .paragraph("Some **bold** text\nmore."),
            .item("•", "one", 0),
            .item("•", "two", 1),
            .item("3.", "three", 0),
            .code("swift", "let x = 1"),
            .quote("quoted"),
            .table("| a | b |\n|---|---|"),
            .rule,
            // Still being written.
            .code("py", "open"),
        ])
    }

    @MainActor
    func testAChatIsKeptAndReadBack() throws {
        var answer = ChatSession.Line(role: .assistant, text: "Hi")
        answer.thinking = "Be friendly."
        answer.note = "3 tokens"
        let project = UUID()
        answer.project = project
        answer.changes = [ChatSession.Changed(path: "a.txt", before: "a\n"), ChatSession.Changed(path: "new.txt")]
        answer.outcome = "done"
        answer.cards = [ChatSession.Step(said: "Read a.txt")]
        let chat = SavedChat(
            id: UUID(), title: "Greeting", updated: Date(),
            lines: [ChatSession.Line(role: .user, text: "Hello"), answer]
        )
        let back = try JSONDecoder().decode(SavedChat.self, from: JSONEncoder().encode(chat))
        XCTAssertEqual(back.title, "Greeting")
        XCTAssertEqual(back.lines.map(\.text), ["Hello", "Hi"])
        XCTAssertEqual(back.lines.map(\.role), [.user, .assistant])
        XCTAssertEqual(back.lines[1].thinking, "Be friendly.")
        XCTAssertEqual(back.lines[1].note, "3 tokens")
        XCTAssertEqual(back.lines[1].project, project)
        XCTAssertEqual(back.lines[1].changes, answer.changes)
        XCTAssertEqual(back.lines[1].cards, answer.cards)
        XCTAssertEqual(ChatSession.status(of: back.lines), .readyToReview)
        XCTAssertNil(back.lines[0].project)
        XCTAssertEqual(ChatSession.title(of: "First line\nsecond"), "First line")
        XCTAssertEqual(ChatSession.title(of: String(repeating: "a", count: 60)).count, 48)
    }

    /// `@` pins a file, as on a computer: names that start with what you
    /// typed come first.
    @MainActor
    func testAFileIsPinnedWithAt() throws {
        XCTAssertEqual(ChatSession.mention(in: "fix @src/li"), "src/li")
        XCTAssertNil(ChatSession.mention(in: "fix @src/lib.rs "))
        XCTAssertNil(ChatSession.mention(in: "mail me@"))
        XCTAssertNil(ChatSession.mention(in: "fix @"))
        let files = ["tests/domain.rs", "src/main.rs", "src/lib.rs"]
        XCTAssertEqual(ChatSession.suggest(files, "MA"), ["src/main.rs", "tests/domain.rs"])
        XCTAssertEqual(ChatSession.suggest(files, "rs", most: 1).count, 1)
        XCTAssertEqual(ChatSession.complete("fix @li", with: "src/lib.rs"), "fix @src/lib.rs ")

        let project = try folder()
        try FileManager.default.createDirectory(
            at: project.appendingPathComponent("src/node_modules", isDirectory: true),
            withIntermediateDirectories: true
        )
        try "x".write(to: project.appendingPathComponent("src/a.rs"), atomically: true, encoding: .utf8)
        try "x".write(to: project.appendingPathComponent("src/node_modules/b.js"), atomically: true, encoding: .utf8)
        try "x".write(to: project.appendingPathComponent(".hidden"), atomically: true, encoding: .utf8)
        XCTAssertEqual(ChatSession.walk(project), ["src/a.rs"])
    }

    /// A plugin's tool you always allow doesn't ask again; others do.
    @MainActor
    func testYourDocumentsAreReadAndForgotten() async throws {
        let home = try folder()
        let notes = home.appendingPathComponent("Notes", isDirectory: true)
        let inside = notes.appendingPathComponent("Home", isDirectory: true)
        try FileManager.default.createDirectory(at: inside, withIntermediateDirectories: true)
        try "The notice period is two months.".write(
            to: inside.appendingPathComponent("lease.md"), atomically: true, encoding: .utf8
        )
        // As iCloud Drive leaves a file that isn't on the device.
        try Data("bplist".utf8).write(to: notes.appendingPathComponent(".Far away.pdf.icloud"))
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let index = home.appendingPathComponent("index", isDirectory: true)

        let documents = DocumentFolders(index: index, defaults: defaults)
        documents.add(inside)
        documents.add(notes)
        // The one inside it goes: it's in there.
        XCTAssertEqual(documents.folders.map(\.name), ["Notes"])
        documents.add(inside)
        XCTAssertEqual(documents.folders.count, 1)
        XCTAssertNil(documents.problem)
        XCTAssertEqual(DocumentFolders.plain("/private/var/mobile/Notes/"), "/var/mobile/Notes")
        try await read(documents) { $0.files == 1 && $0.waiting.count == 1 }
        XCTAssertTrue(documents.status.waiting.first?.hasSuffix("/Notes/Far away.pdf") == true)
        XCTAssertEqual(DocumentFolders.progress(documents.status), "1 document to ask about.")

        // The next time Anvil opens, it knows the folder.
        let again = DocumentFolders(index: index, defaults: defaults)
        again.resume()
        let folder = try XCTUnwrap(again.folders.first)
        XCTAssertTrue(again.isOpen(folder))
        try await read(again) { $0.files == 1 }
        again.remove(folder)
        XCTAssertTrue(again.folders.isEmpty)
        try await read(again) { $0.files == 0 }
    }

    /// Waits until the documents are as they should be.
    @MainActor
    private func read(_ documents: DocumentFolders, until done: (DocumentsStatus) -> Bool) async throws {
        for _ in 0..<200 {
            documents.look()
            if done(documents.status), documents.status.reading == nil {
                return
            }
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTFail("\(documents.status)")
    }

    @MainActor
    func testAToolYouAlwaysAllowDoesNotAsk() {
        let chat = ChatSession()
        let before = chat.alwaysAllowed
        defer { chat.alwaysAllowed = before }
        let detail = "Ask question from deepwiki\n\n{\"repoName\": \"emilk/egui\"}"
        XCTAssertFalse(ChatSession.allowed(ChatSession.toolQuestion, detail))
        chat.alwaysAllowed = [ChatSession.tool(of: detail)]
        XCTAssertEqual(chat.alwaysAllowed, ["Ask question from deepwiki"])
        XCTAssertTrue(ChatSession.allowed(ChatSession.toolQuestion, detail))
        XCTAssertFalse(ChatSession.allowed("Remember this about you?", detail))
        XCTAssertFalse(ChatSession.allowed(ChatSession.toolQuestion, "Read wiki from deepwiki"))
    }

    /// Review dates count the days where you are, in any calendar iOS shows.
    func testTodayIsTheDayWhereYouAre() throws {
        let now = try XCTUnwrap(ISO8601DateFormatter().date(from: "2027-01-15T02:00:00Z"))
        let chicago = try XCTUnwrap(TimeZone(identifier: "America/Chicago"))
        let tokyo = try XCTUnwrap(TimeZone(identifier: "Asia/Tokyo"))
        XCTAssertEqual(Day.today(now, in: chicago), Day(year: 2027, month: 1, day: 14))
        XCTAssertEqual(Day.today(now, in: tokyo), Day(year: 2027, month: 1, day: 15))
    }

    /// The file as Anvil writes it, with two cards you haven't seen.
    private func flashcardFolder() throws -> URL {
        let home = try folder()
        let file = """
            {"latest": 2, "decks": [{"name": "Japanese", "new_a_day": 10, "cards": [
              {"id": 1, "words": {"word": "駅", "reading": "えき", "meaning": "station",
                "example": "駅はどこですか。"}},
              {"id": 2, "words": {"word": "水", "reading": "みず", "meaning": "water", "example": ""}}
            ]}]}
            """
        try file.write(to: home.appendingPathComponent("flashcards.json"), atomically: true, encoding: .utf8)
        return home
    }

    @MainActor
    func testFlashcardsAreReviewedAndCorrected() throws {
        let home = try flashcardFolder()
        let shelf = FlashcardShelf(folder: home.path)
        shelf.refresh()
        XCTAssertEqual(shelf.today, 2)
        let first = try XCTUnwrap(shelf.toDo(in: "Japanese").first)
        XCTAssertEqual(first.words.word, "駅")
        XCTAssertEqual(first.waits.map(FlashcardShelf.wait), ["today", "1 day", "1 day", "3 days"])

        // One you didn't know comes round again, after the other.
        shelf.answer(first, .again)
        XCTAssertEqual(shelf.toDo(in: "Japanese").map(\.words.word), ["水", "駅"])
        shelf.answer(first, .good)
        XCTAssertEqual(shelf.today, 1)
        // A second tap changes nothing, and says so.
        shelf.answer(first, .easy)
        XCTAssertNotNil(shelf.problem)
        shelf.problem = nil

        var words = first.words
        words.meaning = "train station"
        XCTAssertNil(shelf.edit(first, to: words))
        words.meaning = " "
        XCTAssertNotNil(shelf.edit(first, to: words))
        // Another Anvil finds it all in the file.
        let again = FlashcardShelf(folder: home.path)
        let kept = try XCTUnwrap(again.cards(of: "Japanese").first)
        XCTAssertEqual(kept.words.meaning, "train station")
        XCTAssertEqual(kept.comesBack, 1)
        XCTAssertEqual([nil, 0, 1, 3].map(FlashcardShelf.when), ["New", "Today", "Tomorrow", "In 3 days"])

        shelf.setNew(0, in: "Japanese")
        XCTAssertEqual(shelf.today, 0)
        shelf.delete(kept)
        XCTAssertEqual(shelf.deck("Japanese")?.cards, 1)
        shelf.remove("Japanese")
        XCTAssertTrue(shelf.decks.isEmpty)
        XCTAssertNil(shelf.problem)
    }

    /// Your progress is worth more than a clean start.
    @MainActor
    func testADamagedFlashcardFileIsLeftAlone() throws {
        let home = try flashcardFolder()
        let file = home.appendingPathComponent("flashcards.json")
        try "{\"latest\": 2, \"decks\"".write(to: file, atomically: true, encoding: .utf8)
        let shelf = FlashcardShelf(folder: home.path)
        shelf.refresh()
        XCTAssertTrue(shelf.decks.isEmpty)
        XCTAssertEqual(shelf.unreadable?.contains("damaged"), true)
        shelf.remove("Japanese")
        XCTAssertNotNil(shelf.problem)
        XCTAssertEqual(try String(contentsOf: file, encoding: .utf8), "{\"latest\": 2, \"decks\"")
    }

    /// The screens lay themselves out, and Japanese has a Japanese font.
    @MainActor
    func testTheFlashcardScreensAreDrawn() throws {
        let shelf = FlashcardShelf(folder: try flashcardFolder().path)
        shelf.refresh()
        let card = try XCTUnwrap(shelf.cards(of: "Japanese").first)
        XCTAssertTrue(card.words.isJapanese)
        XCTAssertFalse(FlashcardWords(word: "agua", reading: "", meaning: "water", example: "").isJapanese)
        XCTAssertNotNil(UIFont(name: "HiraginoSans-W3", size: 17))
        XCTAssertNotNil(UIFont(name: "HiraginoSans-W6", size: 17))
        let screens: [AnyView] = [
            AnyView(FlashcardsView(shelf: shelf)),
            AnyView(NavigationStack { FlashcardDeckView(shelf: shelf, name: "Japanese") }),
            AnyView(NavigationStack { FlashcardReview(shelf: shelf, name: "Japanese") }),
            AnyView(EditFlashcard(shelf: shelf, card: card)),
        ]
        for screen in screens {
            let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 393, height: 852))
            window.rootViewController = UIHostingController(rootView: screen)
            window.isHidden = false
            window.layoutIfNeeded()
            RunLoop.main.run(until: .now + 0.2)
            XCTAssertEqual(window.rootViewController?.view.bounds.width, 393)
            window.isHidden = true
        }
        XCTAssertNil(shelf.problem)
    }

    /// A model file of yours comes into Anvil's models; anything else doesn't.
    func testAModelFileOfYoursIsCopiedIn() throws {
        let (from, models) = (try folder(), try folder())
        let file = from.appendingPathComponent("mine-Q4_K_M.gguf")
        try Data("GGUF".utf8).write(to: file)
        try Library.copy([file], into: models)
        XCTAssertTrue(FileManager.default.fileExists(atPath: models.appendingPathComponent(file.lastPathComponent).path))
        // Again: it's there already.
        try Library.copy([file], into: models)
        let notes = from.appendingPathComponent("notes.txt")
        try Data("hi".utf8).write(to: notes)
        XCTAssertThrowsError(try Library.copy([notes], into: models))
    }

    /// The model you used last is kept by where it is in the models folder,
    /// whose own path changes when the app is installed again.
    func testTheLastModelIsFoundAgainAfterAReinstall() throws {
        let models = try folder()
        let file = models.appendingPathComponent("ling-3.0-tiny-IQ4_XS.gguf")
        try Data("GGUF".utf8).write(to: file)
        XCTAssertEqual(Library.file(of: file.path, in: models), "ling-3.0-tiny-IQ4_XS.gguf")
        let big = models.appendingPathComponent("big")
        try FileManager.default.createDirectory(at: big, withIntermediateDirectories: true)
        let part = big.appendingPathComponent("part-00001-of-00002.gguf")
        try Data("GGUF".utf8).write(to: part)
        XCTAssertEqual(Library.file(of: part.path, in: models), "big/part-00001-of-00002.gguf")
        // Kept somewhere else: by its name.
        XCTAssertEqual(Library.file(of: "/elsewhere/old.gguf", in: models), "old.gguf")

        let settings = LoadSettings(context: 8192, cacheBits: 8)
        let last = LastModel(file: "big/part-00001-of-00002.gguf", name: "Big", settings: settings)
        let read = try JSONDecoder().decode(LastModel.self, from: JSONEncoder().encode(last))
        XCTAssertEqual(read, last)
        XCTAssertEqual(read.settings.context, 8192)
        XCTAssertEqual(read.settings.cacheBits, 8)
    }

    /// "Choose another model" is in Settings, which opens from the sidebar.
    /// The list of models has no sidebar, so it isn't pushed aside for one.
    @MainActor
    func testChoosingAnotherModelClosesTheSidebar() {
        let library = Library()
        library.sidebar = true
        library.unload()
        XCTAssertFalse(library.sidebar)

        let shown = { (there: Bool, open: Bool, dragged: CGFloat?) in
            RootView.shown(there: there, open: open, dragged: dragged, width: 300)
        }
        XCTAssertEqual(shown(true, true, nil), 300)
        XCTAssertEqual(shown(true, false, 120), 120)
        XCTAssertEqual(shown(false, true, nil), 0)
        XCTAssertEqual(shown(false, false, 120), 0)
    }

    /// A photo is kept smaller, as a JPEG file, and a chat keeps its name:
    /// what the model reads of it comes from that file.
    func testAPhotoIsKeptSmallAndItsChatNamesIt() throws {
        let big = UIGraphicsImageRenderer(size: CGSize(width: 3000, height: 2000)).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 3000, height: 2000))
        }
        let name = try XCTUnwrap(Photos.keep(big))
        defer { Photos.forget([name]) }
        let data = try XCTUnwrap(Photos.data(name))
        XCTAssertEqual(Array(data.prefix(3)), [0xFF, 0xD8, 0xFF])
        let kept = try XCTUnwrap(UIImage(data: data))
        XCTAssertEqual(max(kept.size.width * kept.scale, kept.size.height * kept.scale), Photos.side)

        var mine = ChatSession.Line(role: .user, text: "What is it?")
        mine.photos = [name]
        let chat = SavedChat(id: UUID(), title: "Photo", updated: Date(), lines: [mine])
        let back = try JSONDecoder().decode(SavedChat.self, from: JSONEncoder().encode(chat))
        XCTAssertEqual(back.lines[0].photos, [name])
        // Kept before there were photos: none.
        let old = Data(#"{"id":"\#(UUID().uuidString)","role":"user","text":"Hi"}"#.utf8)
        XCTAssertEqual(try JSONDecoder().decode(ChatSession.Line.self, from: old).photos, [])
        // The last model as it was kept before: no projector.
        let before = Data(#"{"file":"a.gguf","name":"A","context":4096,"cacheBits":8}"#.utf8)
        XCTAssertNil(try JSONDecoder().decode(LastModel.self, from: before).projector)
    }

    /// A model loaded without its projector can't see; asking it about a
    /// photo says why.
    func testAModelWithoutItsProjectorDoesNotSee() throws {
        XCTAssertThrowsError(
            try Model.loadSeeing(
                path: "/nowhere/model.gguf", settings: LoadSettings(context: 4096, cacheBits: 8),
                projector: "/nowhere/mmproj.gguf"
            )
        )
        let message = ChatMessage(role: .user, text: "Hi")
        XCTAssertEqual(message.pictures, [])
    }

    /// + always offers photos: when they can't be sent, it says what helps.
    func testWhyAPhotoCannotBeSent() {
        func why(
            sees: Bool = false, able: Bool = false, here: Bool = false, missing: UInt64? = nil, coming: Bool = false
        ) -> Unseen? {
            Unseen(sees: sees, able: able, here: here, missing: missing, coming: coming)
        }
        XCTAssertNil(why(sees: true, able: true, here: true))
        XCTAssertEqual(why(able: true, here: true), .mode)
        XCTAssertEqual(why(here: true), .reload)
        XCTAssertEqual(why(missing: 900), .download(900))
        XCTAssertEqual(why(missing: 900, coming: true), .downloading)
        XCTAssertEqual(why(), .model)
        XCTAssertTrue(Unseen.model.explained("Qwen3").hasPrefix("Qwen3 reads words only."))
    }

    func testAPhotoInFilesIsAPhoto() {
        for name in ["a.jpg", "a.HEIC", "a.png", "a.webp"] {
            XCTAssertTrue(ChatView.isPhoto(URL(fileURLWithPath: "/" + name)), name)
        }
        for name in ["a.svg", "a.pdf", "a.txt", "a.swift", "a"] {
            XCTAssertFalse(ChatView.isPhoto(URL(fileURLWithPath: "/" + name)), name)
        }
    }

    /// A file can go without words: the model is asked what it says.
    @MainActor
    func testAFileWithoutWordsIsAskedAbout() {
        let file = ChatSession.Attached(name: "note.txt", text: "3 pm")
        XCTAssertEqual(ChatSession.asked("When?", files: [file]), "When?")
        XCTAssertEqual(ChatSession.asked("", files: [file]), "What does the attached file say?")
        XCTAssertEqual(ChatSession.asked("", files: []), "")
    }

    /// What the keyboard hands back of a sent message is cleared; what you
    /// type next isn't.
    func testTextLeftInTheBoxAfterSendingIsCleared() {
        let sent = "Search the internet for the weather in Toronto"
        XCTAssertTrue(ChatView.leftOver(sent, after: sent))
        XCTAssertTrue(ChatView.leftOver("Toronto", after: sent))
        XCTAssertFalse(ChatView.leftOver("", after: sent))
        XCTAssertFalse(ChatView.leftOver("And Ottawa?", after: sent))
    }

    // MARK: Voice

    /// Without these words, iOS ends the app when it asks for the microphone.
    func testAnvilSaysWhyItListens() {
        for key in ["NSMicrophoneUsageDescription", "NSSpeechRecognitionUsageDescription"] {
            let said = Bundle.main.object(forInfoDictionaryKey: key) as? String
            XCTAssertFalse((said ?? "").isEmpty, key)
        }
    }

    func testWhatYouSayGoesOnAfterAPause() {
        var said = Transcript()
        said.take("write an e-mail", ended: false)
        // Better words for the same sound.
        said.take("Write an email to", ended: false)
        said.take("Write an email to Sam.", ended: true)
        XCTAssertEqual(said.text, "Write an email to Sam.")
        // After a pause, iOS starts afresh or goes on: both keep it all.
        said.take("Say I'm", ended: false)
        said.take("Say I'm late.", ended: true)
        said.take("", ended: false)
        XCTAssertEqual(said.text, "Write an email to Sam. Say I'm late.")
        said.take("Say I'm late. And sorry.", ended: true)
        XCTAssertEqual(said.text, "Write an email to Sam. Say I'm late. And sorry.")
        // A correction of the first words isn't a new start.
        var corrected = Transcript()
        corrected.take("eye scream", ended: false)
        corrected.take("Ice cream is", ended: false)
        XCTAssertEqual(corrected.text, "Ice cream is")
        XCTAssertEqual(Transcript.join("Dear Sam, ", "hello"), "Dear Sam, hello")
        XCTAssertEqual(Transcript.join("", "Hello"), "Hello")
    }

    func testAnAnswerIsReadWithoutItsMarks() {
        let text = "## Tea\n\nUse **black tea**, e.g. Assam. See [this page](https://tea.org/a) 🍵 or "
            + "https://www.example.com/x?y=1 now!\n\n1. Boil water. Wait.\n2. Pour\n- Enjoy\n\n"
            + "```sh\nbrew install tea\n```\n| Tea | Time |\n|---|---|\n| Green | 2 min |\n\n---\n> Dr. Lee said so."
        XCTAssertEqual(Spoken.passages(in: text, done: true), [
            "Tea", "Use black tea, e.g. Assam.", "See this page or example.com now!",
            "1. Boil water.", "Wait.", "2. Pour", "Enjoy", "The code is in the chat.",
            "Tea, Time", "Green, 2 min", "Dr. Lee said so.",
        ])
        XCTAssertEqual(Spoken.passages(in: "**Bold here. And** there.", done: true), ["Bold here.", "And there."])
        XCTAssertEqual(Spoken.sentences(in: "\u{4F60}\u{597D}\u{3002}\u{518D}\u{89C1}", whole: true).count, 2)
    }

    /// While an answer is written, each sentence is read once, in order, and
    /// none before it's whole.
    func testAnAnswerIsReadAsItIsWritten() {
        let text = "Sure. Here's a *plan* for 3.5 days:\n\n1. Pack. Then rest\n2. Go\n\n## Costs\nAbout $20, or less."
            + "\n\n| a | b |\n|---|---|\n| 1 | 2 |\n```py\nprint(1)\n```\nThat's all"
        var spoken: [String] = []
        for end in text.indices {
            let now = Spoken.passages(in: String(text[..<end]), done: false)
            XCTAssertTrue(now.starts(with: spoken), "\(spoken) then \(now)")
            spoken += Spoken.new(in: now, after: spoken)
        }
        XCTAssertFalse(spoken.contains { $0.contains("That's all") })
        let all = Spoken.passages(in: text, done: true)
        XCTAssertEqual(spoken + Spoken.new(in: all, after: spoken), all)
        // The finished answer lost its first sentence: nothing is said twice.
        XCTAssertEqual(Spoken.new(in: ["B.", "C."], after: ["A.", "B."]), ["C."])
    }

    func testAnAnswerIsReadInItsLanguageByTheBestVoice() {
        let yours = ["en-CA", "fr-CA"]
        XCTAssertEqual(Spoken.language(of: "Oui.", yours: yours), "en-CA")
        XCTAssertEqual(
            Spoken.language(of: "Bonjour, je voudrais savoir quand part le prochain train.", yours: yours), "fr-CA"
        )
        XCTAssertEqual(
            Spoken.language(of: "Ich möchte wissen, wann der nächste Zug nach Berlin fährt.", yours: yours), "de"
        )
        func voice(_ id: String, _ language: String, _ quality: Int) -> Spoken.Installed {
            Spoken.Installed(id: id, language: language, quality: quality)
        }
        let voices = [voice("us", "en-US", 1), voice("ca", "en-CA", 1), voice("fr", "fr-CA", 3)]
        XCTAssertEqual(Spoken.best(for: "en-CA", usual: "us", among: voices), "us")
        XCTAssertEqual(Spoken.best(for: "en-CA", usual: nil, among: voices), "ca")
        // One you downloaded is better than your country's usual one.
        XCTAssertEqual(
            Spoken.best(for: "en-CA", usual: "ca", among: voices + [voice("good", "en-GB", 2)]), "good"
        )
        XCTAssertNil(Spoken.best(for: "ja", usual: nil, among: voices))
    }

    /// Makes no sound, but fails at the words you name.
    private final class SilentMouth: Mouth, @unchecked Sendable {
        let fails: String?

        init(failingAt fails: String? = nil) {
            self.fails = fails
        }

        func say(_ text: String, in _: String, as _: String) async throws -> Data {
            if text == fails {
                throw NoRoom()
            }
            return Data()
        }

        func close() {}
    }

    /// A natural voice whose files are here, but empty.
    @MainActor
    private func natural(failingAt fails: String? = nil) throws -> NaturalVoice {
        let folder = try folder()
        for file in try naturalVoiceInfo().files {
            try Data().write(to: folder.appendingPathComponent(file.name))
        }
        let voice = NaturalVoice(folder: folder, mouth: SilentMouth(failingAt: fails))
        voice.chosen = "F1"
        return voice
    }

    @MainActor
    private func until(_ done: () -> Bool, line: UInt = #line) async {
        for _ in 0..<500 where !done() {
            try? await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(done(), "it took too long", line: line)
    }

    /// The natural voice says one sentence after another. At one it can't say,
    /// it hands that one and the rest to iOS's voice, and none twice.
    @MainActor
    func testTheNaturalVoiceHandsOverWhatItCannotSay() async throws {
        let sentences = ["One.", "Two.", "Three.", "Four.", "Five.", "Six."].map(AVSpeechUtterance.init(string:))
        for fails in [nil, "One.", "Four.", "Six."] {
            let voice = try natural(failingAt: fails)
            XCTAssertTrue(voice.here)
            var (said, left): ([ObjectIdentifier], [AVSpeechUtterance]) = ([], [])
            voice.said = { said.append($0) }
            voice.gaveUp = { left += $0 }
            for sentence in sentences {
                voice.say(sentence, in: "en-CA")
            }
            await until { said.count + left.count == sentences.count }
            XCTAssertEqual(said + left.map(ObjectIdentifier.init), sentences.map(ObjectIdentifier.init))
            XCTAssertEqual(left.first?.speechString, fails)
            XCTAssertEqual(voice.short, fails != nil)
        }
    }

    @MainActor
    func testTheNaturalVoiceStopsAtOnce() async throws {
        let voice = try natural()
        var said = 0
        voice.said = { _ in said += 1 }
        voice.say(AVSpeechUtterance(string: "One."), in: "en")
        voice.stop()
        voice.say(AVSpeechUtterance(string: "Two."), in: "en")
        await until { said > 0 }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(said, 1)
    }

    /// It speaks when it's here, you chose it, and it knows the language.
    @MainActor
    func testWhenTheNaturalVoiceSpeaks() throws {
        let kept = UserDefaults.standard.string(forKey: "voice.natural")
        defer { UserDefaults.standard.set(kept, forKey: "voice.natural") }
        let voice = try natural()
        XCTAssertTrue(voice.speaks("pt-BR"))
        XCTAssertFalse(voice.speaks("zh-CN"))
        voice.chosen = ""
        XCTAssertFalse(voice.speaks("pt-BR"), "you chose the iPhone's own")
        voice.chosen = "M3"
        voice.delete()
        XCTAssertFalse(voice.here)
        XCTAssertFalse(voice.speaks("pt-BR"))
    }

    /// Its files' downloads are its own; a model's aren't.
    @MainActor
    func testTheNaturalVoiceFollowsItsDownload() throws {
        let voice = try natural()
        let info = try naturalVoiceInfo()
        let name = try XCTUnwrap(info.files.first?.name)
        XCTAssertFalse(voice.heard(.progress("some-model.gguf", 5)))
        XCTAssertNil(voice.progress)
        XCTAssertTrue(voice.heard(.found(name, 5)))
        XCTAssertTrue(voice.heard(.progress(name, 7)))
        XCTAssertEqual(voice.inFlight, [name: 7])
        XCTAssertNotNil(voice.progress)
        XCTAssertTrue(voice.heard(.finished(name, nil)))
        XCTAssertNil(voice.progress)
        XCTAssertTrue(voice.here)
        XCTAssertNil(voice.problem)
    }

    /// The real voice, in this process: `ANVIL_TEST_VOICE` is the folder with
    /// its files.
    @MainActor
    func testTheNaturalVoiceMakesSound() async throws {
        guard let folder = ProcessInfo.processInfo.environment["ANVIL_TEST_VOICE"] else {
            throw XCTSkip("set ANVIL_TEST_VOICE to the folder with the natural voice")
        }
        let sound = try await Task.detached {
            // It leaves memory when it's quiet for a while, and comes back.
            _ = try NaturalSpeaker.load(folder: folder).say(text: "Hi.", language: "en", voice: "F1")
            let speaker = try NaturalSpeaker.load(folder: folder)
            XCTAssertThrowsError(try speaker.say(text: "Hi", language: "zh", voice: "F1"))
            XCTAssertTrue(try speaker.say(text: " \u{2026} ", language: "en", voice: "F1").isEmpty)
            return try speaker.say(text: "La réunion commence à trois heures.", language: "fr-CA", voice: "M1")
        }.value
        let player = try AVAudioPlayer(data: sound)
        XCTAssertGreaterThan(player.duration, 1)
        XCTAssertLessThan(player.duration, 6)
        // Not silence.
        XCTAssertTrue(sound.dropFirst(44).contains { $0 != 0 })
    }

    /// Hearing nothing isn't a failure to tell you of; Dictation being off is.
    func testHearingNothingIsNotAFailure() {
        guard case .finished = Microphone.news(of: NSError(domain: "kAFAssistantErrorDomain", code: 1110)) else {
            return XCTFail("no speech")
        }
        guard case .failed(let reason) = Microphone.news(of: NSError(domain: "kLSRErrorDomain", code: 201)) else {
            return XCTFail("dictation off")
        }
        XCTAssertTrue(reason.contains("Enable Dictation"))
    }

    /// Only the answer to a message you spoke is read by itself.
    @MainActor
    func testAnswersAreReadWhenYouChose() {
        let kept = UserDefaults.standard.string(forKey: "voice.aloud")
        defer { UserDefaults.standard.set(kept, forKey: "voice.aloud") }
        let voice = Voice()
        var question = ChatSession.Line(role: .user, text: "Hi")
        question.id = UUID()
        let old = ChatSession.Line(role: .assistant, text: "Before.")
        let answer = ChatSession.Line(role: .assistant, text: "")
        let now = { (line: ChatSession.Line) in Voice.Now(line, writing: true, grows: true) }

        voice.aloud = .spoken
        voice.sent(after: old.id)
        voice.follow(now(answer))
        XCTAssertNil(voice.reading, "you typed it")

        voice.aloud = .always
        voice.sent(after: old.id)
        voice.follow(now(old))
        voice.follow(now(question))
        XCTAssertNil(voice.reading, "that's the answer before")
        voice.follow(now(answer))
        XCTAssertEqual(voice.reading, answer.id)
        voice.stop()
        XCTAssertNil(voice.reading)
        voice.follow(now(answer))
        XCTAssertNil(voice.reading, "you stopped it")
    }

    /// A microphone without a sound: the test says what it hears.
    private final class Told: Hearing {
        let tell: @Sendable (Microphone.News) -> Void
        private(set) var finished = false
        private(set) var cancelled = false

        init(_ tell: @escaping @Sendable (Microphone.News) -> Void) {
            self.tell = tell
        }

        func finish() { finished = true }
        func cancel() { cancelled = true }
        func reconnect() throws {}
    }

    /// A conversation, with what the chat's screen does for it.
    @MainActor
    private final class Conversation {
        let voice = Voice()
        var draft = ""
        var sent: [String] = []
        var microphones: [Told] = []
        var utterances: [AVSpeechUtterance] = []

        init() {
            voice.permission = { nil }
            voice.switchOn = { [unowned self] _, tell in
                let told = Told(tell)
                self.microphones.append(told)
                return told
            }
            voice.speak = { [unowned self] in self.utterances.append($0) }
        }

        func start() async {
            let box = Binding<String>(
                get: { MainActor.assumeIsolated { self.draft } },
                set: { text in MainActor.assumeIsolated { self.draft = text } }
            )
            voice.converse(into: box) { [unowned self] in
                self.sent.append(self.draft)
                self.voice.sent(after: nil)
                self.draft = ""
            }
            await listening(1)
        }

        /// Waits until it listens for the `times`th time.
        func listening(_ times: Int) async {
            await until { self.microphones.count == times && self.voice.listening == .on }
        }

        func until(_ done: () -> Bool, line: UInt = #line) async {
            for _ in 0..<500 where !done() {
                try? await Task.sleep(for: .milliseconds(10))
            }
            XCTAssertTrue(done(), "it took too long", line: line)
        }

        /// You say this, and iOS says that was all.
        func say(_ words: String) {
            microphones.last?.tell(.words(words, ended: true))
            microphones.last?.tell(.finished)
        }

        /// The answer so far.
        func answer(_ line: ChatSession.Line, writing: Bool, asks: Bool = false) {
            voice.follow(Voice.Now(line, writing: writing, grows: true, asks: asks))
        }

        /// All of it was heard.
        func heardAll() {
            for utterance in utterances {
                voice.said(ObjectIdentifier(utterance))
            }
        }
    }

    /// It sends what you said, reads the answer whatever you chose, and
    /// listens again.
    @MainActor
    func testAConversationGoesOnByItself() async {
        let kept = UserDefaults.standard.string(forKey: "voice.aloud")
        defer { UserDefaults.standard.set(kept, forKey: "voice.aloud") }
        let talk = Conversation()
        talk.voice.aloud = .never
        await talk.start()
        XCTAssertEqual(talk.voice.turn, .yours)
        XCTAssertTrue(UIApplication.shared.isIdleTimerDisabled, "a locked phone stops it")
        talk.say("How are you?")
        await talk.until { talk.sent == ["How are you?"] }
        XCTAssertEqual(talk.voice.turn, .working)

        var line = ChatSession.Line(role: .assistant, text: "")
        talk.answer(line, writing: true)
        XCTAssertEqual(talk.voice.turn, .working, "nothing to say yet")
        line.text = "Fine, thanks. And"
        talk.answer(line, writing: true)
        XCTAssertEqual(talk.voice.turn, .speaking)
        talk.heardAll()
        XCTAssertEqual(talk.voice.turn, .working, "it's still writing")
        line.text = "Fine, thanks. And you?"
        talk.answer(line, writing: false)
        XCTAssertEqual(talk.utterances.map(\.speechString), ["Fine, thanks.", "And you?"])
        XCTAssertEqual(talk.microphones.count, 1, "it doesn't listen while it speaks")
        talk.heardAll()
        await talk.listening(2)
        XCTAssertEqual(talk.voice.turn, .yours)

        // iOS gave up before you did: it listens on.
        talk.microphones.last?.tell(.finished)
        await talk.listening(3)
        XCTAssertEqual(talk.sent.count, 1)

        // Cut short, it's your turn.
        talk.say("Tell me a story.")
        await talk.until { talk.sent.count == 2 }
        let story = ChatSession.Line(role: .assistant, text: "Once upon a time. There was")
        talk.answer(story, writing: true)
        XCTAssertEqual(talk.voice.turn, .speaking)
        talk.voice.interrupt()
        XCTAssertEqual(talk.voice.turn, .working, "it's still stopping")
        talk.answer(story, writing: false)
        await talk.listening(4)

        // Goodbye isn't a message.
        talk.say("Goodbye, Anvil.")
        await talk.until { !talk.voice.conversing }
        XCTAssertEqual(talk.sent.count, 2)
        XCTAssertEqual(talk.draft, "")
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled)
    }

    /// What it asks takes a tap: it says so once, and goes on after.
    @MainActor
    func testAConversationSaysWhenItNeedsYou() async {
        let talk = Conversation()
        await talk.start()
        talk.say("Remember I like tea.")
        await talk.until { talk.sent.count == 1 }
        var line = ChatSession.Line(role: .assistant, text: "")
        talk.answer(line, writing: true, asks: true)
        XCTAssertEqual(talk.voice.turn, .needsYou)
        XCTAssertFalse(UIApplication.shared.isIdleTimerDisabled, "it may wait long")
        line.thinking = "Hm"
        talk.answer(line, writing: true, asks: true)
        XCTAssertEqual(talk.utterances.map(\.speechString), ["I need you at the screen."])
        line.text = "Noted."
        talk.answer(line, writing: false)
        XCTAssertEqual(talk.voice.turn, .speaking)
        talk.heardAll()
        await talk.listening(2)
        talk.voice.stop()
    }

    /// In your computer's chat an answer is read once it's done. If it asks
    /// for another mode, the answer that gives is read too.
    @MainActor
    func testAConversationWithYourComputer() async {
        func turn(_ text: String, _ outcome: String?) -> RemoteTurn {
            RemoteTurn(you: "Fix it.", attached: [], text: text, thinking: "", steps: [], outcome: outcome, note: nil)
        }
        let talk = Conversation()
        func follow(_ turns: [RemoteTurn], writing: Bool, asks: Bool = false) {
            let line = ComputerSession.lines(turns, chat: 7).last
            talk.voice.follow(Voice.Now(line, writing: writing, grows: false, asks: asks))
        }
        await talk.start()
        talk.say("Fix it.")
        await talk.until { talk.sent.count == 1 }
        follow([], writing: true)
        XCTAssertEqual(talk.voice.turn, .working, "it's on its way there")
        follow([turn("I would. Then", nil)], writing: true)
        XCTAssertTrue(talk.utterances.isEmpty, "its text may still be replaced")
        let first = turn("I would fix it.", "done")
        follow([first], writing: false, asks: true)
        XCTAssertEqual(talk.voice.turn, .speaking)
        talk.heardAll()
        XCTAssertEqual(talk.voice.turn, .needsYou)

        // You chose Agent: your message goes again.
        talk.voice.sent(after: ComputerSession.lines([first], chat: 7).last?.id)
        follow([first], writing: false)
        XCTAssertEqual(talk.voice.turn, .working)
        follow([first, turn("", nil)], writing: true)
        follow([first, turn("Fixed.", "done")], writing: false)
        XCTAssertEqual(
            talk.utterances.map(\.speechString), ["I would fix it.", "I need you at the screen.", "Fixed."]
        )
        XCTAssertEqual(talk.microphones.count, 1)
        talk.heardAll()
        await talk.listening(2)

        // Cut short before the computer has it: it has to stop first.
        talk.say("Now test it.")
        await talk.until { talk.sent.count == 2 }
        follow([], writing: true)
        talk.voice.interrupt()
        XCTAssertEqual(talk.voice.turn, .working)
        talk.voice.stop()
    }

    /// Typing ends it, and so does an answer that failed, or no microphone.
    @MainActor
    func testWhatEndsAConversation() async {
        let typed = Conversation()
        await typed.start()
        typed.voice.edited("")
        XCTAssertTrue(typed.voice.conversing)
        typed.voice.edited("H")
        XCTAssertFalse(typed.voice.conversing)
        XCTAssertEqual(typed.microphones.last?.cancelled, true)

        let failed = Conversation()
        await failed.start()
        failed.say("Hello")
        await failed.until { failed.sent.count == 1 }
        var line = ChatSession.Line(role: .assistant, text: "")
        line.outcome = "failed"
        failed.answer(line, writing: false)
        XCTAssertFalse(failed.voice.conversing)

        let deaf = Conversation()
        deaf.voice.permission = { Voice.Problem(text: "No.", permission: true) }
        deaf.voice.converse(into: .constant("")) {}
        await deaf.until { deaf.voice.problem != nil }
        XCTAssertFalse(deaf.voice.conversing)
        XCTAssertTrue(deaf.microphones.isEmpty)
    }

    @MainActor
    func testWhenYourTurnIsOver() {
        XCTAssertLessThan(Voice.pause(after: "How are you?"), Voice.pause(after: "How are you"))
        for unfinished in ["I want tea and", "Well, um.", "First,", "Let me see...", "So\u{2026}"] {
            XCTAssertGreaterThan(Voice.pause(after: unfinished), .seconds(3), unfinished)
        }
        for goodbye in ["Stop.", "Goodbye, Anvil!", "bye bye"] {
            XCTAssertTrue(Voice.isGoodbye(goodbye), goodbye)
        }
        for message in ["Stop the music", "Anvil", "", "How do I say goodbye?"] {
            XCTAssertFalse(Voice.isGoodbye(message), message)
        }
    }

    /// The thinking slider names its stops as the desktop does.
    func testThinkingLevelsAreNamedAsOnAComputer() {
        XCTAssertEqual(["off", "low", "xhigh", "max"].map(ThinkingSlider.title), ["Off", "Low", "Extra high", "Max"])
        XCTAssertEqual(ThinkingSlider.alignment(0, of: 3), .leading)
        XCTAssertEqual(ThinkingSlider.alignment(2, of: 3), .trailing)
    }

    /// Ask and Agent have a folder to work in before you open a project.
    func testThereIsAlwaysAScratchFolder() throws {
        let scratch = try Project.scratch()
        XCTAssertEqual(scratch.own, "Scratch")
        XCTAssertNotNil(scratch.open())
        // Again: the same folder, still there.
        XCTAssertEqual(try Project.scratch().open(), scratch.open())
    }

    /// A repository's address names its folder, beside the projects there are.
    func testARepositoryFromGitHubGetsAFolderOfItsOwn() throws {
        XCTAssertEqual(try githubName(address: "https://github.com/nreshel/anvil.git"), "anvil")
        XCTAssertThrowsError(try githubName(address: "anvil")) { error in
            XCTAssertFalse(message(error).isEmpty)
        }
        let projects = try folder()
        XCTAssertEqual(GitHubOpenView.freeName("anvil", in: projects), "anvil")
        try FileManager.default.createDirectory(
            at: projects.appendingPathComponent("anvil"), withIntermediateDirectories: true
        )
        XCTAssertEqual(GitHubOpenView.freeName("anvil", in: projects), "anvil 2")
        // A folder that isn't from GitHub has nothing to send.
        XCTAssertNil(githubOrigin(folder: projects.path))
        XCTAssertTrue(githubBranchFor(title: "Fix the typo").hasPrefix("anvil/"))
    }

    /// Review undoes one part of a change and keeps the rest.
    func testAChangeIsUndonePartByPart() {
        let before = (1...20).map { "line \($0)\n" }.joined()
        let after = before.replacingOccurrences(of: "line 2\n", with: "line two\n")
            .replacingOccurrences(of: "line 18\n", with: "")
        let hunks = diff(before: before, after: after)
        XCTAssertEqual(hunks.count, 2)
        XCTAssertTrue(hunks[0].lines.contains { $0.kind == .added && $0.text == "line two" })
        XCTAssertEqual(
            merge(before: before, after: after, kept: [false, true]),
            before.replacingOccurrences(of: "line 18\n", with: "")
        )
        XCTAssertEqual(merge(before: before, after: after, kept: [false, false]), before)
    }

    /// A project of Anvil's own is a folder in Documents, found again by name.
    func testANewProjectIsAFolder() throws {
        let name = "Test \(UUID().uuidString)"
        let project = try Project.new(named: name)
        let url = try XCTUnwrap(project.open())
        defer { try? FileManager.default.removeItem(at: url) }
        XCTAssertTrue(FilesView.isFolder(url))
        XCTAssertEqual(url.lastPathComponent, name)
        XCTAssertThrowsError(try Project.new(named: name))
        XCTAssertThrowsError(try Project.new(named: " "))
        let back = try JSONDecoder().decode(Project.self, from: JSONEncoder().encode(project))
        XCTAssertEqual(back.open(), url)
    }

    /// A file is kept only when its size and checksum are right. With an
    /// ordinary session: the simulator gives tests no background downloads
    /// ("remote session is unavailable").
    func testADownloadIsKeptOnlyWhenWhole() async throws {
        let folder = try folder()
        let url = try XCTUnwrap(URL(string: listUrl()))
        let (data, _) = try await URLSession.shared.data(from: url)
        let sha256 = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        let whole = ModelFile(
            name: "whole.json", url: url.absoluteString, bytes: UInt64(data.count), sha256: sha256
        )
        let damaged = ModelFile(
            name: "damaged.json", url: url.absoluteString, bytes: UInt64(data.count),
            sha256: String(repeating: "0", count: 64)
        )

        final class Ends: @unchecked Sendable {
            let lock = NSLock()
            var ends: [String: Error?] = [:]
        }
        let ends = Ends()
        let ended = expectation(description: "Both downloads end")
        ended.expectedFulfillmentCount = 2
        let downloader = Downloader(identifier: nil, folder: folder)
        downloader.listen { event in
            if case .finished(let name, let failure) = event {
                ends.lock.withLock { ends.ends[name] = failure }
                ended.fulfill()
            }
        }
        downloader.download(whole)
        downloader.download(damaged)
        await fulfillment(of: [ended], timeout: 180)

        let heard = ends.lock.withLock { ends.ends }
        XCTAssertNil(try XCTUnwrap(heard["whole.json"]))
        guard case .damaged? = try XCTUnwrap(heard["damaged.json"]) as? Downloader.Failure else {
            return XCTFail("Not refused as damaged: \(String(describing: heard["damaged.json"]))")
        }
        XCTAssertEqual(try Data(contentsOf: folder.appendingPathComponent("whole.json")), data)
        for left in ["damaged.json", "damaged.json.checking", "whole.json.checking"] {
            XCTAssertFalse(FileManager.default.fileExists(atPath: folder.appendingPathComponent(left).path), left)
        }
    }

    /// Before you use a model, it answers a simple question, as setup has it
    /// do on a computer. SmolLM2 135M is too small for the list, so it may
    /// pass or fail: either way it finishes, and a check you stop says so.
    func testAModelIsCheckedBeforeYouUseIt() throws {
        guard let path = ProcessInfo.processInfo.environment["ANVIL_TEST_MODEL"] else {
            throw XCTSkip("Set ANVIL_TEST_MODEL to a small GGUF model")
        }
        let model = try Model.load(path: path, settings: LoadSettings(context: 2048, cacheBits: 8))
        let stopped = Stop()
        stopped.stop()
        let engine = Device.engine
        XCTAssertEqual(
            try model.check(purpose: .chat, instructions: "You are a helpful assistant.", engine: engine, stop: stopped),
            .stopped
        )
        let checked = try model.check(
            purpose: .chat, instructions: "You are a helpful assistant.", engine: engine, stop: Stop()
        )
        XCTAssertNotEqual(checked, .stopped)
        print("The check on the simulator: \(checked)")
    }

    /// With a real model: CI downloads SmolLM2 135M and passes its path as
    /// TEST_RUNNER_ANVIL_TEST_MODEL.
    func testAModelReplies() throws {
        guard let path = ProcessInfo.processInfo.environment["ANVIL_TEST_MODEL"] else {
            throw XCTSkip("Set ANVIL_TEST_MODEL to a small GGUF model")
        }
        let model = try Model.load(path: path, settings: LoadSettings(context: 2048, cacheBits: 8))
        XCTAssertEqual(model.details().context, 2048)
        final class Heard: ReplyListener, @unchecked Sendable {
            var said = ""
            func text(piece: String) { said += piece }
            func thinking(piece: String) {}
            func card(index: UInt32, card: Card) {}
            func ask(question: String, detail: String) -> Bool { false }
        }
        let heard = Heard()
        let reply = try model.reply(
            conversation: [ChatMessage(role: .user, text: "What is the capital of France?")],
            options: ReplyOptions(
                maxTokens: 32, temperature: 0, thinking: nil, web: nil, memory: nil, attachments: []
            ),
            listener: heard,
            stop: Stop()
        )
        XCTAssertFalse(reply.text.isEmpty)
        XCTAssertEqual(heard.said, reply.text)
        print("Reply on the simulator: \(reply.text)")
        print("\(reply.promptTokens ?? 0) tokens read, the first token after "
            + "\(reply.secondsToFirstToken ?? 0) s, \(reply.tokensPerSecond ?? 0) tokens/s")

        // As the app asks: the everyday assistant, with what it knows about
        // you and a file you attached.
        let home = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        try setMemoryText(folder: home.path, text: "- Lives in Delft.\n")
        XCTAssertEqual(memoryText(folder: home.path), "- Lives in Delft.\n")
        let assisted = Heard()
        let answer = try model.reply(
            conversation: [
                ChatMessage(role: .system, text: "Answer briefly."),
                ChatMessage(role: .user, text: "What does my note say?"),
            ],
            options: ReplyOptions(
                maxTokens: 48, temperature: 0, thinking: nil, web: nil, memory: home.path,
                attachments: [Attachment(name: "note.txt", text: "The meeting is at 3 pm.")]
            ),
            listener: assisted,
            stop: Stop()
        )
        XCTAssertFalse(answer.text.isEmpty)
        XCTAssertEqual(assisted.said, answer.text)
        print("The assistant on the simulator: \(answer.text)")

        // Ask, as Developer mode does: it reads the project and changes nothing.
        // A 135M model takes different steps each time, and may read until the
        // conversation outgrows the 2048-token context: old results are then
        // left out, and it still ends with what it found, not an error.
        let project = try folder()
        let code = "def greet(name):\n    return 'Hello ' + name\n"
        try code.write(to: project.appendingPathComponent("greet.py"), atomically: true, encoding: .utf8)
        final class Steps: WorkListener, @unchecked Sendable {
            var steps: [String] = []
            func text(piece: String) {}
            func thinking(piece: String) {}
            func card(index: UInt32, card: Card) {
                let said = "\(card.verb) \(card.rest)"
                if Int(index) < steps.count {
                    steps[Int(index)] = said
                } else {
                    steps.append(said)
                }
            }
            func ask(question: String, detail: String) -> Bool { false }
            func answer(question: String) -> String { "" }
        }
        let steps = Steps()
        let work = try model.work(
            folder: project.path, task: "What does greet.py say?", conversation: [],
            options: WorkOptions(thinking: nil, web: nil, edits: false, attachments: []),
            listener: steps, stop: Stop()
        )
        print("Ask on the simulator: \(work.finish) \(steps.steps) \(work.summary)")
        XCTAssertNotEqual(work.finish, .stopped)
        XCTAssertFalse(work.summary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        XCTAssertTrue(work.changes.isEmpty)
        XCTAssertEqual(try String(contentsOf: project.appendingPathComponent("greet.py"), encoding: .utf8), code)
    }
}
