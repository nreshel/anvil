//! One file in, its definitions and the names it uses out.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser, Query, QueryCursor, StreamingIterator, Tree};

use crate::lang::{FUNCTION_KINDS, Lang, VALUE_KINDS};

/// One definition: a function, type, trait, class, ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    pub name: String,
    /// One line, without the body: `pub fn parse(path: &str) -> Config`.
    pub signature: String,
    /// Where it starts, counting from 1 (as read_file counts).
    pub line: usize,
    /// The definition it sits in (an `impl`, a class), as an index into the
    /// same file's list. Shown indented under it.
    pub parent: Option<usize>,
}

/// What the map needs to know about one file.
#[derive(Debug, Clone, Default)]
pub struct FileSymbols {
    /// The path as tools show it: relative to the project, with `/`.
    pub path: String,
    /// In source order.
    pub defs: Vec<Def>,
    /// Every name the file mentions (functions it calls, types it uses...),
    /// to count how widely a definition is used.
    pub idents: HashSet<String>,
}

/// Parses files and runs the definitions query. Keeps one compiled query per
/// language, because compiling one takes longer than parsing a small file.
pub struct Extractor {
    parser: Parser,
    queries: HashMap<Lang, Query>,
    max_signature_chars: usize,
}

impl Extractor {
    pub fn new(max_signature_chars: usize) -> Self {
        Self {
            parser: Parser::new(),
            queries: HashMap::new(),
            max_signature_chars,
        }
    }

    /// The definitions and names of one file. `Err` only if our own query or
    /// grammar is broken (a bug, which the tests catch) or parsing gave up.
    pub fn extract(&mut self, lang: Lang, path: &str, source: &str) -> Result<FileSymbols, String> {
        self.parser
            .set_language(&lang.grammar())
            .map_err(|error| format!("{lang:?} grammar: {error}"))?;
        // A syntax error doesn't stop tree-sitter: it marks that spot as ERROR
        // and parses the rest. `None` only means it gave up entirely.
        let tree = self
            .parser
            .parse(source, None)
            .ok_or_else(|| format!("could not parse {path}"))?;

        // Compile the query the first time we see this language, then reuse
        // it. `entry` looks the key up once and hands back its slot, full or
        // empty. (Not `or_insert_with`: compiling can fail, and `?` can't
        // return from inside a closure.)
        let query = match self.queries.entry(lang) {
            Entry::Occupied(slot) => slot.into_mut(),
            Entry::Vacant(slot) => slot.insert(
                Query::new(&lang.grammar(), &lang.definitions_query())
                    .map_err(|error| format!("{lang:?} query: {error}"))?,
            ),
        };

        Ok(FileSymbols {
            path: path.to_string(),
            defs: definitions(query, &tree, source, self.max_signature_chars),
            idents: identifiers(&tree, source),
        })
    }
}

/// A match of the query, before we know how it nests.
struct Found<'tree> {
    node: Node<'tree>,
    name: String,
}

/// Runs the query and turns its matches into `Def`s with parents.
//
// Lifetimes: `Node<'tree>` borrows from the tree, so a `Found` can't outlive
// `tree`. The compiler checks this; we only name the lifetime.
fn definitions(query: &Query, tree: &Tree, source: &str, max_chars: usize) -> Vec<Def> {
    let (Some(def_index), Some(name_index)) = (
        query.capture_index_for_name("def"),
        query.capture_index_for_name("name"),
    ) else {
        return Vec::new();
    };

    let mut found: Vec<Found<'_>> = Vec::new();
    let mut cursor = QueryCursor::new();
    // A *streaming* iterator: each match borrows the cursor's buffer, so it's
    // gone at the next `next()`. That's why it's `while let`, not `for`, and
    // why we copy out what we need right away.
    let mut matches = cursor.matches(query, tree.root_node(), source.as_bytes());
    while let Some(found_match) = matches.next() {
        let mut node = None;
        let mut name = None;
        for capture in found_match.captures() {
            if capture.index == def_index {
                node = Some(capture.node);
            } else if capture.index == name_index {
                name = Some(clean_name(node_text(capture.node, source)));
            }
        }
        if let (Some(node), Some(name)) = (node, name) {
            found.push(Found { node, name });
        }
    }
    // Source order; an outer node before the inner ones that start with it.
    found.sort_by_key(|f| (f.node.start_byte(), std::cmp::Reverse(f.node.end_byte())));
    found.dedup_by_key(|f| (f.node.start_byte(), f.node.end_byte()));

    // Nesting with a stack of the definitions we're inside: (index, end byte).
    // Before each definition, pop the ones that ended before it starts.
    let mut defs = Vec::new();
    let mut open: Vec<(Option<usize>, usize, &str)> = Vec::new();
    for f in &found {
        while open
            .last()
            .is_some_and(|&(_, end, _)| end <= f.node.start_byte())
        {
            open.pop();
        }
        let inside_function = open
            .iter()
            .any(|&(_, _, kind)| FUNCTION_KINDS.contains(&kind));
        if inside_function {
            continue; // a local detail of a function body
        }
        let parent = open.last().and_then(|&(index, _, _)| index);
        defs.push(Def {
            name: f.name.clone(),
            signature: signature(f.node, source, max_chars),
            line: f.node.start_position().row + 1,
            parent,
        });
        open.push((Some(defs.len() - 1), f.node.end_byte(), f.node.kind()));
    }
    defs
}

