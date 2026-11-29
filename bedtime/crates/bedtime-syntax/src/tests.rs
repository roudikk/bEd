use super::*;
use crate::analysis::Backend;
use std::{
    thread,
    time::{Duration, Instant},
};

const FIXTURES: &[(&str, &str)] = &[
    (
        "rust",
        "struct Cat {\n name: String,\n}\nimpl Cat {\n fn greet(&self) {\n println!(\"hi\");\n }\n}\n",
    ),
    ("c", "int greet(void) {\n return 42;\n}\n"),
    (
        "cpp",
        "class Cat {\n public: int greet() {\n return 42;\n }\n};\n",
    ),
    (
        "c-sharp",
        "class Cat {\n public int Greet() {\n return 42;\n }\n}\n",
    ),
    (
        "java",
        "class Cat {\n public int greet() {\n return 42;\n }\n}\n",
    ),
    ("go", "package main\nfunc greet() int {\n return 42\n}\n"),
    ("swift", "class Cat {\n func greet() {\n print(42)\n }\n}\n"),
    (
        "kotlin",
        "class Cat {\n fun greet() {\n println(42)\n }\n}\n",
    ),
    ("dart", "class Cat {\n int greet() {\n return 42;\n }\n}\n"),
    ("python", "class Cat:\n def greet(self):\n  return 42\n"),
    ("ruby", "class Cat\n def greet\n  42\n end\nend\n"),
    (
        "php",
        "<?php\nclass Cat {\n function greet() {\n return 42;\n }\n}\n",
    ),
    ("lua", "function greet()\n return 42\nend\n"),
    ("bash", "greet() {\n echo 42\n}\n"),
    ("powershell", "function Get-Cat {\n Write-Output 42\n}\n"),
    ("javascript", "function greet() {\n return 42;\n}\n"),
    (
        "typescript",
        "interface Cat {\n name: string;\n}\nfunction greet(): number {\n return 42;\n}\n",
    ),
    ("tsx", "function Cat() {\n return <div>Cat</div>;\n}\n"),
    (
        "html",
        "<html>\n<body>\n<script>const value = 42;</script>\n<style>body { color: red; }</style>\n</body>\n</html>\n",
    ),
    ("css", ".cat {\n color: red;\n}\n"),
    ("json", "{\n \"cat\": {\n  \"age\": 42\n }\n}\n"),
    ("yaml", "cat:\n name: Momo\n age: 42\n"),
    ("toml", "[cat]\nname = \"Momo\"\nage = 42\n"),
    ("xml", "<cats>\n<cat age=\"42\">\nMomo\n</cat>\n</cats>\n"),
    (
        "markdown",
        "# Cats\n\n**bold** and *emphasis*\n\n```rust\nfn greet() { let age = 42; }\n```\n",
    ),
    (
        "sql",
        "CREATE TABLE cats (\n name TEXT,\n age INTEGER\n);\n",
    ),
    (
        "dockerfile",
        "FROM alpine AS cats\nRUN echo cats \\\n && echo 42\n",
    ),
    (
        "cmake",
        "function(greet)\n message(STATUS \"cats\")\nendfunction()\n",
    ),
    ("make", "greet:\n\techo cats\n\techo 42\n"),
    ("hcl", "resource \"cat\" \"momo\" {\n age = 42\n}\n"),
    (
        "wesl",
        "import package::cats::Cat;\nstruct Cat {\n age: u32,\n}\n@fragment\nfn main() -> @location(0) vec4f {\n return vec4f(1.0);\n}\n",
    ),
];
fn key(revision: u64) -> ObservationKey {
    ObservationKey {
        source: 1,
        revision,
        language_generation: 0,
    }
}
fn analyze(
    backend: &mut Backend,
    language: &'static str,
    text: &str,
    revision: u64,
    base: Option<u64>,
) -> Observation {
    backend
        .analyze(
            key(revision),
            language,
            Arc::new(text.to_string()),
            base,
            &|| false,
        )
        .unwrap_or_else(|e| panic!("{language}: {e:?}"))
}
#[test]
fn selected_languages_contribute_highlights_folds_and_outlines() {
    assert_eq!(FIXTURES.len(), LANGUAGES.len());
    let mut backend = Backend::default();
    for &(language, text) in FIXTURES {
        let observation = analyze(&mut backend, language, text, 0, None);
        assert!(
            !observation.highlights.is_empty(),
            "{language}: no highlights"
        );
        assert!(
            !observation.folds.is_empty(),
            "{language}: no folds: {}",
            observation.tree.root_node().to_sexp()
        );
        assert!(
            !observation.outline.is_empty(),
            "{language}: no outline: {}",
            observation.tree.root_node().to_sexp()
        );
        for pair in observation.highlights.windows(2) {
            assert!(pair[0].range.end <= pair[1].range.start);
        }
        for (i, node) in observation.outline.iter().enumerate() {
            assert!(node.parent.is_none_or(|parent| parent < i));
        }
    }
}
#[test]
fn incremental_equals_fresh_for_unicode_newlines_and_multiple_changes() {
    let mut backend = Backend::default();
    for (language, before) in FIXTURES.iter().copied() {
        let _ = analyze(&mut backend, language, before, 0, None);
        for (revision, after) in [
            format!("\n{before}"),
            before.replace("42", "123"),
            before.replace("Cat", "Café"),
            before.replace('\n', "\r\n"),
            before.replace('\n', "\r"),
            before.to_owned(),
        ]
        .iter()
        .enumerate()
        {
            let incremental = analyze(
                &mut backend,
                language,
                after,
                revision as u64 + 1,
                Some(revision as u64),
            );
            assert!(incremental.incremental);
            let fresh = analyze(
                &mut Backend::default(),
                language,
                after,
                revision as u64 + 1,
                None,
            );
            assert_eq!(
                incremental.tree.root_node().to_sexp(),
                fresh.tree.root_node().to_sexp(),
                "{language}"
            );
            assert_eq!(incremental.highlights, fresh.highlights, "{language}");
            assert_eq!(incremental.folds, fresh.folds, "{language}");
            assert_eq!(incremental.outline, fresh.outline, "{language}");
        }
        assert!(!analyze(&mut backend, language, before, 99, None).incremental);
    }
}
#[test]
fn html_and_markdown_injections_preserve_child_language_roles() {
    let mut backend = Backend::default();
    for (language, text, token) in [
        ("html", FIXTURES[18].1, "const"),
        ("markdown", FIXTURES[24].1, "fn"),
    ] {
        let observation = analyze(&mut backend, language, text, 0, None);
        let start = text.find(token).unwrap();
        assert!(
            observation
                .highlights_in(start..start + token.len())
                .iter()
                .any(|s| s.capture.starts_with("keyword")),
            "{language}: missing keyword {token}"
        );
    }
    let text = FIXTURES[24].1;
    let observation = analyze(&mut backend, "markdown", text, 0, None);
    let start = text.find("**bold**").unwrap();
    assert!(
        observation
            .highlights_in(start..start + 8)
            .iter()
            .any(|s| s.capture.as_ref() == "text.strong")
    );
}
fn ready(session: &mut AnalysisSession) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        session.poll();
        if session.status() != &AnalysisStatus::Pending {
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}
#[test]
fn newest_request_language_changes_limits_and_retirement() {
    let mut session = AnalysisSession::new();
    session.request(Arc::new("fn old() {}".to_string()), 0, "rust", None);
    session.request(
        Arc::new("def newest():\n return 1\n".to_string()),
        1,
        "python",
        None,
    );
    assert!(session.observation().is_none());
    ready(&mut session);
    let observation = session.observation().unwrap().clone();
    assert_eq!(observation.language, "python");
    assert_eq!(observation.key.revision, 1);
    assert!(observation.outline.iter().any(|n| n.label == "newest"));
    session.request(Arc::new("".to_string()), 1, "rust", None);
    assert!(session.observation().is_none());
    ready(&mut session);
    assert_ne!(
        session.observation().unwrap().key.language_generation,
        observation.key.language_generation
    );
    session.request(Arc::new("".to_string()), 2, "text", None);
    assert_eq!(session.status(), &AnalysisStatus::Unsupported);
    session.request(Arc::new("x".repeat(MAX_SOURCE_BYTES + 1)), 3, "rust", None);
    assert!(matches!(session.status(), AnalysisStatus::Limited(_)));
    let (session, worker) = AnalysisSession::with_worker();
    drop(session);
    let start = Instant::now();
    worker.run(|| false);
    assert!(start.elapsed() < Duration::from_millis(100));
}
#[test]
fn aliases_are_limited_to_the_bundle() {
    for (path, language) in [
        ("a.rs", "rust"),
        ("a.jsx", "javascript"),
        ("CMakeLists.txt", "cmake"),
        ("/tmp/Makefile", "make"),
        ("Dockerfile", "dockerfile"),
        ("python3", "python"),
        ("C#", "c-sharp"),
    ] {
        assert_eq!(language_name(path), Some(language));
    }
    assert_eq!(language_name("zig"), None);
}

