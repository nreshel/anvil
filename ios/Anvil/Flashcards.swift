import SwiftUI

extension Day {
    /// Today where you are: the review dates count these. The Gregorian
    /// calendar's day, whichever calendar iOS shows.
    static func today(_ now: Date = .now, in zone: TimeZone = .autoupdatingCurrent) -> Day {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        let parts = calendar.dateComponents([.year, .month, .day], from: now)
        return Day(
            year: Int16(clamping: parts.year ?? 1970),
            month: Int8(clamping: parts.month ?? 1),
            day: Int8(clamping: parts.day ?? 1)
        )
    }
}

extension FlashcardWords {
    /// Kana somewhere on it: it's Japanese. Kanji alone could be Chinese.
    var isJapanese: Bool {
        [word, reading, example].contains { text in
            text.unicodeScalars.contains { (0x3041...0x30FF).contains($0.value) }
        }
    }

    /// For what's written in the card's own language. Japanese in Hiragino:
    /// left to itself, iOS may draw a kanji the way it's written in Chinese.
    func font(_ size: CGFloat, semibold: Bool = false) -> Font {
        guard isJapanese else {
            return .inter(size, semibold: semibold)
        }
        return .custom(semibold ? "HiraginoSans-W6" : "HiraginoSans-W3", size: size, relativeTo: .body)
    }
}

/// Your decks, as they are in the file. The model adds cards in a chat, so
/// they're read again whenever they're shown.
@Observable
@MainActor
final class FlashcardShelf {
    private(set) var decks: [FlashcardDeck] = []
    /// Why the file can't be read, if so. It's left as it is then.
    private(set) var unreadable: String?
    /// Why the last thing didn't work.
    var problem: String?
    @ObservationIgnored let folder: String

    init(folder: String = Folders.anvil.path) {
        self.folder = folder
    }

    /// How many cards there are to do today, in all decks.
    var today: Int {
        decks.reduce(0) { $0 + Int($1.today) }
    }

    func refresh() {
        do {
            decks = try flashcardDecks(folder: folder, today: .today())
            unreadable = nil
        } catch {
            decks = []
            unreadable = message(error)
        }
    }

    func deck(_ name: String) -> FlashcardDeck? {
        decks.first { $0.name == name }
    }

    func cards(of deck: String) -> [Flashcard] {
        attempt { try flashcards(folder: folder, deck: deck, today: .today()) } ?? []
    }

    func toDo(in deck: String) -> [Flashcard] {
        attempt { try flashcardsToDo(folder: folder, deck: deck, today: .today()) } ?? []
    }

    func answer(_ card: Flashcard, _ grade: FlashcardGrade) {
        _ = attempt { try answerFlashcard(folder: folder, id: card.id, grade: grade, today: .today()) }
        refresh()
    }

    /// Nil once it's kept; otherwise why not.
    func edit(_ card: Flashcard, to words: FlashcardWords) -> String? {
        do {
            try editFlashcard(folder: folder, id: card.id, words: words)
            return nil
        } catch {
            return message(error)
        }
    }

    func delete(_ card: Flashcard) {
        _ = attempt { try deleteFlashcard(folder: folder, id: card.id) }
        refresh()
    }

    func setNew(_ count: UInt32, in deck: String) {
        _ = attempt { try setNewFlashcards(folder: folder, deck: deck, newADay: count) }
        refresh()
    }

    func remove(_ deck: String) {
        _ = attempt { try removeFlashcardDeck(folder: folder, deck: deck) }
        refresh()
    }

    private func attempt<T>(_ act: () throws -> T) -> T? {
        do {
            return try act()
        } catch {
            problem = message(error)
            return nil
        }
    }

    /// How long until a card is back after an answer: "today", "3 days".
    nonisolated static func wait(_ days: UInt32) -> String {
        switch days {
        case 0: "today"
        case 1: "1 day"
        default: "\(days) days"
        }
    }

    /// When a card comes back, as its row says it.
    nonisolated static func when(_ days: Int32?) -> String {
        switch days {
        case nil: "New"
        case let days? where days <= 0: "Today"
        case 1?: "Tomorrow"
        case let days?: "In \(days) days"
        }
    }

    nonisolated static func count(_ cards: Int) -> String {
        cards == 1 ? "1 card" : "\(cards) cards"
    }
}

