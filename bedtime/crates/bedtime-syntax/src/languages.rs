use tree_sitter::Language;

pub const LANGUAGES: &[&str] = &[
    "rust",
    "c",
    "cpp",
    "c-sharp",
    "java",
    "go",
    "swift",
    "kotlin",
    "dart",
    "python",
    "ruby",
    "php",
    "lua",
    "bash",
    "powershell",
    "javascript",
    "typescript",
    "tsx",
    "html",
    "css",
    "json",
    "yaml",
    "toml",
    "xml",
    "markdown",
    "sql",
    "dockerfile",
    "cmake",
    "make",
    "hcl",
    "wesl",
];

pub fn language_name(id_or_path: &str) -> Option<&'static str> {
    let id = id_or_path.trim().to_ascii_lowercase();
    let name = id.rsplit(['/', '\\']).next()?.trim_start_matches('.');
    let detected = match name {
        "makefile" | "gnumakefile" | "mk" => "make",
        "dockerfile" | "containerfile" => "dockerfile",
        "cmakelists.txt" => "cmake",
        "bashrc" | "bash_profile" | "profile" | "sh" | "shell" => "bash",
        "csharp" | "c#" | "cs" => "c-sharp",
        "jsx" | "js" => "javascript",
        "py" | "python3" => "python",
        "tfvars" | "tf" => "hcl",
        "cc" | "h" | "hh" | "hxx" | "ipp" | "tpp" => "cpp",
        "mdown" | "mkd" | "mkdn" => "markdown",
        "cshtml" | "razor" => "html",
        _ => {
            let suffix = name.rsplit('.').next()?;
            match suffix {
                "rs" => "rust",
                "c" => "c",
                "cpp" | "cc" | "cxx" | "h" | "hpp" | "hxx" => "cpp",
                "cs" => "c-sharp",
                "java" => "java",
                "go" => "go",
                "swift" => "swift",
                "kt" | "kts" => "kotlin",
                "dart" => "dart",
                "py" | "pyw" => "python",
                "rb" | "rake" => "ruby",
                "php" | "phtml" => "php",
                "lua" => "lua",
                "sh" | "bash" => "bash",
                "ps1" | "psm1" | "psd1" => "powershell",
                "js" | "jsx" | "mjs" | "cjs" => "javascript",
                "ts" | "mts" | "cts" => "typescript",
                "tsx" => "tsx",
                "html" | "htm" => "html",
                "css" => "css",
                "json" | "jsonc" => "json",
                "yaml" | "yml" => "yaml",
                "toml" => "toml",
                "xml" | "svg" | "xsl" => "xml",
                "md" | "markdown" | "mdown" | "mkd" => "markdown",
                "sql" => "sql",
                "dockerfile" => "dockerfile",
                "cmake" => "cmake",
                "mk" => "make",
                "tf" | "tfvars" | "hcl" => "hcl",
                // WESL is WGSL with imports (and more): one grammar for both.
                "wgsl" | "wesl" => "wesl",
                other => LANGUAGES.iter().copied().find(|l| *l == other)?,
            }
        }
    };
    LANGUAGES.iter().copied().find(|name| *name == detected)
}

pub(crate) struct GrammarSource {
    pub language: Language,
    pub highlights: String,
    pub injections: String,
    pub locals: &'static str,
}
pub(crate) fn grammar(name: &str) -> Option<GrammarSource> {
    macro_rules! sources { ($($name:literal => $module:ident),* $(,)?) => { match name {
        $($name => Some(GrammarSource {
            language: bedtime_grammars::$module::language().into(),
            highlights: bedtime_grammars::$module::HIGHLIGHTS_QUERY.into(),
            injections: bedtime_grammars::$module::INJECTIONS_QUERY.into(),
            locals: bedtime_grammars::$module::LOCALS_QUERY,
        }),)*
        "markdown_inline" => Some(GrammarSource {
            language: bedtime_grammars::markdown_inline::language().into(),
            highlights: bedtime_grammars::markdown_inline::HIGHLIGHTS_QUERY.into(),
            injections: bedtime_grammars::markdown_inline::INJECTIONS_QUERY.into(), locals: "",
        }),
        _ => None,
    } }; }
    let mut source = sources!(
        "rust" => rust,
        "c" => c,
        "cpp" => cpp,
        "c-sharp" => c_sharp,
        "java" => java,
        "go" => go,
        "swift" => swift,
        "kotlin" => kotlin,
        "dart" => dart,
        "python" => python,
        "ruby" => ruby,
        "php" => php,
        "lua" => lua,
        "bash" => bash,
        "powershell" => powershell,
        "javascript" => javascript,
        "typescript" => typescript,
        "tsx" => tsx,
        "html" => html,
        "css" => css,
        "json" => json,
        "yaml" => yaml,
        "toml" => toml,
        "xml" => xml,
        "markdown" => markdown,
        "sql" => sql,
        "dockerfile" => dockerfile,
        "cmake" => cmake,
        "make" => make,
        "hcl" => hcl,
        "wesl" => wesl,
    )?;
    if name == "markdown" {
        source.injections.push_str(
            "\n((inline) @injection.content (#set! injection.language \"markdown_inline\"))",
        );
    }
    if name == "cmake" {
        source.highlights = source
            .highlights
            .replace("#lua-match?", "#match?")
            .replace("^[%u@][%u%d_]+$", "^[A-Z@][A-Z0-9_]+$");
    }
    if name == "rust" {
        source.highlights.push_str(RUST_ADDITIONS);
    }
    if name == "kotlin" {
        // The whole primary constructor as `constructor` hides the types in
        // its parameters (`(val api: Api)`).
        source.highlights = source.highlights.replace("(primary_constructor) @constructor", "");
        source.highlights.push_str(KOTLIN_ADDITIONS);
    }
    Some(source)
}