#[test]
fn local_bindings_override_builtin_predicates_and_combined_injections_keep_structure() {
    let text = "console; function f(console) { return console; }\nconst page = html`<div>${value}<span>cat</span></div>`;\n";
    let observation = analyze(&mut Backend::default(), "javascript", text, 0, None);
    let occurrences: Vec<_> = text.match_indices("console").map(|(at, _)| at).collect();
    assert!(
        observation
            .highlights_in(occurrences[0]..occurrences[0] + 7)
            .iter()
            .any(|s| s.capture.as_ref() == "variable.builtin")
    );
    assert!(
        !observation
            .highlights_in(occurrences[2]..occurrences[2] + 7)
            .iter()
            .any(|s| s.capture.as_ref() == "variable.builtin")
    );
    let at = text.find("span>").unwrap();
    assert!(
        observation
            .highlights_in(at..at + 4)
            .iter()
            .any(|s| s.capture.starts_with("tag"))
    );
}

#[test]
#[ignore = "Explicit analysis timing and resident-memory fixture"]
fn analysis_measurement() {
    let text = "fn cat() {\n let age=42;\n println!(\"{}\",age);\n}\n".repeat(2000);
    let mut backend = Backend::default();
    let first = analyze(&mut backend, "rust", &text, 0, None);
    let mut next = text.clone();
    next.insert(next.find("42").unwrap(), '1');
    let second = analyze(&mut backend, "rust", &next, 1, Some(0));
    let start = Instant::now();
    for _ in 0..100_000 {
        std::hint::black_box(second.highlights_in(100..500));
    }
    eprintln!(
        "bytes={} initial={:?} incremental={:?} highlights={} folds={} outline={} lookup_100k={:?}",
        text.len(),
        first.elapsed,
        second.elapsed,
        second.highlights.len(),
        second.folds.len(),
        second.outline.len(),
        start.elapsed()
    );
}

