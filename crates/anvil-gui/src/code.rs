//! What the editor knows about code: which color each word gets, and the
//! outline of a file (its functions and types, a document's headings).
//!
//! Rust, Python, JavaScript and TypeScript go through tree-sitter, the parser
//! the repo map already uses: it knows a function's name from a variable's,
//! and copes with half-typed code. Everything else (TOML, JSON, Markdown, C,
//! shell scripts...) gets a small scanner that finds comments, texts and
//! numbers, which is most of what makes a file easy to read.

use std::ops::Range;
use std::path::Path;

use anvil_context::{Extractor, Lang};
use tree_sitter::{Parser, TreeCursor};

/// Past this size a file is shown in one color and without an outline:
/// working them out would hold up the typing.
pub const MAX_COLORED: usize = 200_000;

/// What a piece of code is, for its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Comment,
    Keyword,
    Type,
    Function,
    Text,
    Number,
}

/// A colored piece: bytes `range` of the text. What's between two pieces is
/// plain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub range: Range<usize>,
    pub paint: Paint,
}

/// One line of the outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Counting from 1.
    pub line: usize,
    /// How far it's indented: a method is one deeper than its `impl`.
    pub depth: usize,
    /// A letter for what it is: ƒ for a function, S for a struct...
    pub mark: &'static str,
    pub paint: Paint,
    pub name: String,
}

/// How a file is colored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Parsed(Lang),
    Markdown,
    Json,
    /// Anything the scanner can read, with its rules and its name.
    Scanned(&'static Rules, &'static str),
    Plain,
}

/// What the scanner looks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Rules {
    /// Starts a comment that runs to the end of the line.
    comment: &'static str,
    /// Has `/* */` comments too.
    blocks: bool,
    /// Ends a key at the start of a line: `=` in TOML, `:` in YAML.
    key: Option<char>,
    words: &'static [&'static str],
}

const CONFIG: Rules = Rules {
    comment: "#",
    blocks: false,
    key: Some('='),
    words: &[],
};
const YAML: Rules = Rules {
    key: Some(':'),
    ..CONFIG
};
const SCRIPT: Rules = Rules {
    key: None,
    words: &[
        "if",
        "then",
        "else",
        "elif",
        "elseif",
        "fi",
        "for",
        "foreach",
        "in",
        "do",
        "done",
        "while",
        "case",
        "esac",
        "function",
        "param",
        "return",
        "exit",
        "export",
        "local",
        "set",
        "FROM",
        "RUN",
        "COPY",
        "CMD",
        "ENV",
        "WORKDIR",
        "ENTRYPOINT",
        "ARG",
        "EXPOSE",
    ],
    ..CONFIG
};
const CURLY: Rules = Rules {
    comment: "//",
    blocks: true,
    key: None,
    words: &[
        "abstract",
        "auto",
        "bool",
        "break",
        "case",
        "catch",
        "char",
        "class",
        "const",
        "continue",
        "default",
        "defer",
        "delete",
        "do",
        "double",
        "else",
        "enum",
        "extends",
        "extern",
        "false",
        "final",
        "float",
        "for",
        "fun",
        "func",
        "go",
        "goto",
        "if",
        "implements",
        "import",
        "in",
        "int",
        "interface",
        "internal",
        "let",
        "long",
        "map",
        "namespace",
        "new",
        "nil",
        "null",
        "nullptr",
        "override",
        "package",
        "private",
        "protected",
        "public",
        "range",
        "return",
        "short",
        "signed",
        "sizeof",
        "static",
        "string",
        "struct",
        "super",
        "switch",
        "template",
        "this",
        "throw",
        "throws",
        "true",
        "try",
        "type",
        "typedef",
        "union",
        "unsigned",
        "using",
        "val",
        "var",
        "virtual",
        "void",
        "volatile",
        "when",
        "while",
    ],
};

