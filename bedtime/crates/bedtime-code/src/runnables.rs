//! What in a file can run, as IntelliJ's gutter shows it: a `main`, a
//! test, a class (or module) of tests. Found from the text alone, line by
//! line, so it's there as soon as a file opens; runners (Gradle's, Cargo's)
//! run them and report test results back (`TestResults`), which the gutter
//! then shows instead of the run icon.
use bedtime_ui::{UiContext, egui, theme::color};
use bedtime_workbench::{BedtimeWorldExt as _, Panel, PathOptions, Place, Placement};
use bevy::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Something to run, at a line (from 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runnable {
    pub line: usize,
    pub kind: RunnableKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunnableKind {
    /// A program's `main`.
    Main,
    /// One test: `class` (qualified, with the package) is Kotlin's; Rust's
    /// tests have their module path in `name`'s place instead (`tests::it`).
    Test { class: Option<String>, name: String },
    /// Every test in a class (Kotlin) or module (Rust's `mod tests`).
    Tests { class: String },
}

impl Runnable {
    /// How the gutter's menu names it: "Run 'it'".
    pub fn title(&self) -> String {
        match &self.kind {
            RunnableKind::Main => "Run 'main'".to_owned(),
            RunnableKind::Test { name, .. } => {
                format!("Run '{}'", name.rsplit("::").next().unwrap_or(name))
            }
            RunnableKind::Tests { class } => {
                format!("Run '{}'", class.rsplit(['.', ':']).next().unwrap_or(class))
            }
        }
    }
}

/// Run `runnable` of `file`: a runner that knows the file's build reads it.
#[derive(Message, Clone, Debug)]
pub struct RunRequest {
    pub file: PathBuf,
    pub runnable: Runnable,
    /// Run with Coverage: its report read after (a runner that can't, skips it).
    pub coverage: bool,
}

impl Runnable {
    /// Tests, which can run with coverage.
    pub fn is_test(&self) -> bool {
        matches!(self.kind, RunnableKind::Test { .. } | RunnableKind::Tests { .. })
    }
}

/// How a test went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestOutcome {
    Passed,
    Failed(String),
    Skipped,
}

/// Each file's tests, as last run: by the test's name (a function's), and
/// its class or module (`""` for none).
#[derive(Resource, Default)]
pub struct TestResults {
    pub files: HashMap<PathBuf, HashMap<String, TestOutcome>>,
    /// Each file as its runner named it (not the key's spelling), and the
    /// order they were run in: the last first.
    shown: Vec<PathBuf>,
    /// Counts changes: a run recorded or forgotten.
    generation: u64,
}

/// A file's key, however it's spelled: Windows's verbatim `\\?\C:\...` and
/// plain `C:\...` (in any case) are the same file.
fn key(file: &Path) -> PathBuf {
    let text = file.to_string_lossy();
    let plain = text.strip_prefix(r"\\?\").unwrap_or(&text);
    if cfg!(windows) {
        PathBuf::from(plain.replace('/', "\\").to_lowercase())
    } else {
        PathBuf::from(plain)
    }
}

impl TestResults {
    /// Record how the tests of `file` went: `(name, outcome)`.
    pub fn record(&mut self, file: &Path, tests: impl IntoIterator<Item = (String, TestOutcome)>) {
        self.files.entry(key(file)).or_default().extend(tests);
        self.generation += 1;
        self.shown.retain(|shown| key(shown) != key(file));
        self.shown.insert(0, file.to_owned());
    }

    /// Forget how `names` (all of the file's, with `None`) went: they're
    /// running again.
    pub fn forget(&mut self, file: &Path, names: Option<&[String]>) {
        self.generation += 1;
        if let Some(tests) = self.files.get_mut(&key(file)) {
            match names {
                Some(names) => tests.retain(|name, _| !names.contains(name)),
                None => tests.clear(),
            }
        }
    }

    /// How a runnable last went: a test's own outcome, a class's from its
    /// tests (failed if any did).
    pub fn outcome(&self, file: &Path, runnable: &Runnable, all: &[Runnable]) -> Option<TestOutcome> {
        let tests = self.files.get(&key(file))?;
        match &runnable.kind {
            RunnableKind::Main => None,
            RunnableKind::Test { name, .. } => tests.get(name).cloned(),
            RunnableKind::Tests { .. } => {
                // Failed if one did; passed once every one has.
                let outcomes: Vec<Option<&TestOutcome>> = all
                    .iter()
                    .filter_map(|other| match &other.kind {
                        RunnableKind::Test { name, .. } => Some(tests.get(name)),
                        _ => None,
                    })
                    .collect();
                if outcomes
                    .iter()
                    .any(|outcome| matches!(outcome, Some(TestOutcome::Failed(_))))
                {
                    return Some(TestOutcome::Failed("A test failed".into()));
                }
                if outcomes.is_empty() || outcomes.iter().any(Option::is_none) {
                    return None;
                }
                Some(
                    if outcomes.iter().all(|outcome| *outcome == Some(&TestOutcome::Passed)) {
                        TestOutcome::Passed
                    } else {
                        TestOutcome::Skipped
                    },
                )
            }
        }
    }
}

/// What can run in `text`, a `language` file (Kotlin, Java, Rust).
pub fn find(language: &str, text: &str) -> Vec<Runnable> {
    match language {
        "kotlin" | "java" => jvm(text),
        "rust" => rust(text),
        _ => Vec::new(),
    }
}

/// The word after `keyword ` on `line` (a name: letters, digits, `_`, or
/// Kotlin's backticked names).
fn name_after<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let at = line.find(keyword)?;
    let rest = line[at + keyword.len()..].trim_start();
    if let Some(quoted) = rest.strip_prefix('`') {
        return quoted.split('`').next();
    }
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn jvm(text: &str) -> Vec<Runnable> {
    let package = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("package "))
        .map(|package| package.trim().trim_end_matches(';').to_owned());
    let qualify = |name: &str| match &package {
        Some(package) => format!("{package}.{name}"),
        None => name.to_owned(),
    };
    let mut found = Vec::new();
    // Classes declared so far, with the depth of braces they open at.
    let mut classes: Vec<(usize, String, usize)> = Vec::new();
    let mut depth = 0usize;
    let mut test_next = false;
    for (index, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("").trim();
        if code.starts_with("@Test") || code.starts_with("@org.junit") && code.contains("Test") {
            test_next = true;
        }
        let declares = |keyword: &str| {
            code.split_whitespace().any(|word| word == keyword)
                && name_after(code, &format!("{keyword} ")).is_some()
        };
        if declares("class") || declares("object") {
            let keyword = if declares("class") { "class " } else { "object " };
            if let Some(name) = name_after(code, keyword) {
                let outer = classes.last().map(|(_, outer, _)| outer.clone());
                let class = match outer {
                    Some(outer) => format!("{outer}${name}"),
                    None => qualify(name),
                };
                classes.push((index, class, depth));
            }
        }
        if declares("fun") || code.contains(" void ") && code.contains('(') && test_next {
            let name = name_after(code, "fun ").or_else(|| {
                code.split('(')
                    .next()
                    .and_then(|head| head.split_whitespace().last())
            });
            if let Some(name) = name {
                if test_next {
                    found.push(Runnable {
                        line: index,
                        kind: RunnableKind::Test {
                            class: classes.last().map(|(_, class, _)| class.clone()),
                            name: name.to_owned(),
                        },
                    });
                } else if name == "main" && classes.is_empty() {
                    found.push(Runnable {
                        line: index,
                        kind: RunnableKind::Main,
                    });
                }
                test_next = false;
            }
        }
        for c in code.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    // Back to the depth a class was declared at: it's ended.
                    while classes.last().is_some_and(|(_, _, at)| *at >= depth) {
                        classes.pop();
                    }
                }
                _ => {}
            }
        }
        // A class without a body ends with its line.
        if classes
            .last()
            .is_some_and(|(at, _, opened)| *at == index && *opened == depth)
        {
            classes.pop();
        }
    }
    // A class holding tests can run them all.
    let mut holders: Vec<(usize, String)> = Vec::new();
    for runnable in &found {
        if let RunnableKind::Test {
            class: Some(class), ..
        } = &runnable.kind
            && !holders.iter().any(|(_, held)| held == class)
        {
            holders.push((0, class.clone()));
        }
    }
    for (_, class) in holders {
        let simple = class.rsplit(['.', '$']).next().unwrap_or(&class).to_owned();
        let line = text.lines().position(|line| {
            let code = line.trim();
            (code.contains("class ") || code.contains("object "))
                && (name_after(code, "class ") == Some(&simple)
                    || name_after(code, "object ") == Some(&simple))
        });
        if let Some(line) = line {
            found.push(Runnable {
                line,
                kind: RunnableKind::Tests { class },
            });
        }
    }
    found.sort_by_key(|runnable| runnable.line);
    found
}