#[test]
fn malformed_source_reports_failure_and_new_requests_can_recover() {
    struct Invalid;
    impl Source for Invalid {
        fn len(&self) -> usize {
            1
        }
        fn chunk(&self, _: usize) -> &[u8] {
            &[255]
        }
    }
    let mut session = AnalysisSession::new();
    session.request(Arc::new(Invalid), 0, "rust", None);
    ready(&mut session);
    assert!(matches!(session.status(), AnalysisStatus::Failed(_)));
    assert!(session.observation().is_none());
    session.request(Arc::new("fn cat() {".to_string()), 1, "rust", None);
    ready(&mut session);
    assert_eq!(session.status(), &AnalysisStatus::Ready);
    assert!(session.observation().unwrap().tree.root_node().has_error());
}

#[test]
fn a_files_imports_are_one_fold() {
    let mut backend = Backend::default();
    let kotlin = "package a.b\n\nimport a.One\nimport a.Two\n// why\nimport a.Three\nimport a.Four\n\n// About main.\nfun main() {\n    println(1)\n}\n";
    let observation = analyze(&mut backend, "kotlin", kotlin, 0, None);
    let imports = observation.imports.clone().unwrap_or_else(|| {
        panic!("no imports: {}", observation.tree.root_node().to_sexp())
    });
    assert_eq!((imports.start_line, imports.end_line), (2, 6));
    assert!(kotlin[imports.range.clone()].starts_with("import a.One"));
    assert!(kotlin[imports.range.clone()].ends_with("import a.Four"));
    assert!(observation.folds.contains(&imports));

    let rust = "use a::b;\nuse c::{\n    d,\n    e,\n};\n\nfn main() {}\n";
    let observation = analyze(&mut backend, "rust", rust, 0, None);
    let imports = observation.imports.clone().expect("rust imports");
    assert_eq!((imports.start_line, imports.end_line), (0, 4));
    // One import line isn't a fold.
    let observation = analyze(&mut backend, "rust", "use a::b;\nfn main() {}\n", 0, None);
    assert!(observation.imports.is_none());
    // Documented re-exports aren't imports to fold away (a lib.rs).
    let lib = "use a::b;\n/// The app.\npub use c::d;\n/// More.\npub use e::f;\npub use g::h;\npub use i::j;\n";
    let observation = analyze(&mut backend, "rust", lib, 0, None);
    assert!(observation.imports.is_none(), "{:?} {}", observation.imports, observation.tree.root_node().to_sexp());
}
/// How long analysis takes on a big Kotlin file, fresh and after a one-byte
/// edit: `cargo test --release -p bedtime-syntax analysis_time -- --ignored --nocapture`.
#[test]
#[ignore]
fn analysis_time_on_a_big_kotlin_file() {
    let one = std::env::var("BED_SYNTAX_SAMPLE")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_else(|| FIXTURES.iter().find(|(l, _)| *l == "kotlin").unwrap().1.repeat(40));
    let lines = one.lines().count().max(1);
    let text = one.repeat(5000 / lines + 1);
    let mut backend = Backend::default();
    let fresh = analyze(&mut backend, "kotlin", &text, 0, None);
    let middle = text.len() / 2;
    let middle = (middle..).find(|i| text.is_char_boundary(*i)).unwrap();
    let edited = format!("{}x{}", &text[..middle], &text[middle..]);
    let again = analyze(&mut backend, "kotlin", &edited, 1, Some(0));
    println!(
        "{} lines, {} KB: fresh {:?}, after a keystroke {:?} (incremental {}), {} highlights",
        text.lines().count(),
        text.len() / 1024,
        fresh.elapsed,
        again.elapsed,
        again.incremental,
        again.highlights.len()
    );
}