/// The definition's first part, up to its body, on one line.
fn signature(node: Node<'_>, source: &str, max_chars: usize) -> String {
    // The body starts where the signature ends. For `const add = () => {..}`
    // the body belongs to the value (the arrow function).
    let body = node.child_by_field_name("body").or_else(|| {
        node.child_by_field_name("value")
            .and_then(|value| value.child_by_field_name("body"))
    });
    let end = body.map_or(node.end_byte(), |body| body.start_byte());
    let mut text = source.get(node.start_byte()..end).unwrap_or_default();
    if body.is_none() {
        // No body. A constant stops before its value, which can be huge; a
        // macro before its rules. (Not at the first `;`: `[u8; 3]` has one.)
        let stop = if VALUE_KINDS.contains(&node.kind()) {
            text.find(" =")
        } else if node.kind() == "macro_definition" {
            text.find(['{', '(', '['])
        } else {
            None
        };
        if let Some(stop) = stop {
            text = &text[..stop];
        }
        // `fn load(path: &str) -> Self;` ends in a `;` that isn't part of it.
        text = text.trim_end().trim_end_matches(';');
    }
    // Several lines become one, with single spaces. rustfmt's one parameter
    // per line would then read `f( a: u8, b: u8, )`: tidy that to `f(a: u8, b: u8)`.
    let one_line = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("( ", "(")
        .replace(", )", ")");
    let trimmed = one_line.trim_end_matches([' ', '{', ':', '=']);
    cut(trimmed, max_chars)
}

/// `Foo<T>` -> `Foo`, `&'a str` stays as written but trimmed: names of `impl`
/// blocks come from their type, which can be generic.
fn clean_name(text: &str) -> String {
    let base = text.split('<').next().unwrap_or(text);
    base.trim().to_string()
}

/// Every identifier in the file: the leaves of the tree whose kind ends in
/// "identifier" (`identifier`, `type_identifier`, `field_identifier`,
/// `property_identifier`, ...). Names only, no resolution: like Aider, we
/// count a name as "used" wherever it appears.
fn identifiers(tree: &Tree, source: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    // A cursor walks the tree without recursion: down to the first child,
    // across to siblings, back up to the parent.
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        if node.child_count() == 0 && node.kind().ends_with("identifier") {
            names.insert(node_text(node, source).to_string());
        }
        if cursor.goto_first_child() || cursor.goto_next_sibling() {
            continue;
        }
        // No child and no sibling: climb until a parent has a next sibling.
        loop {
            if !cursor.goto_parent() {
                break 'walk;
            }
            if cursor.goto_next_sibling() {
                break;
            }
        }
    }
    names
}

fn node_text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or_default()
}

/// At most `max` characters, with "..." if cut.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(lang: Lang, source: &str) -> FileSymbols {
        Extractor::new(200).extract(lang, "x", source).unwrap()
    }

    /// "line: signature", indented under the parent, like the map shows it.
    fn outline(symbols: &FileSymbols) -> Vec<String> {
        symbols
            .defs
            .iter()
            .map(|def| {
                let indent = if def.parent.is_some() { "  " } else { "" };
                format!("{}: {indent}{}", def.line, def.signature)
            })
            .collect()
    }

    #[test]
    fn rust_items_with_signatures_and_nesting() {
        let source = "\
use std::fmt;

/// A config.
#[derive(Debug)]
pub struct Config {
    pub name: String,
}

impl fmt::Display for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>)
        -> fmt::Result {
        struct Local;
        write!(f, \"{}\", self.name)
    }
}