impl Language {
    pub fn of(path: &Path) -> Self {
        if let Some(lang) = Lang::for_path(path) {
            return Self::Parsed(lang);
        }
        let lower = |part: Option<&std::ffi::OsStr>| {
            part.map(|part| part.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let (name, extension) = (lower(path.file_name()), lower(path.extension()));
        match extension.as_str() {
            "md" | "markdown" => Self::Markdown,
            "json" | "jsonc" | "webmanifest" => Self::Json,
            "toml" => Self::Scanned(&CONFIG, "TOML"),
            "lock" if name == "cargo.lock" => Self::Scanned(&CONFIG, "TOML"),
            "ini" | "cfg" | "conf" | "env" | "properties" => Self::Scanned(&CONFIG, "Settings"),
            "rules" => Self::Scanned(&CONFIG, "Rules"),
            "yml" | "yaml" => Self::Scanned(&YAML, "YAML"),
            "sh" | "bash" | "zsh" => Self::Scanned(&SCRIPT, "Shell"),
            "ps1" | "psm1" => Self::Scanned(&SCRIPT, "PowerShell"),
            "c" | "h" => Self::Scanned(&CURLY, "C"),
            "cpp" | "cc" | "cxx" | "hpp" | "hh" => Self::Scanned(&CURLY, "C++"),
            "cs" => Self::Scanned(&CURLY, "C#"),
            "java" => Self::Scanned(&CURLY, "Java"),
            "go" => Self::Scanned(&CURLY, "Go"),
            "kt" | "kts" => Self::Scanned(&CURLY, "Kotlin"),
            "swift" => Self::Scanned(&CURLY, "Swift"),
            "css" | "scss" | "less" => Self::Scanned(&CURLY, "CSS"),
            _ => match name.as_str() {
                ".gitignore" | ".gitattributes" | ".dockerignore" | ".env" | ".editorconfig" => {
                    Self::Scanned(&CONFIG, "Settings")
                }
                "dockerfile" => Self::Scanned(&SCRIPT, "Dockerfile"),
                "makefile" => Self::Scanned(&SCRIPT, "Makefile"),
                _ => Self::Plain,
            },
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Parsed(Lang::Rust) => "Rust",
            Self::Parsed(Lang::Python) => "Python",
            Self::Parsed(Lang::JavaScript) => "JavaScript",
            Self::Parsed(Lang::TypeScript | Lang::Tsx) => "TypeScript",
            Self::Markdown => "Markdown",
            Self::Json => "JSON",
            Self::Scanned(_, name) => name,
            Self::Plain => "Text",
        }
    }

    /// The colored pieces of `text`, in order, none over another.
    pub fn pieces(self, text: &str) -> Vec<Piece> {
        if text.len() > MAX_COLORED {
            return Vec::new();
        }
        match self {
            Self::Parsed(lang) => parsed(lang, text),
            Self::Markdown => markdown(text),
            Self::Json => json(text),
            Self::Scanned(rules, _) => scanned(rules, text),
            Self::Plain => Vec::new(),
        }
    }

    /// The file's functions, types and headings.
    pub fn outline(self, text: &str) -> Vec<Entry> {
        if text.len() > MAX_COLORED {
            return Vec::new();
        }
        match self {
            Self::Parsed(lang) => definitions(lang, text),
            Self::Markdown => headings(text),
            Self::Scanned(rules, _) if rules == &CONFIG => sections(text),
            _ => Vec::new(),
        }
    }
}

// --- Languages with a parser ---

/// Node kinds that name a function in their `name` field.
const DEFINES: [&str; 9] = [
    "function_item",
    "function_signature_item",
    "function_definition",
    "function_declaration",
    "generator_function_declaration",
    "method_definition",
    "function_signature",
    "method_signature",
    "abstract_method_signature",
];
const CALLS: [&str; 2] = ["call_expression", "call"];
/// `a.b` and `a::b`: called as a whole, `b` is the function's name.
const PATHS: [&str; 4] = [
    "field_expression",
    "member_expression",
    "attribute",
    "scoped_identifier",
];

/// A node on the way down to the one we're at: its kind, and the field of its
/// parent it sits in.
type Above<'tree> = (&'tree str, Option<&'tree str>);

/// Walks the syntax tree and colors its leaves.
fn parsed(lang: Lang, text: &str) -> Vec<Piece> {
    let mut parser = Parser::new();
    if parser.set_language(&lang.grammar()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut pieces = Vec::new();
    let mut above: Vec<Above<'_>> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let word = text.get(node.byte_range()).unwrap_or_default();
        match paint(&cursor, &above, word) {
            Some(paint) => push(&mut pieces, node.byte_range(), paint),
            None => {
                let here = (node.kind(), cursor.field_name());
                if cursor.goto_first_child() {
                    above.push(here);
                    continue;
                }
            }
        }
        // On to the next node: a sibling, or a parent's.
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return pieces;
            }
            above.pop();
        }
    }
}