/// Your decks, each with what there is to do today.
struct FlashcardsView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    let shelf: FlashcardShelf

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text("Flashcards").font(.inter(28, semibold: true))
                    if let unreadable = shelf.unreadable {
                        Label(unreadable, systemImage: "exclamationmark.triangle")
                            .font(.inter(14))
                            .foregroundStyle(Anvil.warn)
                    } else if shelf.decks.isEmpty {
                        empty
                    }
                    ForEach(shelf.decks, id: \.name) { deck in
                        NavigationLink(value: deck.name) { row(deck) }
                            .buttonStyle(.plain)
                    }
                }
                .padding(16)
            }
            .background(Anvil.bg)
            .foregroundStyle(Anvil.text)
            .navigationBarTitleDisplayMode(.inline)
            .navigationDestination(for: String.self) { FlashcardDeckView(shelf: shelf, name: $0) }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .tint(Anvil.accent)
        .alert("That didn't work", isPresented: Binding(
            get: { shelf.problem != nil },
            set: { if !$0 { shelf.problem = nil } }
        )) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(shelf.problem ?? "")
        }
        .task { shelf.refresh() }
        // Another day may have begun since.
        .onChange(of: phase) {
            if phase == .active {
                shelf.refresh()
            }
        }
    }

    private var empty: some View {
        VStack(spacing: 10) {
            Image(systemName: "rectangle.on.rectangle.angled")
                .font(.system(size: 28))
                .foregroundStyle(Anvil.accent)
            Text("No flashcards yet").font(.inter(17, semibold: true))
            Text("Ask for some in a chat, like “Make 5 flashcards with Japanese food words”. You see "
                + "them before they're saved.")
                .font(.inter(14))
                .foregroundStyle(Anvil.text2)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .card(padding: 20, radius: 10)
    }

    private func row(_ deck: FlashcardDeck) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 4) {
                Text(deck.name).font(.inter(17, semibold: true))
                Text(FlashcardShelf.count(Int(deck.cards)) + (deck.unseen > 0 ? ", \(deck.unseen) new" : ""))
                    .font(.inter(13))
                    .foregroundStyle(Anvil.text3)
            }
            Spacer()
            Text(deck.today == 0 ? "Done for today" : "\(deck.today) to do")
                .font(.inter(14, semibold: deck.today > 0))
                .foregroundStyle(deck.today == 0 ? Anvil.text3 : Anvil.accent)
            Image(systemName: "chevron.right")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(Anvil.text3)
        }
        .contentShape(Rectangle())
        .card(padding: 14, radius: 10)
        .accessibilityElement(children: .combine)
    }
}

/// One deck: review it, look through its cards, correct or delete them.
struct FlashcardDeckView: View {
    @Environment(\.dismiss) private var dismiss
    let shelf: FlashcardShelf
    let name: String
    @State private var cards: [Flashcard] = []
    @State private var editing: Flashcard?
    @State private var removing = false

    private var deck: FlashcardDeck? { shelf.deck(name) }

    var body: some View {
        List {
            Section {
                if let deck, deck.today > 0 {
                    NavigationLink("Review \(FlashcardShelf.count(Int(deck.today)))") {
                        FlashcardReview(shelf: shelf, name: name)
                    }
                    .font(.inter(16, semibold: true))
                    .foregroundStyle(Anvil.accent)
                } else {
                    Text("Done for today").foregroundStyle(Anvil.text2)
                }
                Stepper(value: newADay, in: 0...50, step: 5) {
                    LabeledContent("New cards a day", value: "\(newADay.wrappedValue)")
                }
            }
            .listRowBackground(Anvil.surface)
            Section {
                ForEach(cards, id: \.id) { card in
                    Button { editing = card } label: { row(card) }
                        .swipeActions {
                            Button("Delete", role: .destructive) {
                                shelf.delete(card)
                                read()
                            }
                        }
                }
            } header: {
                SectionLabel(text: "Cards")
            } footer: {
                Text("Tap a card to correct it: how far you are with it stays.").font(.inter(13))
            }
            .listRowBackground(Anvil.surface)
            Section {
                Button("Delete this deck", role: .destructive) { removing = true }
            }
            .listRowBackground(Anvil.surface)
        }
        .anvilForm()
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: read)
        .sheet(item: $editing, onDismiss: read) { card in
            EditFlashcard(shelf: shelf, card: card)
        }
        .confirmationDialog("Delete \(name)?", isPresented: $removing, titleVisibility: .visible) {
            Button("Delete \(FlashcardShelf.count(cards.count))", role: .destructive) {
                shelf.remove(name)
                dismiss()
            }
        } message: {
            Text("Its cards and how far you are with them go for good.")
        }
    }

    private var newADay: Binding<Int> {
        Binding(
            get: { Int(deck?.newADay ?? 0) },
            set: { shelf.setNew(UInt32($0), in: name) }
        )
    }

    private func read() {
        shelf.refresh()
        if deck != nil {
            cards = shelf.cards(of: name)
        }
    }

    private func row(_ card: Flashcard) -> some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 3) {
                Text(card.words.word).font(card.words.font(17)).foregroundStyle(Anvil.text)
                Text(card.words.meaning).font(.inter(14)).foregroundStyle(Anvil.text2)
            }
            Spacer()
            Text(FlashcardShelf.when(card.comesBack)).font(.inter(13)).foregroundStyle(Anvil.text3)
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint("Corrects the card")
    }
}

extension Flashcard: Identifiable {}