fn rust(text: &str) -> Vec<Runnable> {
    let mut found = Vec::new();
    let mut test_next = false;
    let mut test_module = false;
    let mut modules: Vec<(String, usize)> = Vec::new();
    let mut depth = 0usize;
    for (index, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("").trim();
        if code.starts_with("#[test]")
            || code.starts_with("#[tokio::test")
            || code.starts_with("#[bevy::test")
        {
            test_next = true;
        }
        if code.starts_with("#[cfg(test)]") {
            test_module = true;
        }
        if let Some(name) = code
            .strip_prefix("pub ")
            .unwrap_or(code)
            .strip_prefix("mod ")
            .and_then(|_| name_after(code, "mod "))
            && code.contains('{')
        {
            let path = match modules.last() {
                Some((outer, _)) => format!("{outer}::{name}"),
                None => name.to_owned(),
            };
            if test_module {
                found.push(Runnable {
                    line: index,
                    kind: RunnableKind::Tests {
                        class: path.clone(),
                    },
                });
            }
            modules.push((path, depth));
            test_module = false;
        }
        if code.contains("fn ")
            && let Some(name) = name_after(code, "fn ")
        {
            if test_next {
                let path = match modules.last() {
                    Some((module, _)) => format!("{module}::{name}"),
                    None => name.to_owned(),
                };
                found.push(Runnable {
                    line: index,
                    kind: RunnableKind::Test {
                        class: None,
                        name: path,
                    },
                });
            } else if name == "main" && modules.is_empty() && depth == 0 {
                found.push(Runnable {
                    line: index,
                    kind: RunnableKind::Main,
                });
            }
            test_next = false;
        }
        for c in code.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    while modules.last().is_some_and(|(_, at)| *at >= depth) {
                        modules.pop();
                    }
                }
                _ => {}
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kotlin_tests_classes_and_main_are_found() {
        let text = "package a.b\n\nimport kotlin.test.Test\n\nclass ThingTest {\n    @Test\n    fun adds() {\n        assertEquals(2, 1 + 1)\n    }\n\n    @Test fun `has spaces`() {}\n}\n\nfun main() {\n    println(1)\n}\n";
        let found = find("kotlin", text);
        assert_eq!(
            found,
            [
                Runnable {
                    line: 4,
                    kind: RunnableKind::Tests {
                        class: "a.b.ThingTest".into()
                    }
                },
                Runnable {
                    line: 6,
                    kind: RunnableKind::Test {
                        class: Some("a.b.ThingTest".into()),
                        name: "adds".into()
                    }
                },
                Runnable {
                    line: 10,
                    kind: RunnableKind::Test {
                        class: Some("a.b.ThingTest".into()),
                        name: "has spaces".into()
                    }
                },
                Runnable {
                    line: 13,
                    kind: RunnableKind::Main
                },
            ]
        );
    }

    #[test]
    fn rust_tests_modules_and_main_are_found() {
        let text = "fn main() {\n    run();\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn it_works() {\n        assert!(true);\n    }\n}\n";
        let found = find("rust", text);
        assert_eq!(
            found,
            [
                Runnable {
                    line: 0,
                    kind: RunnableKind::Main
                },
                Runnable {
                    line: 5,
                    kind: RunnableKind::Tests {
                        class: "tests".into()
                    }
                },
                Runnable {
                    line: 9,
                    kind: RunnableKind::Test {
                        class: None,
                        name: "tests::it_works".into()
                    }
                },
            ]
        );
    }

    #[test]
    fn a_failure_says_its_message_values_and_trace() {
        let junit = "org.opentest4j.AssertionFailedError: expected: <2> but was: <3>
	at app//org.junit.Assert.fail(Assert.java:89)
	at app//com.foo.BarTest.baz(BarTest.kt:42)
";
        let failure = Failure::parse(junit);
        assert_eq!(failure.message, ["org.opentest4j.AssertionFailedError: expected: <2> but was: <3>"]);
        assert_eq!(failure.values, Some(("2".into(), "3".into())));
        assert_eq!(failure.trace.len(), 2);
        let (range, location) = trace_location(&failure.trace[1]).unwrap();
        assert_eq!(&failure.trace[1][range], "BarTest.kt:42");
        assert_eq!(
            location,
            TraceLocation::Jvm {
                class: "com.foo.BarTest".into(),
                file: "BarTest.kt".into(),
                line: 42
            }
        );
        let kotlin = Failure::parse("java.lang.AssertionError: Expected <4>, actual <3>.
	at kotlin.test.AssertionsKt.assertEquals(Unknown Source)");
        assert_eq!(kotlin.values, Some(("4".into(), "3".into())));
        assert_eq!(kotlin.trace.len(), 1);
        assert_eq!(trace_location(&kotlin.trace[0]), None);
        let junit4 = Failure::parse("expected:<[a]b> but was:<[c]b>");
        assert_eq!(junit4.values, Some(("[a]b".into(), "[c]b".into())));
    }

    #[test]
    fn a_rust_panic_points_at_its_line() {
        let panic = "thread 'tests::breaks' panicked at src/lib.rs:16:9:
assertion `left == right` failed
  left: 3
 right: 4";
        let failure = Failure::parse(panic);
        assert_eq!(failure.message.len(), 4);
        // assert_eq!(actual, expected).
        assert_eq!(failure.values, Some(("4".into(), "3".into())));
        let (range, location) = trace_location(&failure.message[0]).unwrap();
        assert_eq!(&failure.message[0][range], "src/lib.rs:16:9");
        assert_eq!(
            location,
            TraceLocation::Path {
                path: "src/lib.rs".into(),
                line: 16,
                column: 9
            }
        );
        assert_eq!(trace_location("   at ./src/main.rs:3"), Some((6..21, TraceLocation::Path { path: "./src/main.rs".into(), line: 3, column: 1 })));
    }

    #[test]
    fn a_class_goes_as_its_tests_went() {
        let text = "class T {\n    @Test fun a() {}\n    @Test fun b() {}\n}\n";
        let all = find("kotlin", text);
        let mut results = TestResults::default();
        let file = Path::new("T.kt");
        results.record(file, [("a".into(), TestOutcome::Passed)]);
        assert_eq!(results.outcome(file, &all[1], &all), Some(TestOutcome::Passed));
        // Not every test has run.
        assert_eq!(results.outcome(file, &all[0], &all), None);
        results.record(file, [("b".into(), TestOutcome::Failed("no".into()))]);
        assert!(matches!(results.outcome(file, &all[0], &all), Some(TestOutcome::Failed(_))));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn results_are_found_however_the_file_is_spelled() {
        let mut results = TestResults::default();
        results.record(Path::new(r"C:\P\T.kt"), [("a".into(), TestOutcome::Passed)]);
        let all = find("kotlin", "class T {\n    @Test fun a() {}\n}\n");
        assert_eq!(
            results.outcome(Path::new(r"\\?\c:\p\T.kt"), &all[1], &all),
            Some(TestOutcome::Passed)
        );
    }
}

/// What a failed test said, as the Test Results panel shows it: the message
/// first, the expected and actual values when it names them, then the trace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub message: Vec<String>,
    /// Expected and actual, from the assertion's message (`expected:<2> but
    /// was:<3>`, kotlin.test's `Expected <2>, actual <3>.`, Rust's `left:` /
    /// `right:`).
    pub values: Option<(String, String)>,
    pub trace: Vec<String>,
}

impl Failure {
    pub fn parse(text: &str) -> Self {
        let lines: Vec<&str> = text.lines().collect();
        // The trace starts at the first frame (`\tat a.B.c(B.kt:3)`), or
        // Rust's backtrace.
        let start = lines
            .iter()
            .position(|line| {
                let code = line.trim_start();
                (code.starts_with("at ") && line.starts_with(char::is_whitespace))
                    || code == "stack backtrace:"
            })
            .unwrap_or(lines.len());
        let mut message: Vec<String> = lines[..start].iter().map(|l| (*l).to_owned()).collect();
        while message.last().is_some_and(|line| line.trim().is_empty()) {
            message.pop();
        }
        let values = values(&message.join("\n"));
        Self {
            message,
            values,
            trace: lines[start..].iter().map(|l| (*l).to_owned()).collect(),
        }
    }
}

/// The expected and actual values an assertion's message names.
fn values(message: &str) -> Option<(String, String)> {
    let between = |text: &str, open: &str, middle: &str, close: char| -> Option<(String, String)> {
        let at = text.find(open)? + open.len();
        let rest = &text[at..];
        let mid = rest.find(middle)?;
        let second = &rest[mid + middle.len()..];
        let end = second.rfind(close)?;
        Some((rest[..mid].to_owned(), second[..end].to_owned()))
    };
    // JUnit 4 and 5, AssertJ's short form.
    for (open, middle) in [
        ("expected:<", "> but was:<"),
        ("expected: <", "> but was: <"),
    ] {
        if let Some(found) = between(message, open, middle, '>') {
            return Some(found);
        }
    }
    // kotlin.test.
    if let Some(found) = between(message, "Expected <", ">, actual <", '>') {
        return Some(found);
    }
    // Rust's assert_eq!(left, right): the right is what was expected.
    let side = |name: &str| {
        message.lines().find_map(|line| {
            line.trim_start()
                .strip_prefix(name)
                .map(|value| value.trim().to_owned())
        })
    };
    if let (Some(left), Some(right)) = (side("left:"), side("right:")) {
        return Some((right, left));
    }
    // AssertJ: `expected: "a"` and `but was: "b"` on lines of their own.
    let (expected, actual) = (side("expected:"), side("but was:"));
    if let (Some(expected), Some(actual)) = (expected, actual) {
        return Some((expected, actual));
    }
    None
}

/// Where a line of a trace points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceLocation {
    /// A JVM frame: `at com.foo.BarTest.baz(BarTest.kt:42)`.
    Jvm { class: String, file: String, line: u32 },
    /// A path with a line (Rust's `src/lib.rs:12:5`).
    Path { path: String, line: u32, column: u32 },
}