/// The color of the node at `cursor`, all of it. `None`: plain, or look at
/// its children.
fn paint(cursor: &TreeCursor<'_>, above: &[Above<'_>], word: &str) -> Option<Paint> {
    let (node, field) = (cursor.node(), cursor.field_name());
    let kind = node.kind();
    let parent = above.last().map_or("", |(kind, _)| *kind);
    if kind.contains("comment") {
        return Some(Paint::Comment);
    }
    match kind {
        "attribute_item" | "inner_attribute_item" | "decorator" | "lifetime" => {
            return Some(Paint::Number);
        }
        "boolean_literal" | "integer_literal" | "float_literal" | "integer" | "float"
        | "number" | "true" | "false" | "null" | "undefined" | "none" => {
            return Some(Paint::Number);
        }
        "type_identifier" | "primitive_type" | "predefined_type" => return Some(Paint::Type),
        "mutable_specifier" | "self" | "super" | "crate" | "this" => return Some(Paint::Keyword),
        "char_literal" | "regex" => return Some(Paint::Text),
        _ => {}
    }
    if node.child_count() > 0 {
        return None;
    }
    // A text's own pieces, but not the code inside `${...}` or f"{...}".
    if kind.contains("string") || kind == "escape_sequence" || parent.contains("string") {
        return Some(Paint::Text);
    }
    if !node.is_named() {
        // The grammar's own words: `fn`, `let`, `def`, `macro_rules!`.
        let letter = kind.starts_with(|first: char| first.is_ascii_alphabetic());
        return letter.then_some(Paint::Keyword);
    }
    if !kind.ends_with("identifier") {
        return None;
    }
    let defined = field == Some("name") && DEFINES.contains(&parent);
    let called = field == Some("function") && CALLS.contains(&parent);
    let in_path = PATHS.contains(&parent)
        && matches!(field, Some("field" | "property" | "attribute" | "name"))
        && above
            .last()
            .is_some_and(|(_, field)| *field == Some("function"));
    let upper = word.starts_with(char::is_uppercase);
    if parent == "type" || upper {
        Some(Paint::Type)
    } else if defined || called || in_path || field == Some("macro") {
        Some(Paint::Function)
    } else {
        None
    }
}

fn definitions(lang: Lang, text: &str) -> Vec<Entry> {
    let found = match Extractor::new(120).extract(lang, "", text) {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "no outline");
            return Vec::new();
        }
    };
    let mut entries: Vec<Entry> = Vec::new();
    for def in found.defs {
        // `pub(crate) async fn load(...)`: the first word that says what it is.
        let (mark, paint) = def
            .signature
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .find_map(|word| match word {
                "fn" | "def" | "function" => Some(("ƒ", Paint::Function)),
                "struct" => Some(("S", Paint::Type)),
                "class" => Some(("C", Paint::Type)),
                "enum" => Some(("E", Paint::Type)),
                "union" => Some(("U", Paint::Type)),
                "trait" | "interface" => Some(("T", Paint::Type)),
                "type" => Some(("T", Paint::Type)),
                "impl" => Some(("I", Paint::Keyword)),
                "mod" => Some(("M", Paint::Comment)),
                "static" if !def.signature.contains('(') => Some(("#", Paint::Number)),
                "const" if !def.signature.contains("fn ") && !def.signature.contains('(') => {
                    Some(("#", Paint::Number))
                }
                _ => None,
            })
            .unwrap_or(("ƒ", Paint::Function));
        // `impl Display for Span` says more than `Span`.
        let name = match def.signature.strip_prefix("impl") {
            Some(rest) if mark == "I" => without_generics(rest).to_string(),
            _ => def.name,
        };
        let depth = def
            .parent
            .and_then(|parent| entries.get(parent))
            .map_or(0, |parent| parent.depth + 1);
        entries.push(Entry {
            line: def.line,
            depth,
            mark,
            paint,
            name,
        });
    }
    entries
}

