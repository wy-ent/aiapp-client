//! Source-file → editor language mapping for syntax highlighting.
//!
//! The code editor's highlighter resolves a language name (or a file
//! extension) through the syntect syntax set gpui-component ships, so this
//! module only has to name the language the way syntect knows it. Anything
//! unrecognised maps to `text`, which leaves the file unhighlighted instead of
//! guessing a wrong grammar.

/// Files recognised by name rather than by extension.
const NAME_TABLE: &[(&str, &str)] = &[
    ("dockerfile", "dockerfile"),
    ("containerfile", "dockerfile"),
    ("makefile", "make"),
    ("gnumakefile", "make"),
    ("bsdmakefile", "make"),
    ("cmakelists.txt", "cmake"),
    ("cargo.lock", "toml"),
];

/// `(extension, language)` lookup table.
///
/// The names are the ones the syntax set looks up by extension or exact syntax
/// name; `tests::every_mapped_language_resolves` keeps them honest.
const EXT_TABLE: &[(&str, &str)] = &[
    // Rust / MoonBit projects (MoonBit has no grammar: plain text).
    ("rs", "rust"),
    ("toml", "toml"),
    ("mbt", "text"),
    // Scripting.
    ("js", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    // The syntax set has no JSX grammar; JSX highlights as plain JavaScript.
    ("jsx", "javascript"),
    ("ts", "typescript"),
    ("mts", "typescript"),
    ("cts", "typescript"),
    ("tsx", "tsx"),
    ("py", "python"),
    ("pyi", "python"),
    ("pyw", "python"),
    ("rb", "ruby"),
    ("gemspec", "ruby"),
    ("php", "php"),
    ("lua", "lua"),
    ("pl", "perl"),
    ("pm", "perl"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("fish", "bash"),
    // The syntax set calls Windows batch files `Batch File` and knows them by
    // the `bat` / `cmd` extensions (there is no PowerShell grammar in it).
    ("bat", "bat"),
    ("cmd", "bat"),
    ("r", "r"),
    ("lisp", "lisp"),
    ("el", "lisp"),
    ("clj", "clojure"),
    ("cljs", "clojure"),
    ("cljc", "clojure"),
    // Systems languages.
    ("c", "c"),
    ("h", "c"),
    ("cc", "cpp"),
    ("cpp", "cpp"),
    ("cxx", "cpp"),
    ("hpp", "cpp"),
    ("hh", "cpp"),
    ("hxx", "cpp"),
    ("cs", "csharp"),
    ("go", "go"),
    ("zig", "zig"),
    ("swift", "swift"),
    ("m", "objective-c"),
    ("mm", "objective-c"),
    ("java", "java"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("scala", "scala"),
    ("dart", "dart"),
    ("ex", "elixir"),
    ("exs", "elixir"),
    ("erl", "erlang"),
    ("hrl", "erlang"),
    ("hs", "haskell"),
    ("ml", "ocaml"),
    ("mli", "ocaml"),
    ("nim", "nim"),
    // Web.
    ("html", "html"),
    ("htm", "html"),
    ("xhtml", "html"),
    ("css", "css"),
    ("scss", "scss"),
    ("sass", "sass"),
    ("less", "less"),
    ("vue", "vue"),
    ("svelte", "svelte"),
    // Data / config.
    ("json", "json"),
    ("jsonc", "json"),
    ("json5", "json"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("xml", "xml"),
    ("xsd", "xml"),
    ("svg", "xml"),
    ("plist", "xml"),
    ("ini", "ini"),
    ("cfg", "ini"),
    ("conf", "ini"),
    ("properties", "ini"),
    ("sql", "sql"),
    ("graphql", "graphql"),
    ("gql", "graphql"),
    ("proto", "proto"),
    ("diff", "diff"),
    ("patch", "diff"),
    ("csv", "csv"),
    ("tsv", "csv"),
    // Documents.
    ("md", "markdown"),
    ("markdown", "markdown"),
    ("tex", "latex"),
    ("latex", "latex"),
    ("txt", "text"),
    ("log", "text"),
];

/// Language of a file path or bare file name, e.g. `rust` for `cmd/main.rs`.
///
/// Unknown extensions, binaries and files without one come back as `text`.
pub fn language_for_path(path: &str) -> &'static str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();

    if let Some((_, language)) = NAME_TABLE.iter().find(|(file, _)| *file == lower) {
        return language;
    }

    // A leading dot is a dotfile name, not an extension (`.gitignore`).
    let ext = match lower.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext,
        _ => return "text",
    };
    EXT_TABLE
        .iter()
        .find(|(extension, _)| *extension == ext)
        .map(|(_, language)| *language)
        .unwrap_or("text")
}

#[cfg(test)]
mod tests {
    use super::{language_for_path, EXT_TABLE, NAME_TABLE};

    /// The editor's highlighter (`gpui_component::highlighter`) looks a
    /// language up by naming it — extension first, then exact syntax name —
    /// against the syntax set `two_face::syntax::extra_newlines()` builds, and
    /// skips plain text. A name that misses simply renders unhighlighted, which
    /// is why every entry of the tables is checked here.
    fn resolves(language: &str) -> bool {
        let syntaxes = two_face::syntax::extra_newlines();
        // The component library rewrites a few names before looking them up.
        let alias = match language {
            "csharp" => "cs",
            "make" => "Makefile",
            "markdown_inline" => "md",
            other => other,
        };
        [language, alias]
            .into_iter()
            .find_map(|token| syntaxes.find_syntax_by_token(token))
            .is_some_and(|syntax| syntax.name != "Plain Text")
    }

    #[test]
    fn every_mapped_language_resolves() {
        let unresolved: Vec<&str> = EXT_TABLE
            .iter()
            .chain(NAME_TABLE.iter())
            .map(|(_, language)| *language)
            .filter(|language| *language != "text" && !resolves(language))
            .collect();
        assert!(
            unresolved.is_empty(),
            "languages the syntax set does not know: {unresolved:?}"
        );
    }

    #[test]
    fn maps_the_extensions_the_workspace_actually_holds() {
        assert_eq!(language_for_path("cmd/main/main.rs"), "rust");
        assert_eq!(language_for_path("a/b/index.ts"), "typescript");
        assert_eq!(language_for_path("package.json"), "json");
        assert_eq!(language_for_path("styles/app.css"), "css");
        // Named files (no extension) still resolve.
        assert_eq!(language_for_path("deploy/Dockerfile"), "dockerfile");
        assert_eq!(language_for_path("Makefile"), "make");
        assert_eq!(language_for_path("Cargo.lock"), "toml");
        // Case of the name/extension does not matter.
        assert_eq!(language_for_path("README.MD"), "markdown");
        assert_eq!(language_for_path("App.TSX"), "tsx");
    }

    #[test]
    fn unknown_or_missing_extensions_fall_back_to_plain_text() {
        assert_eq!(language_for_path("cmd/main/main.mbt"), "text");
        assert_eq!(language_for_path("LICENSE"), "text");
        assert_eq!(language_for_path("archive.tar.gz"), "text");
        assert_eq!(language_for_path(".gitignore"), "text");
        assert_eq!(language_for_path(""), "text");
        // Windows-style separators take the same path.
        assert_eq!(language_for_path("cmd\\main\\main.py"), "python");
    }
}