/// The part of `line` that points somewhere (its byte range, to link), and
/// where.
pub fn trace_location(line: &str) -> Option<(std::ops::Range<usize>, TraceLocation)> {
    let jvm = || {
        let code = line.trim_start();
        let frame = code.strip_prefix("at ")?;
        let open = frame.find('(')?;
        let close = frame[open..].find(')')? + open;
        let (file, number) = frame[open + 1..close].rsplit_once(':')?;
        let number: u32 = number.trim().parse().ok()?;
        // `app//com.foo.Bar.baz`, `java.base/java.lang...`: the module's gone.
        let qualified = frame[..open].rsplit('/').next()?;
        let class = qualified.rsplit_once('.')?.0.to_owned();
        let at = line.len() - code.len() + 3 + open + 1;
        Some((
            at..at + (close - open - 1),
            TraceLocation::Jvm {
                class,
                file: file.to_owned(),
                line: number,
            },
        ))
    };
    if let Some(found) = jvm() {
        return Some(found);
    }
    // `path.rs:12:5`, wherever it is in the line.
    let mut from = 0;
    while let Some(found) = line[from..].find(".rs:") {
        let dot = from + found;
        let start = line[..dot]
            .rfind(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '(' | '`'))
            .map_or(0, |at| at + 1);
        let after = &line[dot + 4..];
        let digits = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
        if digits > 0 && start < dot {
            let number: u32 = after[..digits].parse().ok()?;
            let mut end = dot + 4 + digits;
            let mut column = 1;
            if let Some(rest) = line[end..].strip_prefix(':') {
                let more = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                if more > 0 {
                    column = rest[..more].parse().unwrap_or(1);
                    end += 1 + more;
                }
            }
            return Some((
                start..end,
                TraceLocation::Path {
                    path: line[start..dot + 3].to_owned(),
                    line: number,
                    column,
                },
            ));
        }
        from = dot + 4;
    }
    None
}

