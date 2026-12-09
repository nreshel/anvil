//! The languages the repo map understands, and how to find definitions in each.
//!
//! tree-sitter turns source text into a syntax tree: nodes with a *kind*
//! (`function_item`, `class_definition`, ...) and named children (*fields*:
//! `name:`, `body:`). A *query* is a pattern over that tree, written like the
//! tree itself:
//!
//! ```text
//! (function_item name: (identifier) @name) @def
//! ```
//!
//! means "a `function_item` node whose `name` field is an `identifier`; call the
//! whole node `@def` and the name `@name`". Every pattern below has those two
//! captures. `(_)` matches any node.

use std::path::Path;

use tree_sitter::Language;

/// A language with a grammar and a definitions query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    /// TypeScript with JSX (`.tsx`): its own grammar, because `<div>` means
    /// something else there.
    Tsx,
}

impl Lang {
    /// Every language, for building all queries at once (and testing them).
    pub const ALL: [Lang; 5] = [
        Lang::Rust,
        Lang::Python,
        Lang::JavaScript,
        Lang::TypeScript,
        Lang::Tsx,
    ];

    /// The language of a file, from its extension. `None`: not one we map.
    pub fn for_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "rs" => Some(Self::Rust),
            "py" | "pyi" => Some(Self::Python),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            _ => None,
        }
    }

    /// The grammar. Each grammar crate exports a `LanguageFn` (a pointer to the
    /// C function that describes the grammar); `.into()` turns it into a
    /// tree-sitter `Language`.
    pub fn grammar(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        }
    }

    /// The query that finds this language's definitions. TypeScript is
    /// JavaScript plus its own kinds (interfaces, type aliases, ...).
    pub fn definitions_query(self) -> String {
        match self {
            Self::Rust => RUST.to_string(),
            Self::Python => PYTHON.to_string(),
            Self::JavaScript => JAVASCRIPT.to_string(),
            Self::TypeScript | Self::Tsx => format!("{JAVASCRIPT}{TYPESCRIPT}"),
        }
    }
}

/// Node kinds whose insides are a function body. Definitions in there (a
/// helper struct, a nested function) are local details, not part of the
/// outline, so the map leaves them out.
pub const FUNCTION_KINDS: [&str; 7] = [
    "function_item",
    "function_definition",
    "function_declaration",
    "generator_function_declaration",
    "method_definition",
    "variable_declarator",
    "arrow_function",
];

/// Definition kinds whose value can be long (`const TABLE: [u8; 256] = [...]`):
/// their signature stops before the ` = `.
pub const VALUE_KINDS: [&str; 2] = ["const_item", "static_item"];

// `impl_item` has no name; its `type` (the `Config` in `impl Display for
// Config`) stands in. A `mod` only counts with a body: `mod paths;` is a
// pointer to another file, which gets mapped on its own.
const RUST: &str = "
(function_item name: (identifier) @name) @def
(function_signature_item name: (identifier) @name) @def
(struct_item name: (type_identifier) @name) @def
(enum_item name: (type_identifier) @name) @def
(union_item name: (type_identifier) @name) @def
(trait_item name: (type_identifier) @name) @def
(type_item name: (type_identifier) @name) @def
(const_item name: (identifier) @name) @def
(static_item name: (identifier) @name) @def
(macro_definition name: (identifier) @name) @def
(impl_item type: (_) @name) @def
(mod_item name: (identifier) @name body: (_)) @def
";

const PYTHON: &str = "
(function_definition name: (identifier) @name) @def
(class_definition name: (identifier) @name) @def
";

// `const add = (a, b) => a + b` is a function too: a variable whose value is one.
// `[a b]` means "either a or b".
const JAVASCRIPT: &str = "
(function_declaration name: (_) @name) @def
(generator_function_declaration name: (_) @name) @def
(class_declaration name: (_) @name) @def
(method_definition name: (_) @name) @def
(variable_declarator name: (identifier) @name value: [(arrow_function) (function_expression)]) @def
";

const TYPESCRIPT: &str = "
(abstract_class_declaration name: (_) @name) @def
(interface_declaration name: (_) @name) @def
(type_alias_declaration name: (_) @name) @def
(enum_declaration name: (_) @name) @def
(function_signature name: (_) @name) @def
(method_signature name: (_) @name) @def
(abstract_method_signature name: (_) @name) @def
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_pick_the_language() {
        assert_eq!(Lang::for_path(Path::new("src/main.rs")), Some(Lang::Rust));
        assert_eq!(Lang::for_path(Path::new("app.PY")), Some(Lang::Python));
        assert_eq!(Lang::for_path(Path::new("ui/App.tsx")), Some(Lang::Tsx));
        assert_eq!(Lang::for_path(Path::new("README.md")), None);
        assert_eq!(Lang::for_path(Path::new("Makefile")), None);
    }

    #[test]
    fn every_query_compiles_against_its_grammar() {
        // A typo in a node kind or field name is only found at run time, by
        // tree-sitter; this test finds it first.
        for lang in Lang::ALL {
            let query = tree_sitter::Query::new(&lang.grammar(), &lang.definitions_query());
            assert!(query.is_ok(), "{lang:?}: {:?}", query.err());
        }
    }
}