/// The capture of the first highlight covering `word`'s `nth` occurrence.
fn capture_of(observation: &Observation, text: &str, word: &str, nth: usize) -> String {
    let at = text.match_indices(word).nth(nth).unwrap_or_else(|| panic!("{word}")).0;
    observation
        .highlights_in(at..at + word.len())
        .first()
        .map(|h| h.capture.to_string())
        .unwrap_or_default()
}

#[test]
fn calls_and_declarations_are_told_apart_in_every_language() {
    let rust = "/// Doc.\nfn greet(cat: Cat) -> u32 {\n    helper();\n    cat.purr();\n    Cat::make();\n    self.x;\n    42\n}\nstruct S<T> { t: T }\nenum Mood { Happy }\nconst LIMIT: u32 = 1;\nfn f() { 'outer: loop { break 'outer; } }\n";
    let observation = analyze(&mut Backend::default(), "rust", rust, 0, None);
    let capture = |word, nth| capture_of(&observation, rust, word, nth);
    assert_eq!(capture("greet", 0), "function.declaration");
    assert_eq!(capture("helper", 0), "function.call");
    assert_eq!(capture("purr", 0), "function.method.call");
    assert_eq!(capture("make", 0), "function.call");
    assert_eq!(capture("self", 0), "variable.builtin.self");
    // Fields as Kotlin's properties are; a method stays a method.
    assert_eq!(capture("x;", 0), "property.instance");
    assert_eq!(capture("t: T", 0), "property.instance");
    assert_eq!(capture("/// Doc.", 0), "comment.documentation");
    assert_eq!(capture("42", 0), "number");
    assert_eq!(capture("Happy", 0), "constructor.enum_member");
    assert_eq!(capture("LIMIT", 0), "constant");
    assert_eq!(capture("outer", 0), "label");

    let kotlin = "/** Doc. */\nfun greet(cat: Cat) {\n    helper()\n    cat.purr()\n    this.x\n    return cat.name.uppercase()\n}\nenum class Color { RED }\nclass Box<T>\n// plain\n";
    let observation = analyze(&mut Backend::default(), "kotlin", kotlin, 0, None);
    let capture = |word, nth| capture_of(&observation, kotlin, word, nth);
    assert_eq!(capture("greet", 0), "function.declaration");
    // A call without a receiver: a top-level function's, as IntelliJ tells.
    assert_eq!(capture("helper", 0), "function.call.package");
    assert_eq!(capture("purr", 0), "function.method.call");
    assert_eq!(capture("this", 0), "variable.builtin.self");
    // Inside a `return`, too.
    assert_eq!(capture("uppercase", 0), "function.method.call");
    assert_eq!(capture("RED", 0), "constant.enum_member");
    let named = "fun f(user: User) {
    save(id = user.id, rows.map { it.url })
    @Composable fun g() {}
}
";
    let finer = analyze(&mut Backend::default(), "kotlin", named, 0, None);
    let named_capture = |word, nth| capture_of(&finer, named, word, nth);
    assert_eq!(named_capture("id", 0), "variable.parameter.named");
    assert_eq!(named_capture("id", 1), "property.instance");
    assert_eq!(named_capture("it", 0), "variable.parameter");
    assert_eq!(named_capture("url", 0), "property.instance");
    assert_eq!(named_capture("Composable", 0), "attribute.annotation");
    // A function's name after its annotations, as without.
    assert_eq!(named_capture("g", 0), "function.declaration");
    let types = "interface Api
