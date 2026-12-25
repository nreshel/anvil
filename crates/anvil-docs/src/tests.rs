use super::*;

const LONG: Duration = Duration::from_secs(30);

struct Desk {
    home: tempfile::TempDir,
    notes: PathBuf,
    library: Library,
}

fn desk(files: &[(&str, &str)]) -> Desk {
    let home = tempfile::tempdir().unwrap();
    let notes = home.path().join("Notes");
    for (name, text) in files {
        let path = notes.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let library = Library::at(&home.path().join(".anvil"));
    library.set_folders(std::slice::from_ref(&notes));
    assert!(library.wait(LONG));
    Desk {
        home,
        notes,
        library,
    }
}

impl Desk {
    fn names(&self, query: &str) -> Vec<String> {
        let found = self.library.search(query).unwrap();
        found.into_iter().map(|found| found.name).collect()
    }

    /// As when Anvil looks again.
    fn again(&self) {
        self.library.update();
        assert!(self.library.wait(LONG));
    }
}

/// A PDF with these pages, as small as they get.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        String::new(),
    ];
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    );
    let mut kids = String::new();
    for text in pages {
        let page = objects.len() + 1;
        kids.push_str(&format!("{page} 0 R "));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            page + 1
        ));
        let draw = format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET");
        objects.push(format!(
            "<< /Length {} >>\nstream\n{draw}\nendstream",
            draw.len()
        ));
    }
    objects[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len());
    let mut file = "%PDF-1.4\n".to_string();
    let mut places = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        places.push(file.len());
        file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let start = file.len();
    file.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for place in places {
        file.push_str(&format!("{place:010} 00000 n \n"));
    }
    file.push_str(&format!(
        "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    ));
    file.into_bytes()
}

#[test]
fn a_question_finds_the_file_that_answers_it() {
    let desk = desk(&[
        (
            "car.md",
            "# Tyres\nWinter tyres go on in November, at Garage Jansen.\n",
        ),
        (
            "house/boiler.txt",
            "The boiler was serviced in March by Dana. Next service in 2027.",
        ),
        (
            "recipes.html",
            "<h1>Bread</h1><p>500 g flour and 300 ml water.</p>",
        ),
        ("photo.jpg", "tyres"),
        (".secret.txt", "tyres"),
        ("node_modules/readme.md", "tyres"),
    ]);
    assert_eq!(desk.library.status().files, 3);
    let found = desk
        .library
        .search("When do my winter tyres go on?")
        .unwrap();
    assert_eq!(
        (found[0].name.as_str(), found[0].heading.as_str()),
        ("car.md", "Tyres")
    );
    assert_eq!(found.len(), 1, "{found:?}");
    // Other forms of the word, other capitals, and words of its name.
    assert_eq!(desk.names("SERVICES"), ["house/boiler.txt"]);
    assert_eq!(desk.names("recipe"), ["recipes.html"]);
    // Nothing in a query is an operator.
    assert_eq!(desk.names("\"flour\" AND (NOT water*"), ["recipes.html"]);
    assert!(desk.names("zebra").is_empty());
    assert!(desk.names("?!").is_empty());
}

#[test]
fn only_messages_about_your_documents_bring_them_up() {
    let desk = desk(&[
        (
            "lease.md",
            "# Ending it\nThe tenant gives one month of notice, in writing.\n",
        ),
        (
            "trip.md",
            "Lisbon in May? Flights are 180 euros. Pack a passport.",
        ),
        ("car.md", "Winter tyres on in November. Pressure: 2.4 bar."),
        ("meeting.md", "The launch moves to 3 February."),
        ("post.md", "What the attached files say: do file them."),
        (
            "insurance.md",
            "# Cover\nBicycles are covered when stolen from a locked room.",
        ),
    ]);
    let about = |message: &str| {
        let (_, found) = desk.library.suggest(message).unwrap();
        found
            .into_iter()
            .map(|found| found.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(about("How much notice do I have to give?"), ["lease.md"]);
    let bike = "Is my bike insured if it gets stolen from the street?";
    assert_eq!(about(bike), ["insurance.md"]);
    let trip = "Do I have to do anything before the Lisbon trip?";
    assert_eq!(about(trip), ["trip.md"]);
    assert_eq!(about("when's the launch now?"), ["meeting.md"]);
    assert_eq!(about("What pressure do my tyres need?"), ["car.md"]);
    for other in [
        "What's the capital of Portugal?",
        "Write a birthday poem for a colleague who loves winter sports",
        "What should I cook tonight?",
        "Thanks!",
        "What can you do for me?",
        // What Anvil asks for a file you send without words.
        "What does the attached file say?",
        "What do the attached files say?",
    ] {
        assert!(about(other).is_empty(), "{other}: {:?}", about(other));
    }
    let (words, _) = desk
        .library
        .suggest("What pressure do my tyres need?")
        .unwrap();
    assert_eq!(words, "pressure tyres");
}

#[test]
fn changes_are_noticed() {
    let desk = desk(&[("a.md", "apples"), ("b.md", "pears")]);
    std::fs::write(desk.notes.join("a.md"), "now it says oranges").unwrap();
    std::fs::remove_file(desk.notes.join("b.md")).unwrap();
    std::fs::write(desk.notes.join("c.md"), "cherries").unwrap();
    desk.again();
    assert!(desk.names("apples").is_empty());
    assert!(desk.names("pears").is_empty());
    assert_eq!(desk.names("oranges"), ["a.md"]);
    assert_eq!(desk.names("cherries"), ["c.md"]);
}

#[test]
fn a_folder_you_remove_is_forgotten_all_of_it() {
    let desk = desk(&[("diary.md", "xylophone lessons with Marguerite")]);
    let other = desk.home.path().join("Other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("b.md"), "pears").unwrap();
    desk.library.set_folders(&[other]);
    assert!(desk.library.wait(LONG));
    assert!(desk.names("xylophone").is_empty());
    assert_eq!(desk.names("pears"), ["b.md"]);
    // Not in what's left of the index file either.
    for entry in std::fs::read_dir(desk.home.path().join(".anvil")).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        assert!(!text.contains("xylophon") && !text.contains("marguerit"));
    }
}

#[test]
fn a_disk_that_isnt_plugged_in_keeps_its_documents() {
    let desk = desk(&[("a.md", "apples")]);
    let away = desk.home.path().join("away");
    std::fs::rename(&desk.notes, &away).unwrap();
    desk.again();
    assert_eq!(desk.names("apples"), ["a.md"]);
}

#[test]
fn a_file_thats_only_in_icloud_waits_until_its_here() {
    let desk = desk(&[
        ("a.md", "apples"),
        ("b.md", "pears"),
        (".hidden.md", "plums"),
    ]);
    // iCloud took a.md off this device, and c.md was never on it.
    std::fs::remove_file(desk.notes.join("a.md")).unwrap();
    for stands_for in [".a.md.icloud", ".c.md.icloud", ".photo.jpg.icloud"] {
        std::fs::write(desk.notes.join(stands_for), "bplist").unwrap();
    }
    desk.again();
    let status = desk.library.status();
    assert_eq!(status.waiting, [desk.notes.join("c.md")]);
    assert_eq!(status.files, 2);
    // What was read before can still be found.
    assert_eq!(desk.names("apples"), ["a.md"]);
    assert!(desk.names("plums").is_empty());
    std::fs::remove_file(desk.notes.join(".c.md.icloud")).unwrap();
    std::fs::write(desk.notes.join("c.md"), "cherries").unwrap();
    desk.again();
    assert!(desk.library.status().waiting.is_empty());
    assert_eq!(desk.names("cherries"), ["c.md"]);
}

#[test]
fn a_file_anvil_stopped_at_gets_a_second_try() {
    let desk = desk(&[("a.md", "apples")]);
    let index = || Index::open(&desk.home.path().join(".anvil/documents.sqlite")).unwrap();
    let left = |problem| {
        let known = index().known().unwrap().remove(0);
        let about = (known.path.as_path(), known.modified, known.size);
        index().put(about, "", &[], Some(problem)).unwrap();
        desk.again();
    };
    left(STOPPED);
    assert!(desk.library.status().problems.is_empty());
    assert_eq!(desk.names("apples"), ["a.md"]);
    left(STOPPED_AGAIN);
    assert_eq!(desk.library.status().problems.len(), 1);
    // Until it changes.
    std::fs::write(desk.notes.join("a.md"), "more apples").unwrap();
    desk.again();
    assert!(desk.library.status().problems.is_empty());
}

#[test]
fn reading_goes_on_after_a_pause() {
    let files: Vec<_> = (0..300).map(|n| format!("{n}.md")).collect();
    let files: Vec<_> = files.iter().map(|name| (name.as_str(), "apples")).collect();
    let desk = desk(&files[..1]);
    for (name, text) in &files {
        std::fs::write(desk.notes.join(name), text).unwrap();
    }
    desk.library.update();
    desk.library.pause();
    assert!(desk.library.wait(LONG));
    assert!(desk.library.status().files < files.len());
    assert_eq!(desk.library.status().reading, None);
    desk.again();
    assert_eq!(desk.library.status().files, files.len());
}

#[test]
fn a_pdf_says_which_page() {
    let desk = desk(&[]);
    std::fs::create_dir_all(&desk.notes).unwrap();
    let pages = ["The rent is 900 euros.", "", "Pets are allowed."];
    std::fs::write(desk.notes.join("Lease 2026.pdf"), pdf(&pages)).unwrap();
    std::fs::write(desk.notes.join("scan.pdf"), pdf(&[""])).unwrap();
    std::fs::write(desk.notes.join("broken.pdf"), b"%PDF-1.4 nothing here").unwrap();
    std::fs::write(desk.notes.join("old.docx"), b"\xd0\xcf\x11\xe0").unwrap();
    desk.again();
    let found = desk.library.search("pets").unwrap();
    assert_eq!(
        (found[0].place.as_str(), found[0].text.as_str()),
        ("page 3", "Pets are allowed.")
    );
    let read = desk.library.read("lease 2026", 3).unwrap().unwrap();
    assert_eq!(
        (read.text.as_str(), read.pages),
        ("Pets are allowed.", (3, 3, 3))
    );
    let status = desk.library.status();
    assert_eq!(status.files, 1);
    let problems: Vec<_> = status
        .problems
        .iter()
        .map(|(path, why)| (path.file_name().unwrap().to_str().unwrap(), why.as_str()))
        .collect();
    assert_eq!(problems.len(), 3, "{problems:?}");
    assert!(problems[2].1.contains("scan"), "{problems:?}");
}

#[test]
fn a_long_document_is_read_in_parts() {
    let text: String = (1..=600)
        .map(|n| format!("Line {n} of the story.\n\n"))
        .collect();
    let desk = desk(&[("story.md", &text), ("sub/other.txt", "x")]);
    let first = desk.library.read("Story.md", 1).unwrap().unwrap();
    assert!(first.text.starts_with("Line 1 of"));
    let (_, last, all) = first.pages;
    assert!(last < all, "{:?}", first.pages);
    let next = desk.library.read("notes/story", last + 1).unwrap().unwrap();
    // No line is missing between the two.
    let number = |line: &str| line.split(' ').nth(1).unwrap().parse::<usize>().unwrap();
    let end = number(first.text.lines().last().unwrap());
    assert_eq!(number(next.text.lines().next().unwrap()), end + 1);
    assert!(desk.library.read("nowhere.md", 1).unwrap().is_none());
    // More than one could be meant.
    assert!(desk.library.read("o", 1).unwrap().is_none());
}

#[test]
fn one_file_doesnt_take_all_the_room() {
    let long = "Budget for the trip. ".repeat(600);
    let desk = desk(&[("long.md", &long), ("short.md", "The budget is 300 euros.")]);
    let names = desk.names("budget");
    assert!(names.contains(&"short.md".to_string()), "{names:?}");
    assert!(names.iter().filter(|name| *name == "long.md").count() <= OF_ONE_FILE);
}

#[test]
fn text_without_spaces_is_found() {
    let desk = desk(&[("cat.txt", "吾輩は猫である。"), ("dog.txt", "犬がいる。")]);
    assert_eq!(desk.names("猫")[0], "cat.txt");
}

#[test]
fn names_are_matched_the_way_people_write_them() {
    let names = [
        "Tax/2025.pdf",
        "Lease_2026-final.pdf",
        "a/notes.md",
        "b/notes.md",
    ];
    let at = |asked| best_name(&names, asked);
    assert_eq!(at("tax/2025.pdf"), Some(0));
    assert_eq!(at("`2025`"), Some(0));
    assert_eq!(at("lease"), Some(1));
    assert_eq!(at("b\\notes.md"), Some(3));
    assert_eq!(at("notes"), Some(2));
    assert_eq!(at(""), None);
    assert_eq!(words_of_name("Lease_2026-final.pdf"), "Lease 2026 final");
    assert_eq!(words_of_name("meetingNotes.md"), "meeting Notes");
}

/// How long real use takes: `cargo test -p anvil-docs --release -- --ignored`
#[test]
#[ignore = "measures; reads $ANVIL_DOCS"]
fn measure() {
    let home = tempfile::tempdir().unwrap();
    let library = Library::at(home.path());
    let start = Instant::now();
    library.set_folders(&[PathBuf::from(std::env::var("ANVIL_DOCS").unwrap())]);
    library.wait(Duration::from_secs(600));
    println!("read in {:?}: {:?}", start.elapsed(), library.status());
    let size = std::fs::metadata(home.path().join("documents.sqlite")).unwrap();
    println!("index: {} KB", size.len() / 1024);
    for query in std::env::var("ANVIL_ASK").unwrap_or_default().split(';') {
        let start = Instant::now();
        let found = library.search(query).unwrap();
        println!("\n{query} ({:?})", start.elapsed());
        for found in found {
            let text: String = found.text.chars().take(90).collect();
            println!(
                "  {} {} [{}] {text:?}",
                found.name, found.place, found.heading
            );
        }
    }
}