/// The project's sources by file name (`BarTest.kt`), to find a JVM frame's.
#[derive(Default)]
struct SourceIndex {
    root: Option<PathBuf>,
    /// `TestResults::generation` it was made at: a run may have added files.
    generation: u64,
    files: HashMap<String, Vec<PathBuf>>,
}

impl SourceIndex {
    fn build(root: &Path) -> HashMap<String, Vec<PathBuf>> {
        let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let mut folders = vec![root.to_owned()];
        let mut seen = 0usize;
        while let Some(folder) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > 200_000 {
                    return files;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    if !name.starts_with('.')
                        && !matches!(name.as_str(), "build" | "target" | "node_modules" | "out")
                    {
                        folders.push(entry.path());
                    }
                } else if name.ends_with(".kt") || name.ends_with(".java") || name.ends_with(".kts") {
                    files.entry(name).or_default().push(entry.path());
                }
            }
        }
        files
    }

    /// `file` of `class`: the one in its package's folder.
    fn find(&self, class: &str, file: &str) -> Option<PathBuf> {
        let candidates = self.files.get(file)?;
        let outer = class.split('$').next().unwrap_or(class);
        let package: Vec<&str> = outer.split('.').collect();
        let package = &package[..package.len().saturating_sub(1)];
        candidates
            .iter()
            .find(|path| {
                let folders: Vec<String> = path
                    .parent()
                    .into_iter()
                    .flat_map(|parent| parent.components())
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                folders.ends_with(&package.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>())
            })
            .or_else(|| (candidates.len() == 1).then(|| &candidates[0]))
            .cloned()
    }
}

/// The tests run, as IntelliJ's test runner shows them: at the left each
/// file's tests with how they went; at the right what the selected one said,
/// its trace's frames in the project links to them. A click selects a test
/// and shows it in its file, keeping the focus here; a double-click or Enter
/// goes there.
#[bedtime_ui::panel]
pub struct TestResultsPanel {
    /// The test selected: its file and name (`""` for the file's own row).
    selected: Option<(PathBuf, String)>,
    /// The tree's share of the panel.
    split: f32,
    /// Files whose tests are folded away.
    collapsed: Vec<PathBuf>,
    /// Expected and actual, compared in a window ("Click to see difference").
    difference: Option<(String, String)>,
    /// Traces show their internal frames (the JDK's, the test framework's,
    /// Gradle's), not folded into "<N internal lines>".
    internal_shown: bool,
    sources: SourceIndex,
}

impl Default for TestResultsPanel {
    fn default() -> Self {
        Self {
            selected: None,
            split: 0.4,
            collapsed: Vec::new(),
            difference: None,
            internal_shown: false,
            sources: SourceIndex::default(),
        }
    }
}

/// A row of the tree.
struct TreeRow {
    file: PathBuf,
    /// `""` for the file's own row.
    test: String,
    label: String,
    detail: Option<String>,
    outcome: TestOutcome,
}