pub const LIMIT: [u8; 3] = [1, 2, 3];
pub type Pair = (u32, u32);

pub trait Load {
    fn load(path: &str) -> Self;
}

mod paths;
mod inner {
    pub fn helper() {}
}
";
        let symbols = extract(Lang::Rust, source);
        assert_eq!(
            outline(&symbols),
            [
                "5: pub struct Config",
                "9: impl fmt::Display for Config",
                // Two lines in the file, one here; `struct Local` is inside a
                // function body, so it's left out.
                "10:   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result",
                "17: pub const LIMIT: [u8; 3]",
                "18: pub type Pair = (u32, u32)",
                "20: pub trait Load",
                "21:   fn load(path: &str) -> Self",
                // `mod paths;` has no body: it's another file.
                "25: mod inner",
                "26:   pub fn helper()",
            ]
        );
        // The impl is named after its type, not its trait.
        assert_eq!(symbols.defs[1].name, "Config");
        // Names used: the `fmt` module, `Formatter`, the field `name`, ...
        for used in ["fmt", "Formatter", "name", "Config", "write"] {
            assert!(symbols.idents.contains(used), "{used}");
        }
    }

    #[test]
    fn python_classes_and_methods() {
        let source = "\
class Parser(Base):
    def parse(self, text: str) -> dict:
        def inner():
            pass
        return {}

@cache
def load(path):
    return Parser().parse(open(path).read())
";
        let symbols = extract(Lang::Python, source);
        assert_eq!(
            outline(&symbols),
            [
                "1: class Parser(Base)",
                "2:   def parse(self, text: str) -> dict",
                "8: def load(path)",
            ]
        );
    }

    #[test]
    fn javascript_and_typescript() {
        let js = "\
export function add(a, b) { return a + b; }
const twice = (x) => x * 2;
class Counter {
  increment(by) { this.n += by; }
}
";
        assert_eq!(
            outline(&extract(Lang::JavaScript, js)),
            [
                "1: function add(a, b)",
                "2: twice = (x) =>",
                "3: class Counter",
                "4:   increment(by)",
            ]
        );

        let ts = "\
export interface Shape {
  area(): number;
}
type Id = string;
export class Square implements Shape {
  constructor(private side: number) {}
  area(): number { return this.side ** 2; }
}
";
        assert_eq!(
            outline(&extract(Lang::TypeScript, ts)),
            [
                "1: interface Shape",
                "2:   area(): number",
                "4: type Id = string",
                "5: class Square implements Shape",
                "6:   constructor(private side: number)",
                "7:   area(): number",
            ]
        );

        let tsx = "export function App(): JSX.Element { return <div className=\"x\" />; }\n";
        assert_eq!(
            outline(&extract(Lang::Tsx, tsx)),
            ["1: function App(): JSX.Element"]
        );
    }

    #[test]
    fn broken_code_still_gives_what_it_can() {
        // A missing `}`: tree-sitter marks the error and goes on.
        let source = "pub fn ok() {}\npub fn broken( {\n";
        let symbols = extract(Lang::Rust, source);
        assert_eq!(symbols.defs[0].signature, "pub fn ok()");
    }

    #[test]
    fn long_signatures_are_cut() {
        let source = format!("fn f({}) {{}}\n", "a: u8, ".repeat(100));
        let symbols = Extractor::new(20)
            .extract(Lang::Rust, "x", &source)
            .unwrap();
        assert_eq!(symbols.defs[0].signature, "fn f(a: u8, a: u8, a...");
    }

    #[test]
    fn parameters_on_many_lines_read_as_one_line() {
        // How rustfmt writes a long parameter list.
        let source = "pub async fn run(\n    self,\n    task: String,\n) -> u8 {\n    0\n}\n";
        let symbols = extract(Lang::Rust, source);
        assert_eq!(
            symbols.defs[0].signature,
            "pub async fn run(self, task: String) -> u8"
        );
    }
}