class Use(private val api: Api) : Api
fun f(x: Api): Api = x
";
    let typed = analyze(&mut Backend::default(), "kotlin", types, 0, None);
    let type_capture = |word, nth| capture_of(&typed, types, word, nth);
    assert_eq!(type_capture("Api", 0), "type.interface");
    for nth in 1..5 {
        assert_eq!(type_capture("Api", nth), "type", "Api #{nth}");
    }
    assert_eq!(capture("/** Doc. */", 0), "comment.documentation");
    assert_eq!(capture("// plain", 0), "comment");
}

/// How long analysing a real file takes, the first time (the language's
/// queries compiled) and again: `BED_ANALYSIS_FILE=<file.kt> cargo test -p
/// bedtime-syntax analysis_speed -- --ignored --nocapture`.
#[test]
#[ignore]
fn analysis_speed() {
    let path = std::env::var("BED_ANALYSIS_FILE").expect("BED_ANALYSIS_FILE");
    let text = std::fs::read_to_string(&path).unwrap();
    let language = crate::language_name(&path).unwrap();
    for run in 0..3 {
        let mut backend = Backend::default();
        if run == 2 {
            // Queries already compiled.
            let _ = analyze(&mut backend, language, &text, 0, None);
        }
        let start = std::time::Instant::now();
        let queries = std::time::Instant::now();
        let _ = backend.queries(language).is_ok();
        let queries = queries.elapsed();
        let observation = analyze(&mut backend, language, &text, 1, None);
        println!(
            "run {run}: {:?} in all ({:?} compiling queries), {} highlights",
            start.elapsed(),
            queries,
            observation.highlights.len()
        );
    }
}