/// What a click in the panel asks for, done once it's drawn.
enum PanelAction {
    Select(PathBuf, String),
    /// Show a test in its file: focused there (`true`), or not.
    Open(PathBuf, String, bool),
    OpenAt(PathBuf, u32, u32),
    Toggle(PathBuf),
    Split(f32),
    Difference(Option<(String, String)>),
    ShowInternal(bool),
}

/// A JVM frame of the JDK, the test framework or Gradle: IntelliJ folds them.
fn internal_frame(line: &str) -> bool {
    let Some(frame) = line.trim_start().strip_prefix("at ") else {
        return false;
    };
    let frame = frame.rsplit('/').next().unwrap_or(frame);
    [
        "java.", "javax.", "jdk.", "sun.", "com.sun.", "org.junit.", "junit.", "kotlin.test.",
        "org.gradle.", "worker.org.gradle.", "kotlinx.coroutines.", "$Proxy",
    ]
    .iter()
    .any(|prefix| frame.starts_with(prefix))
}

/// A status's mark, centred on `center`: a tick or a cross in a ring, or a
/// skipped test's dash.
fn paint_status(painter: &egui::Painter, center: egui::Pos2, side: f32, outcome: &TestOutcome, ink: egui::Color32) {
    let radius = side * 0.42;
    let stroke = egui::Stroke::new((side / 10.0).clamp(1.2, 2.4), ink);
    painter.circle_stroke(center, radius, stroke);
    let r = radius * 0.5;
    match outcome {
        TestOutcome::Passed => {
            painter.line(
                vec![
                    center + egui::vec2(-r, 0.05 * r),
                    center + egui::vec2(-0.25 * r, 0.75 * r),
                    center + egui::vec2(r, -0.7 * r),
                ],
                stroke,
            );
        }
        TestOutcome::Failed(_) => {
            let d = r * 0.8;
            painter.line_segment([center + egui::vec2(-d, -d), center + egui::vec2(d, d)], stroke);
            painter.line_segment([center + egui::vec2(d, -d), center + egui::vec2(-d, d)], stroke);
        }
        TestOutcome::Skipped => {
            painter.line_segment([center + egui::vec2(-r, 0.0), center + egui::vec2(r, 0.0)], stroke);
        }
    }
}

impl Panel for TestResultsPanel {
    const LABEL: &'static str = "Test Results";