/// `Map<K> for X<K>` from `<K: Ord> Map<K> for X<K>`.
fn without_generics(rest: &str) -> &str {
    let mut open = 0;
    for (at, letter) in rest.char_indices() {
        match letter {
            '<' => open += 1,
            '>' => open -= 1,
            _ if open == 0 && !letter.is_whitespace() => return &rest[at..],
            _ => {}
        }
    }
    rest.trim()
}

// --- The others, by hand ---

fn push(pieces: &mut Vec<Piece>, range: Range<usize>, paint: Paint) {
    if range.is_empty() {
        return;
    }
    // Two that touch become one: fewer pieces to lay out.
    if let Some(last) = pieces.last_mut()
        && last.paint == paint
        && last.range.end == range.start
    {
        last.range.end = range.end;
        return;
    }
    pieces.push(Piece { range, paint });
}

/// Where each line starts, and the line without its end.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = at;
        at += line.len();
        (start, line.trim_end_matches(['\n', '\r']))
    })
}

/// The end of the text in quotes that starts at `rest` (which starts with
/// `quote`), in bytes. `None`: it doesn't end.
fn quoted(rest: &str, quote: char) -> Option<usize> {
    let mut letters = rest.char_indices().skip(1);
    while let Some((at, letter)) = letters.next() {
        match letter {
            '\\' => {
                letters.next();
            }
            '\n' => return None,
            _ if letter == quote => return Some(at + quote.len_utf8()),
            _ => {}
        }
    }
    None
}

/// How long the word at the start of `rest` is.
fn word(rest: &str) -> usize {
    rest.find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len())
}

fn scanned(rules: &Rules, text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut at = 0;
    // Only blanks on this line so far: a key may start here.
    let mut fresh = true;
    while let Some(letter) = text[at..].chars().next() {
        let rest = &text[at..];
        let before = text[..at].chars().next_back();
        let alone = before.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let line = rest.find('\n').unwrap_or(rest.len());
        let starts = fresh;
        fresh = letter == '\n' || (fresh && letter.is_whitespace());
        let (length, paint) = if rest.starts_with(rules.comment)
            // `$#` and `a#b` aren't comments.
            && (rules.comment != "#" || before.is_none_or(char::is_whitespace))
        {
            (line, Some(Paint::Comment))
        } else if rules.blocks && rest.starts_with("/*") {
            let end = rest.find("*/").map_or(rest.len(), |end| end + 2);
            (end, Some(Paint::Comment))
        } else if let Some(quotes) = ["\"\"\"", "'''"].into_iter().find(|q| rest.starts_with(q)) {
            let end = rest[3..].find(quotes).map_or(rest.len(), |end| end + 6);
            (end, Some(Paint::Text))
        } else if matches!(letter, '"' | '\'' | '`')
            && alone
            && let Some(end) = quoted(rest, letter)
        {
            (end, Some(Paint::Text))
        } else if starts && rules.key == Some('=') && letter == '[' {
            (
                rest[..line].find(" #").unwrap_or(line),
                Some(Paint::Keyword),
            )
        } else if starts
            && let Some(sign) = rules.key
            && let Some(end) = rest[..line].find(sign)
            && rest[..end]
                .chars()
                .all(|c| c.is_alphanumeric() || " _-.\"'".contains(c))
        {
            (rest[..end].trim_end().len().max(1), Some(Paint::Type))
        } else if alone && letter.is_ascii_digit() {
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '.' && c != '_');
            (end.unwrap_or(rest.len()), Some(Paint::Number))
        } else if alone && (letter.is_alphabetic() || letter == '_') {
            let end = word(rest);
            let found = &rest[..end];
            let paint = if rules.words.contains(&found) {
                Some(Paint::Keyword)
            } else if matches!(found, "true" | "false" | "null") {
                Some(Paint::Number)
            } else if rules.blocks && rest[end..].starts_with('(') {
                Some(Paint::Function)
            } else {
                None
            };
            (end, paint)
        } else {
            (letter.len_utf8(), None)
        };
        if let Some(paint) = paint {
            push(&mut pieces, at..at + length, paint);
        }
        at += length;
    }
    pieces
}