/// Rust's fields as instance properties, as Kotlin's are (themes colour
/// a struct's fields as IntelliJ colours them, not as any property); a
/// method call stays a method call.
const RUST_ADDITIONS: &str = r#"
(field_declaration
  name: (field_identifier) @property.instance)
(field_initializer
  field: (field_identifier) @property.instance)
(shorthand_field_initializer
  (identifier) @property.instance)
(field_expression
  field: (field_identifier) @property.instance)
(call_expression
  function: (field_expression
    field: (field_identifier) @function.method.call))
"#;

const KOTLIN_ADDITIONS: &str = r#"
(package_header
  (identifier
    (simple_identifier) @module))

(import_header
  (identifier
    (simple_identifier) @type @_import)
  (import_alias
    (type_identifier) @type.definition)?
  (#match? @_import "^[A-Z]"))

(import_header
  (identifier
    (simple_identifier) @function @_import .)
  (import_alias
    (type_identifier) @function)?
  (#match? @_import "^[a-z]"))

(wildcard_import) @character.special

(callable_reference
  (simple_identifier) @function.call)

(interpolated_identifier) @variable

; A function's name, also after its annotations and modifiers (the
; grammar's own query only takes it as the first child).
(function_declaration
  (simple_identifier) @function)

; An interface's name where it's declared.
(class_declaration
  "interface"
  (type_identifier) @type.interface)

; What IntelliJ's Kotlin colours apart, as finer captures (themes without
; them show the role: property, parameter, function call, attribute).
; A property read through something: `user.id`, `it.url`.
(navigation_suffix
  (simple_identifier) @property.instance)
(class_parameter
  (simple_identifier) @property.instance)
(class_body
  (property_declaration
    (variable_declaration
      (simple_identifier) @property.instance)))

; ...unless it's called: `user.save()`.
(call_expression
  (navigation_expression
    (navigation_suffix
      (simple_identifier) @function.method.call) .))

; `id = user.id` in a call's arguments.
(value_argument
  (simple_identifier) @variable.parameter.named
  .
  "=")

; A call without a receiver: a top-level (or composable) function's.
(call_expression
  .
  (simple_identifier) @function.call.package)

; `it` is the lambda's parameter, not a keyword.
((simple_identifier) @variable.parameter
  (#eq? @variable.parameter "it"))

(annotation) @attribute.annotation
(annotation
  (user_type
    (type_identifier) @attribute.annotation))
(annotation
  (constructor_invocation
    (user_type
      (type_identifier) @attribute.annotation)))
"#;

/// How a language writes comments: a line comment's start, and a block
/// comment's start and end (as VS Code's language configurations do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommentTokens {
    pub line: Option<&'static str>,
    pub block: Option<(&'static str, &'static str)>,
}

/// The comment tokens of one of `LANGUAGES` (none for JSON).
pub fn comment_tokens(language: &str) -> Option<CommentTokens> {
    const C: Option<(&str, &str)> = Some(("/*", "*/"));
    const MARKUP: Option<(&str, &str)> = Some(("<!--", "-->"));
    let (line, block) = match language {
        "rust" | "c" | "cpp" | "c-sharp" | "java" | "go" | "swift" | "kotlin" | "dart"
        | "javascript" | "typescript" | "tsx" | "php" | "wesl" => (Some("//"), C),
        "python" => (Some("#"), Some(("\"\"\"", "\"\"\""))),
        "ruby" | "bash" | "yaml" | "toml" | "dockerfile" | "make" => (Some("#"), None),
        "powershell" => (Some("#"), Some(("<#", "#>"))),
        "cmake" => (Some("#"), Some(("#[[", "]]"))),
        "hcl" => (Some("#"), C),
        "lua" => (Some("--"), Some(("--[[", "]]"))),
        "sql" => (Some("--"), C),
        "css" => (None, C),
        "html" | "xml" | "markdown" => (None, MARKUP),
        _ => return None,
    };
    Some(CommentTokens { line, block })
}