    fn draw(ui: &mut egui::Ui, world: &mut World, context: &UiContext<'_>, panel: Entity) {
        let palette = &context.theme.palette;
        let (green, red, muted) = (color(palette.success), color(palette.error), color(palette.muted));
        let ink_of = |outcome: &TestOutcome| match outcome {
            TestOutcome::Passed => green,
            TestOutcome::Failed(_) => red,
            TestOutcome::Skipped => muted,
        };
        let Some(results) = world.get_resource::<TestResults>() else {
            ui.weak("No tests have run.");
            return;
        };
        let generation = results.generation;
        let (selected, split, collapsed, internal_shown) = world
            .get::<TestResultsPanel>(panel)
            .map(|state| (state.selected.clone(), state.split, state.collapsed.clone(), state.internal_shown))
            .unwrap_or_default();
        // The tree's rows: each file, then its tests (failures first).
        let mut rows = Vec::new();
        let (mut passed, mut failed, mut skipped) = (0, 0, 0);
        for file in &results.shown {
            let Some(tests) = results.files.get(&key(file)) else {
                continue;
            };
            let mut sorted: Vec<(&String, &TestOutcome)> = tests.iter().collect();
            sorted.sort_by_key(|(name, outcome)| (!matches!(outcome, TestOutcome::Failed(_)), name.to_string()));
            let failures = sorted.iter().filter(|(_, o)| matches!(o, TestOutcome::Failed(_))).count();
            rows.push(TreeRow {
                file: file.clone(),
                test: String::new(),
                label: file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                detail: Some(format!("{} tests", tests.len())),
                outcome: if failures > 0 {
                    TestOutcome::Failed(String::new())
                } else {
                    TestOutcome::Passed
                },
            });
            for (test, outcome) in sorted {
                match outcome {
                    TestOutcome::Passed => passed += 1,
                    TestOutcome::Failed(_) => failed += 1,
                    TestOutcome::Skipped => skipped += 1,
                }
                if collapsed.iter().any(|folded| key(folded) == key(file)) {
                    continue;
                }
                rows.push(TreeRow {
                    file: file.clone(),
                    test: test.clone(),
                    label: test.clone(),
                    detail: None,
                    outcome: outcome.clone(),
                });
            }
        }
        let selected_row = selected.as_ref().and_then(|(file, test)| {
            rows.iter()
                .position(|row| key(&row.file) == key(file) && row.test == *test)
        });
        let mut actions = Vec::new();
        // The summary, as IntelliJ's: "Tests failed: 1, passed: 1 of 2 tests".
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let total = passed + failed + skipped;
                let mut parts = Vec::new();
                if failed > 0 {
                    parts.push(format!("failed: {failed}"));
                }
                if passed > 0 {
                    parts.push(format!("passed: {passed}"));
                }
                if skipped > 0 {
                    parts.push(format!("ignored: {skipped}"));
                }
                let text = format!("Tests {} of {total} test{}", parts.join(", "), if total == 1 { "" } else { "s" });
                ui.colored_label(if failed > 0 { red } else { green }, text);
            });
        });
        ui.separator();
        let whole = ui.available_rect_before_wrap();
        ui.allocate_rect(whole, egui::Sense::hover());
        // Side by side when there's room, else the tree above.
        let beside = whole.width() >= whole.height() * 1.2 && whole.width() >= 420.0;
        let handle = 6.0;
        let (tree_rect, handle_rect, detail_rect) = if beside {
            let x = whole.left() + (whole.width() * split).round();
            (
                egui::Rect::from_min_max(whole.min, egui::pos2(x - handle / 2.0, whole.bottom())),
                egui::Rect::from_min_max(egui::pos2(x - handle / 2.0, whole.top()), egui::pos2(x + handle / 2.0, whole.bottom())),
                egui::Rect::from_min_max(egui::pos2(x + handle / 2.0, whole.top()), whole.max),
            )
        } else {
            let y = whole.top() + (whole.height() * split).round();
            (
                egui::Rect::from_min_max(whole.min, egui::pos2(whole.right(), y - handle / 2.0)),
                egui::Rect::from_min_max(egui::pos2(whole.left(), y - handle / 2.0), egui::pos2(whole.right(), y + handle / 2.0)),
                egui::Rect::from_min_max(egui::pos2(whole.left(), y + handle / 2.0), whole.max),
            )
        };
        // The splitter.
        let splitter = ui.interact(handle_rect, ui.id().with((panel, "test-results-split")), egui::Sense::drag());
        splitter.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "Test Results splitter"));
        if splitter.hovered() || splitter.dragged() {
            ui.ctx().set_cursor_icon(if beside {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::ResizeVertical
            });
        }
        let line_ink = ui.visuals().widgets.noninteractive.bg_stroke;
        let line_ink = if splitter.hovered() || splitter.dragged() {
            egui::Stroke::new(1.0, ui.visuals().selection.stroke.color)
        } else {
            line_ink
        };
        if beside {
            ui.painter().vline(handle_rect.center().x, handle_rect.y_range(), line_ink);
        } else {
            ui.painter().hline(handle_rect.x_range(), handle_rect.center().y, line_ink);
        }
        if splitter.dragged()
            && let Some(pointer) = ui.ctx().pointer_interact_pos()
        {
            let fraction = if beside {
                (pointer.x - whole.left()) / whole.width()
            } else {
                (pointer.y - whole.top()) / whole.height()
            };
            actions.push(PanelAction::Split(fraction.clamp(0.15, 0.85)));
        }
        // The tree: keyboard focus stays here after a click.
        let tree_id = ui.id().with((panel, "test-tree"));
        let tree_focused = ui.memory(|memory| memory.has_focus(tree_id));
        if tree_focused {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    tree_id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        horizontal_arrows: true,
                        ..Default::default()
                    },
                )
            });
            let (up, down, enter, left, right) = ui.input_mut(|input| {
                (
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
                )
            });
            let moved = match selected_row {
                Some(at) if up => Some(at.saturating_sub(1)),
                Some(at) if down => Some((at + 1).min(rows.len().saturating_sub(1))),
                None if up || down => (!rows.is_empty()).then_some(0),
                _ => None,
            };
            if let Some(row) = moved.and_then(|at| rows.get(at)) {
                actions.push(PanelAction::Select(row.file.clone(), row.test.clone()));
                if !row.test.is_empty() {
                    actions.push(PanelAction::Open(row.file.clone(), row.test.clone(), false));
                }
            }
            if let Some(row) = selected_row.and_then(|at| rows.get(at)) {
                if enter && !row.test.is_empty() {
                    actions.push(PanelAction::Open(row.file.clone(), row.test.clone(), true));
                }
                let folded = collapsed.iter().any(|f| key(f) == key(&row.file));
                if row.test.is_empty() && (enter || (left && !folded) || (right && folded)) {
                    actions.push(PanelAction::Toggle(row.file.clone()));
                }
            }
        }
        let row_height = bedtime_ui::tree::row_height(context);
        let side = context.metrics.font_size.min(18.0);
        let font = egui::FontId::proportional(context.metrics.font_size);
        let mut tree_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt((panel, "tree"))
                .max_rect(tree_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        tree_ui.set_clip_rect(tree_rect.intersect(ui.clip_rect()));
        let background = tree_ui.interact(tree_rect, tree_id, egui::Sense::click());
        if background.clicked() {
            background.request_focus();
        }
        egui::ScrollArea::vertical()
            .id_salt((panel, "tests"))
            .auto_shrink([false, false])
            .show(&mut tree_ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, row) in rows.iter().enumerate() {
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), row_height),
                        egui::Sense::click(),
                    );
                    let is_selected = selected_row == Some(index);
                    let folder = row.test.is_empty();
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, is_selected, &row.label)
                    });
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let painter = ui.painter();
                    bedtime_ui::tree::paint_highlight(ui, painter, context, rect.shrink2(egui::vec2(2.0, 1.0)), &response, is_selected);
                    let x = rect.left() + bedtime_ui::tree::INSET + if folder { 0.0 } else { bedtime_ui::tree::INDENT };
                    if folder {
                        let open = !collapsed.iter().any(|f| key(f) == key(&row.file));
                        let progress = bedtime_ui::animate_expansion(ui.ctx(), response.id.with("arrow"), open, context.motion);
                        bedtime_ui::paint_chevron(painter, egui::pos2(x + 7.0, rect.center().y), progress, ui.visuals().weak_text_color());
                    }
                    // The status's slot, after the disclosure; the mark centred in it.
                    let slot = egui::Rect::from_min_size(egui::pos2(x + 16.0, rect.center().y - side / 2.0), egui::vec2(side, side));
                    paint_status(painter, slot.center(), side, &row.outcome, ink_of(&row.outcome));
                    let text_ink = if is_selected {
                        bedtime_ui::rainbow_ink(ui, context.motion)
                    } else {
                        ui.visuals().text_color()
                    };
                    let galley = painter.layout_no_wrap(row.label.clone(), font.clone(), text_ink);
                    let name = egui::pos2(slot.right() + 6.0, rect.center().y - galley.size().y / 2.0);
                    let width = galley.size().x;
                    painter.galley(name, galley, text_ink);
                    if let Some(detail) = &row.detail {
                        painter.text(
                            egui::pos2(name.x + width + 10.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            detail,
                            font.clone(),
                            ui.visuals().weak_text_color(),
                        );
                    }
                    if response.clicked() || response.double_clicked() {
                        ui.memory_mut(|memory| memory.request_focus(tree_id));
                        actions.push(PanelAction::Select(row.file.clone(), row.test.clone()));
                        if folder {
                            if response.double_clicked()
                                || response
                                    .interact_pointer_pos()
                                    .is_some_and(|at| at.x < x + 16.0)
                            {
                                actions.push(PanelAction::Toggle(row.file.clone()));
                            }
                        } else {
                            actions.push(PanelAction::Open(row.file.clone(), row.test.clone(), response.double_clicked()));
                        }
                    }
                }
            });
        // What the selected test said.
        let mut detail_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt((panel, "detail"))
                .max_rect(detail_rect.shrink2(egui::vec2(8.0, 4.0)))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        detail_ui.set_clip_rect(detail_rect.intersect(ui.clip_rect()));
        let outcome = selected_row.and_then(|at| rows.get(at)).map(|row| (row.file.clone(), row.test.clone(), row.outcome.clone()));
        // Frames into the project link there: JVM frames found by their
        // file's name in the project.
        let root = world.get_resource::<bedtime_workbench::Root>().map(|root| root.0.clone());
        let test_file = outcome.as_ref().map(|(file, ..)| file.clone());
        let mut resolve = |location: &TraceLocation| -> Option<(PathBuf, u32, u32)> {
            match location {
                TraceLocation::Path { path, line, column } => {
                    let path = Path::new(path);
                    let found = if path.is_absolute() {
                        path.is_file().then(|| path.to_owned())
                    } else {
                        test_file.iter().flat_map(|file| file.ancestors().skip(1)).map(|folder| folder.join(path)).find(|candidate| candidate.is_file())
                    };
                    found.map(|found| (found, line.saturating_sub(1), column.saturating_sub(1)))
                }
                TraceLocation::Jvm { class, file, line } => {
                    let mut state = world.get_mut::<TestResultsPanel>(panel)?;
                    let index = &mut state.sources;
                    let root = root.clone().or_else(|| test_file.as_ref().and_then(|f| f.parent().map(Path::to_owned)))?;
                    if index.root.as_ref() != Some(&root) || index.generation != generation {
                        index.files = SourceIndex::build(&root);
                        index.root = Some(root);
                        index.generation = generation;
                    }
                    index.find(class, file).map(|found| (found, line.saturating_sub(1), 0))
                }
            }
        };
        let mut opened = Vec::new();
        let mut unfold = false;
        egui::ScrollArea::vertical()
            .id_salt((panel, "failure"))
            .auto_shrink([false, false])
            .show(&mut detail_ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mono = egui::FontId::monospace(context.metrics.font_size);
                let text = |ui: &mut egui::Ui, text: &str, ink: egui::Color32| {
                    // Selectable, across lines too: a trace is for copying.
                    ui.add(egui::Label::new(egui::RichText::new(text).font(mono.clone()).color(ink)).wrap().selectable(true));
                };
                // A line, its place in the project (a frame's, a panic's) a link
                // there; lines pointing nowhere in it in `faded`.
                let mut line_ui = |ui: &mut egui::Ui, line: &str, ink: egui::Color32, faded: egui::Color32| {
                    let place = trace_location(line).and_then(|(range, location)| Some((range, resolve(&location)?)));
                    let Some((range, (path, row, column))) = place else {
                        text(ui, line, faded);
                        return;
                    };
                    // Wrapped at the pane's width, as the rest: nothing to scroll sideways for.
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        text(ui, &line[..range.start], ink);
                        let link = ui.add(
                            egui::Label::new(
                                egui::RichText::new(&line[range.clone()])
                                    .font(mono.clone())
                                    .color(ui.visuals().hyperlink_color)
                                    .underline(),
                            )
                            .sense(egui::Sense::click()),
                        );
                        if link.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if link.clicked() {
                            opened.push(PanelAction::OpenAt(path, row, column));
                        }
                        text(ui, &line[range.end..], ink);
                    });
                };
                match &outcome {
                    None => {
                        ui.weak("Select a test to see what it said.");
                    }
                    Some((_, test, TestOutcome::Passed)) if !test.is_empty() => text(ui, "Test passed", green),
                    Some((_, test, TestOutcome::Skipped)) if !test.is_empty() => text(ui, "Test ignored", muted),
                    Some((file, test, _)) if test.is_empty() => {
                        let tests = rows.iter().filter(|row| key(&row.file) == key(file) && !row.test.is_empty());
                        let (mut ok, mut bad) = (0, 0);
                        for row in tests {
                            match row.outcome {
                                TestOutcome::Failed(_) => bad += 1,
                                _ => ok += 1,
                            }
                        }
                        text(ui, &file.display().to_string(), ui.visuals().weak_text_color());
                        if bad > 0 {
                            text(ui, &format!("Tests failed: {bad}, passed: {ok}"), red);
                        } else {
                            text(ui, &format!("Tests passed: {ok}"), green);
                        }
                    }
                    Some((_, _, TestOutcome::Failed(said))) => {
                        // All of it, message and trace, at once.
                        if ui
                            .small_button("Copy")
                            .on_hover_text("Copy the failure's message and stack trace")
                            .clicked()
                        {
                            ui.ctx().copy_text(said.clone());
                        }
                        let failure = Failure::parse(said);
                        for line in &failure.message {
                            line_ui(ui, line, red, red);
                        }
                        if let Some((expected, actual)) = &failure.values {
                            text(ui, &format!("Expected :{expected}"), ui.visuals().text_color());
                            text(ui, &format!("Actual   :{actual}"), ui.visuals().text_color());
                            let link = ui.add(
                                egui::Label::new(
                                    egui::RichText::new("<Click to see difference>")
                                        .font(mono.clone())
                                        .color(ui.visuals().hyperlink_color)
                                        .underline(),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if link.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if link.clicked() {
                                actions.push(PanelAction::Difference(Some((expected.clone(), actual.clone()))));
                            }
                        }
                        if !failure.trace.is_empty() {
                            ui.add_space(6.0);
                        }
                        let (plain, faded) = (ui.visuals().text_color(), ui.visuals().weak_text_color());
                        let mut at = 0;
                        while at < failure.trace.len() {
                            // Internal frames, two or more together, fold away
                            // as IntelliJ's do; a click shows them.
                            let run = failure.trace[at..].iter().take_while(|line| internal_frame(line)).count();
                            if run >= 2 && !internal_shown {
                                let fold = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("    <{run} internal lines>"))
                                            .font(mono.clone())
                                            .color(faded),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if fold.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                unfold |= fold.clicked();
                                at += run;
                                continue;
                            }
                            let line = failure.trace[at].replace('\t', "    ");
                            line_ui(ui, &line, plain, faded);
                            at += 1;
                        }
                    }
                    Some(_) => {}
                }
            });
        actions.extend(opened);
        if unfold {
            actions.push(PanelAction::ShowInternal(true));
        }
        // "Click to see difference": expected and actual side by side.
        let difference = world.get::<TestResultsPanel>(panel).and_then(|state| state.difference.clone());
        if let Some((expected, actual)) = difference {
            let mut open = true;
            egui::Window::new("Comparison Failure")
                .id(ui.id().with((panel, "difference")))
                .open(&mut open)
                .collapsible(false)
                .default_size([640.0, 320.0])
                .pivot(egui::Align2::CENTER_CENTER)
                .default_pos(ui.ctx().content_rect().center())
                .show(ui.ctx(), |ui| {
                    // The part that differs, after what they share at each end.
                    let prefix = expected.chars().zip(actual.chars()).take_while(|(a, b)| a == b).count();
                    let suffix = expected.chars().rev().zip(actual.chars().rev()).take_while(|(a, b)| a == b).count();
                    let (text_ink, changed_fill) = (ui.visuals().text_color(), ui.visuals().selection.bg_fill);
                    let marked = |text: &str| {
                        let chars: Vec<char> = text.chars().collect();
                        let end = chars.len().saturating_sub(suffix).max(prefix.min(chars.len()));
                        let start = prefix.min(end);
                        let mut job = egui::text::LayoutJob::default();
                        let plain = egui::TextFormat::simple(egui::FontId::monospace(context.metrics.font_size), text_ink);
                        let mut changed = plain.clone();
                        changed.background = changed_fill;
                        job.append(&chars[..start].iter().collect::<String>(), 0.0, plain.clone());
                        job.append(&chars[start..end].iter().collect::<String>(), 0.0, changed);
                        job.append(&chars[end..].iter().collect::<String>(), 0.0, plain);
                        job
                    };
                    ui.columns(2, |columns| {
                        columns[0].strong("Expected");
                        columns[0].add(egui::Label::new(marked(&expected)).wrap());
                        columns[1].strong("Actual");
                        columns[1].add(egui::Label::new(marked(&actual)).wrap());
                    });
                });
            if !open || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                actions.push(PanelAction::Difference(None));
            }
        }
        for action in actions {
            match action {
                PanelAction::Select(file, test) => {
                    if let Some(mut state) = world.get_mut::<TestResultsPanel>(panel) {
                        state.selected = Some((file, test));
                    }
                }
                PanelAction::Split(fraction) => {
                    if let Some(mut state) = world.get_mut::<TestResultsPanel>(panel) {
                        state.split = fraction;
                    }
                }
                PanelAction::Toggle(file) => {
                    if let Some(mut state) = world.get_mut::<TestResultsPanel>(panel) {
                        if let Some(at) = state.collapsed.iter().position(|f| key(f) == key(&file)) {
                            state.collapsed.remove(at);
                        } else {
                            state.collapsed.push(file);
                        }
                    }
                }
                PanelAction::ShowInternal(shown) => {
                    if let Some(mut state) = world.get_mut::<TestResultsPanel>(panel) {
                        state.internal_shown = shown;
                    }
                }
                PanelAction::Difference(shown) => {
                    if let Some(mut state) = world.get_mut::<TestResultsPanel>(panel) {
                        state.difference = shown;
                    }
                }
                PanelAction::Open(file, test, focus) => {
                    // To the test.
                    let language = match file.extension().and_then(|e| e.to_str()) {
                        Some("rs") => "rust",
                        Some("java") => "java",
                        _ => "kotlin",
                    };
                    let line = std::fs::read_to_string(&file)
                        .ok()
                        .and_then(|text| {
                            find(language, &text).into_iter().find(|runnable| match &runnable.kind {
                                RunnableKind::Test { name, .. } => *name == test,
                                _ => false,
                            })
                        })
                        .map(|runnable| runnable.line as u32);
                    let options = PathOptions {
                        line: line.map(|line| (line, 0)),
                        place: Some(Placement::From(panel)),
                        keep_focus: !focus,
                        ..default()
                    };
                    let _ = world.bedtime_mut().open_path(&file, options);
                }
                PanelAction::OpenAt(file, line, column) => {
                    let options = PathOptions {
                        line: Some((line, column)),
                        place: Some(Placement::From(panel)),
                        ..default()
                    };
                    let _ = world.bedtime_mut().open_path(&file, options);
                }
            }
        }
    }
}

/// Show the Test Results panel (made if needed), in `near`'s area (the
/// run's terminal), without taking the focus from the run: a run's tests
/// ended (however it was started), so its results come to the front, as
/// IntelliJ's test runner shows them in the run's own window.
pub fn show_results(world: &mut World, near: Option<Entity>) {
    let layouts = world.bedtime().layouts();
    let Some(layout) = layouts.active() else {
        return;
    };
    if let Some(panel) = layouts.find::<TestResultsPanel>(layout) {
        let _ = world.bedtime_mut().layouts_mut().select_panel(panel);
        return;
    }
    let area = near.and_then(|panel| world.get::<bedtime_ui::layouts::InArea>(panel).map(|a| a.0));
    let at = area.map_or(Placement::Largest, Placement::In);
    world.spawn((TestResultsPanel::default(), Place::at(at).focus(false)));
    world.flush();
}