fn json(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut at = 0;
    while let Some(letter) = text[at..].chars().next() {
        let rest = &text[at..];
        let (length, paint) = if letter == '"'
            && let Some(end) = quoted(rest, '"')
        {
            let key = rest[end..].trim_start().starts_with(':');
            (end, Some(if key { Paint::Type } else { Paint::Text }))
        } else if rest.starts_with("//") {
            let end = rest.find('\n').unwrap_or(rest.len());
            (end, Some(Paint::Comment))
        } else if letter.is_alphanumeric() || letter == '-' {
            let end = rest.find(|c: char| !c.is_alphanumeric() && !"+-.".contains(c));
            (end.unwrap_or(rest.len()), Some(Paint::Number))
        } else {
            (letter.len_utf8(), None)
        };
        if let Some(paint) = paint {
            push(&mut pieces, at..at + length, paint);
        }
        at += length;
    }
    pieces
}

fn markdown(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut fenced = false;
    // `---` on the first line starts a block of settings (a skill's name).
    let mut front = text.starts_with("---");
    for (index, (start, line)) in lines(text).enumerate() {
        let whole = start..start + line.len();
        let body = line.trim_start();
        let indent = line.len() - body.len();
        if body.starts_with("```") {
            fenced = !fenced;
            push(&mut pieces, whole, Paint::Comment);
        } else if fenced {
            push(&mut pieces, whole, Paint::Text);
        } else if front {
            if line.trim_end() == "---" {
                front = index == 0;
                push(&mut pieces, whole, Paint::Comment);
            } else if let Some(end) = line.find(':') {
                push(&mut pieces, start..start + end, Paint::Type);
            }
        } else if body.starts_with('#') {
            push(&mut pieces, whole, Paint::Keyword);
        } else {
            let from = start + indent;
            if ["- ", "* ", "+ ", "> "]
                .iter()
                .any(|sign| body.starts_with(sign))
            {
                push(&mut pieces, from..from + 1, Paint::Number);
            }
            // `code` between backticks.
            let mut ticks = body.match_indices('`').map(|(at, _)| from + at);
            while let (Some(open), Some(close)) = (ticks.next(), ticks.next()) {
                push(&mut pieces, open..close + 1, Paint::Text);
            }
        }
    }
    pieces
}

fn headings(text: &str) -> Vec<Entry> {
    let mut fenced = false;
    let mut entries = Vec::new();
    for (index, (_, line)) in lines(text).enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let name = line.trim_start_matches('#');
        let level = line.len() - name.len();
        if !fenced && level > 0 && name.starts_with(' ') {
            entries.push(Entry {
                line: index + 1,
                depth: level - 1,
                mark: "#",
                paint: Paint::Keyword,
                name: name.trim().to_string(),
            });
        }
    }
    entries
}

