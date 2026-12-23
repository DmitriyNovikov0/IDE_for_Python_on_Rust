//! The grammar library of one language package.
//!
//! The IDE loads it with `LoadLibrary` / `dlopen` and calls `ide_language`,
//! which returns the tree-sitter language (`const TSLanguage *`). Exactly
//! one language feature is enabled per build.

use tree_sitter_language::LanguageFn;

/// Picks the grammar for this build. Two features at once is a build error.
macro_rules! grammar {
    ($($feature:literal => $language:expr;)*) => {
        $(
            #[cfg(feature = $feature)]
            const LANGUAGE: LanguageFn = $language;
        )*
        #[cfg(not(any($(feature = $feature),*)))]
        compile_error!("enable one language feature, e.g. --features python");
    };
}

grammar! {
    "python" => tree_sitter_python::LANGUAGE;
    "javascript" => tree_sitter_javascript::LANGUAGE;
    "json" => tree_sitter_json::LANGUAGE;
    "typescript" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT;
    "tsx" => tree_sitter_typescript::LANGUAGE_TSX;
    "html" => tree_sitter_html::LANGUAGE;
    "css" => tree_sitter_css::LANGUAGE;
    "rust" => tree_sitter_rust::LANGUAGE;
    "go" => tree_sitter_go::LANGUAGE;
    "yaml" => tree_sitter_yaml::LANGUAGE;
    "toml" => tree_sitter_toml_ng::LANGUAGE;
    "markdown" => tree_sitter_md::LANGUAGE;
    "sql" => tree_sitter_sequel::LANGUAGE;
    "bash" => tree_sitter_bash::LANGUAGE;
    "c" => tree_sitter_c::LANGUAGE;
    "cpp" => tree_sitter_cpp::LANGUAGE;
    "java" => tree_sitter_java::LANGUAGE;
    "php" => tree_sitter_php::LANGUAGE_PHP;
}

/// Version of this contract. The IDE checks it before `ide_language`.
#[no_mangle]
pub extern "C" fn ide_grammar_api() -> u32 {
    1
}

/// The tree-sitter language of this package.
#[no_mangle]
pub extern "C" fn ide_language() -> *const () {
    // SAFETY: the grammar's own constructor; it takes no arguments and
    // returns a pointer to static data.
    unsafe { (LANGUAGE.into_raw())() }
}