/// Today's cards, one after the other: the word, then what it means, then
/// how well you knew it. Anvil works out when each comes back.
struct FlashcardReview: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    /// The reading over the word, before you turn the card.
    @AppStorage("flashcards.reading") private var showsReading = false
    let shelf: FlashcardShelf
    let name: String
    @State private var cards: [Flashcard] = []
    @State private var turned = false
    @State private var read = false

    var body: some View {
        VStack(spacing: 16) {
            if let card = cards.first {
                HStack {
                    Text("\(cards.count) left").font(.inter(14)).foregroundStyle(Anvil.text3)
                    Spacer()
                    Toggle("Reading", isOn: $showsReading)
                        .font(.inter(14))
                        .foregroundStyle(Anvil.text2)
                        .tint(Anvil.accentFill)
                        .fixedSize()
                }
                face(card)
                if turned {
                    grades(card)
                } else {
                    Button { turned = true } label: {
                        Text("Show the answer").frame(maxWidth: .infinity)
                    }
                    .buttonStyle(PrimaryButton())
                }
            } else if read {
                done
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Anvil.bg)
        .foregroundStyle(Anvil.text)
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .onAppear(perform: next)
        .onChange(of: phase) {
            // The card you're looking at stays, unless the day has changed.
            if phase == .active, shelf.toDo(in: name) != cards {
                next()
            }
        }
    }

    private func next() {
        cards = shelf.toDo(in: name)
        turned = false
        read = true
    }

    private func face(_ card: Flashcard) -> some View {
        let words = card.words
        return ScrollView {
            VStack(spacing: 14) {
                if !words.reading.isEmpty, words.reading != words.word {
                    // Its place is kept, so the word doesn't move.
                    let shown = showsReading || turned
                    Text(words.reading)
                        .font(words.font(20))
                        .foregroundStyle(Anvil.text2)
                        .opacity(shown ? 1 : 0)
                        .accessibilityHidden(!shown)
                }
                Text(words.word).font(words.font(40, semibold: true))
                if turned {
                    Rectangle().fill(Anvil.border).frame(height: 1).padding(.vertical, 6)
                    Text(words.meaning).font(.inter(20))
                    if !words.example.isEmpty {
                        Text(words.example).font(words.font(17)).foregroundStyle(Anvil.text2)
                    }
                }
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 40)
        }
        .card(padding: 16, radius: 12)
        .contentShape(Rectangle())
        .onTapGesture { turned = true }
    }

    private func grades(_ card: Flashcard) -> some View {
        let all: [(FlashcardGrade, String)] = [(.again, "Again"), (.hard, "Hard"), (.good, "Good"), (.easy, "Easy")]
        return HStack(spacing: 8) {
            ForEach(Array(zip(all, card.waits).enumerated()), id: \.offset) { _, choice in
                let ((grade, title), days) = choice
                Button {
                    shelf.answer(card, grade)
                    next()
                } label: {
                    VStack(spacing: 2) {
                        Text(title).font(.inter(15, semibold: true))
                        Text(FlashcardShelf.wait(days)).font(.inter(12)).foregroundStyle(Anvil.text3)
                    }
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 10)
                    .foregroundStyle(Anvil.text)
                    .background(Anvil.raised, in: RoundedRectangle(cornerRadius: Anvil.radius))
                    .overlay(RoundedRectangle(cornerRadius: Anvil.radius).stroke(Anvil.borderStrong))
                }
                .buttonStyle(.plain)
                .accessibilityLabel("\(title), comes back: \(FlashcardShelf.wait(days))")
            }
        }
    }

    private var done: some View {
        VStack(spacing: 12) {
            Image(systemName: "checkmark.circle").font(.system(size: 36)).foregroundStyle(Anvil.good)
            Text("Done for today").font(.inter(20, semibold: true))
            Text("The next cards come when it's time for them.")
                .font(.inter(15))
                .foregroundStyle(Anvil.text2)
            Button("Back to the deck") { dismiss() }
                .buttonStyle(SecondaryButton())
        }
    }
}

/// Correcting a card: a small model gets a reading wrong now and then.
struct EditFlashcard: View {
    @Environment(\.dismiss) private var dismiss
    let shelf: FlashcardShelf
    let card: Flashcard
    @State private var words: FlashcardWords
    @State private var problem: String?

    init(shelf: FlashcardShelf, card: Flashcard) {
        self.shelf = shelf
        self.card = card
        _words = State(initialValue: card.words)
    }

    var body: some View {
        NavigationStack {
            Form {
                field("Word", text: $words.word)
                field("Reading", text: $words.reading)
                field("Meaning", text: $words.meaning)
                field("Example", text: $words.example)
                if let problem {
                    Text(problem).font(.inter(14)).foregroundStyle(Anvil.bad)
                        .listRowBackground(Anvil.surface)
                }
            }
            .anvilForm()
            .navigationTitle("Correct the card")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        problem = shelf.edit(card, to: words)
                        if problem == nil {
                            dismiss()
                        }
                    }
                }
            }
        }
        .tint(Anvil.accent)
    }

    private func field(_ title: String, text: Binding<String>) -> some View {
        Section(title) {
            TextField(title, text: text, axis: .vertical)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
        }
        .listRowBackground(Anvil.surface)
    }
}