/// `[package]` and the like.
fn sections(text: &str) -> Vec<Entry> {
    lines(text)
        .enumerate()
        .filter_map(|(index, (_, line))| {
            let name = line.split(" #").next()?.trim();
            let name = name.strip_prefix('[')?.strip_suffix(']')?;
            Some(Entry {
                line: index + 1,
                depth: 0,
                mark: "§",
                paint: Paint::Keyword,
                name: name.trim_matches(['[', ']']).to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colored words: "fn=Keyword".
    fn colored(path: &str, text: &str) -> Vec<String> {
        Language::of(Path::new(path))
            .pieces(text)
            .into_iter()
            .map(|piece| format!("{}={:?}", &text[piece.range], piece.paint))
            .collect()
    }

    #[test]
    fn rust_code_is_colored_by_what_it_is() {
        let found = colored(
            "lib.rs",
            "/// Doc.\n#[test]\npub fn one(n: u32) -> Span {\n    let s = \"a\\n\";\n    Span::new(n, 12).go(s); // end\n    println!(\"{}\", s)\n}\n",
        );
        for piece in [
            "#[test]=Number",
            "pub=Keyword",
            "fn=Keyword",
            "one=Function",
            "u32=Type",
            "Span=Type",
            "let=Keyword",
            "\"a\\n\"=Text",
            "new=Function",
            "12=Number",
            "go=Function",
            "// end=Comment",
            "println=Function",
        ] {
            assert!(found.contains(&piece.to_string()), "{piece} in {found:?}");
        }
        // A variable stays plain.
        assert!(!found.iter().any(|piece| piece.starts_with("n=")));
    }

    #[test]
    fn python_and_typescript_too() {
        let found = colored(
            "a.py",
            "def f(x: int):\n    return f\"a{x}b\" + str(x) # c\n",
        );
        for piece in [
            "def=Keyword",
            "f=Function",
            "int=Type",
            "str=Function",
            "# c=Comment",
        ] {
            assert!(found.contains(&piece.to_string()), "{piece} in {found:?}");
        }
        let found = colored("a.ts", "const a: number = run(`x${b}`);\nclass B {}\n");
        for piece in ["const=Keyword", "number=Type", "run=Function", "B=Type"] {
            assert!(found.contains(&piece.to_string()), "{piece} in {found:?}");
        }
    }

    #[test]
    fn other_files_go_through_the_scanner() {
        assert_eq!(
            colored("Cargo.toml", "[package]\nname = \"a\" # why\nn = 3\n"),
            [
                "[package]=Keyword",
                "name=Type",
                "\"a\"=Text",
                "# why=Comment",
                "n=Type",
                "3=Number"
            ]
        );
        assert_eq!(
            colored("a.json", "{\"key\": [\"text\", -1.5, true]}"),
            [
                "\"key\"=Type",
                "\"text\"=Text",
                "-1.5=Number",
                "true=Number"
            ]
        );
        assert_eq!(
            colored("a.md", "# Title\n\n- use `code`\n"),
            ["# Title=Keyword", "-=Number", "`code`=Text"]
        );
        assert_eq!(
            colored("a.c", "int run(char *s) { /* why */ return 'a'; }"),
            [
                "int=Keyword",
                "run=Function",
                "char=Keyword",
                "/* why */=Comment",
                "return=Keyword",
                "'a'=Text"
            ]
        );
        assert!(colored("notes.txt", "# not a comment 12").is_empty());
    }

    /// Half-typed code, odd letters, quotes that never close: pieces stay in
    /// order and inside the text, or the editor would panic on a slice.
    #[test]
    fn pieces_are_always_in_order_and_in_bounds() {
        let texts = [
            "",
            "\"",
            "'''",
            "/*",
            "é = \"ü",
            "# ünï\r\n[a",
            "fn (((\n\"\"\"é\n",
            "`a` `b",
            "---\nname: x\n",
            "a: 'it''s' # é\n",
            "{\"a\": \"\\",
            "- `é` ```\n",
        ];
        for path in [
            "a.rs", "a.py", "a.tsx", "a.toml", "a.yml", "a.sh", "a.c", "a.md", "a.json",
        ] {
            for text in texts {
                let mut end = 0;
                for piece in Language::of(Path::new(path)).pieces(text) {
                    assert!(piece.range.start >= end, "{path}: {text:?}");
                    assert!(text.get(piece.range.clone()).is_some(), "{path}: {text:?}");
                    end = piece.range.end;
                }
            }
        }
    }

    fn outline(path: &str, text: &str) -> Vec<String> {
        Language::of(Path::new(path))
            .outline(text)
            .into_iter()
            .map(|e| format!("{}:{}{} {}", e.line, "  ".repeat(e.depth), e.mark, e.name))
            .collect()
    }

    #[test]
    fn the_outline_lists_functions_types_and_headings() {
        assert_eq!(
            outline(
                "lib.rs",
                "pub struct Span;\nimpl<T: Ord> Set<T> for Span {\n    fn fmt(&self) {}\n}\npub const fn a() {}\nconst MAX: u8 = 1;\nmod tests {\n    fn b() {}\n}\n"
            ),
            [
                "1:S Span",
                "2:I Set<T> for Span",
                "3:  ƒ fmt",
                "5:ƒ a",
                "6:# MAX",
                "7:M tests",
                "8:  ƒ b"
            ]
        );
        assert_eq!(
            outline("a.md", "# One\n```\n# not this\n```\n## Two\n#tag\n"),
            ["1:# One", "5:  # Two"]
        );
        assert_eq!(
            outline("a.toml", "[package]\nx = [1]\n[[bin]] # two\n"),
            ["1:§ package", "3:§ bin"]
        );
        assert_eq!(
            outline("a.py", "class A:\n    def b(self):\n        pass\n"),
            ["1:C A", "2:  ƒ b"]
        );
    }
}
