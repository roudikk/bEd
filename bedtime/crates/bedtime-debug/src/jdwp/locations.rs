//! Between source lines and the JVM's code: which classes a file compiles
//! to, where in their methods a line's code starts, and which file and line
//! a frame is at.
//!
//! A class says its source file's name (`Main.kt`) and its signature says
//! its package, so a file's classes are those of its name in its package:
//! Kotlin's file facade (`MainKt`), its classes, their inner classes and
//! lambdas alike. The other way, a class's file is found among the
//! project's sources by that name, in that package.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// The package a class signature is in: `Lcom/example/MainKt;` is in
/// `com.example`.
pub fn package_of_signature(signature: &str) -> String {
    let name = signature.trim_start_matches('L').trim_end_matches(';');
    match name.rsplit_once('/') {
        Some((package, _)) => package.replace('/', "."),
        None => String::new(),
    }
}

/// A class's name from its signature, as Java writes it, and its simple
/// name: `Lcom/example/Outer$Inner;` is `com.example.Outer$Inner`, `Inner`.
pub fn class_name(signature: &str) -> (String, String) {
    let name = signature
        .trim_start_matches('L')
        .trim_end_matches(';')
        .replace('/', ".");
    let simple = name.rsplit(['.', '$']).next().unwrap_or(&name).to_owned();
    (name, simple)
}

/// A type's name as code writes it, from its signature: `I` is `int`,
/// `[Ljava/lang/String;` is `String[]`.
pub fn type_name(signature: &str) -> String {
    match signature.as_bytes().first() {
        Some(b'[') => format!("{}[]", type_name(&signature[1..])),
        Some(b'L') => class_name(signature).1,
        Some(b'Z') => "boolean".into(),
        Some(b'B') => "byte".into(),
        Some(b'C') => "char".into(),
        Some(b'S') => "short".into(),
        Some(b'I') => "int".into(),
        Some(b'J') => "long".into(),
        Some(b'F') => "float".into(),
        Some(b'D') => "double".into(),
        Some(b'V') => "void".into(),
        _ => signature.to_owned(),
    }
}

/// The package a Kotlin or Java file declares (`""` for none).
pub fn package_of_source(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("package "))
        .map(|package| package.trim().trim_end_matches(';').trim().to_owned())
        .unwrap_or_default()
}

/// Whether a class (its signature, and the source file name it says) was
/// compiled from a file named `file_name` declaring `package`.
pub fn class_of_file(signature: &str, source_name: &str, file_name: &str, package: &str) -> bool {
    source_name == file_name && package_of_signature(signature) == package
}

/// A method's line table: (code index, line from 1), as the VM gives it.
pub type LineTable = Vec<(u64, i32)>;

/// Where in a method `line` (from 1) starts: its first code index, if the
/// method has code there.
pub fn index_of_line(table: &LineTable, line: i32) -> Option<u64> {
    table
        .iter()
        .filter(|(_, at)| *at == line)
        .map(|(index, _)| *index)
        .min()
}

/// The line (from 1) code index `index` of a method is on: the last entry
/// starting at or before it.
pub fn line_of_index(table: &LineTable, index: u64) -> Option<i32> {
    table
        .iter()
        .filter(|(start, _)| *start <= index)
        .max_by_key(|(start, _)| *start)
        .map(|(_, line)| *line)
}

/// The project's Kotlin and Java sources, by file name, found when first
/// asked; and each file's package, read when first needed.
pub struct Sources {
    root: PathBuf,
    by_name: Option<HashMap<String, Vec<PathBuf>>>,
    packages: HashMap<PathBuf, String>,
}

/// Folders that hold no sources of the project's own.
const SKIPPED: &[&str] = &[
    "build", ".gradle", ".git", ".idea", ".kotlin", "node_modules", "target", "out",
];

impl Sources {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            by_name: None,
            packages: HashMap::new(),
        }
    }

    fn index(&mut self) -> &HashMap<String, Vec<PathBuf>> {
        self.by_name.get_or_insert_with(|| {
            let mut by_name: HashMap<String, Vec<PathBuf>> = HashMap::new();
            let mut folders = vec![self.root.clone()];
            while let Some(folder) = folders.pop() {
                let Ok(entries) = std::fs::read_dir(&folder) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    if kind.is_dir() {
                        if !SKIPPED.contains(&name.as_str()) && !name.starts_with('.') {
                            folders.push(path);
                        }
                    } else if name.ends_with(".kt") || name.ends_with(".java") {
                        by_name.entry(name).or_default().push(path);
                    }
                }
            }
            by_name
        })
    }

    /// The package `file` declares.
    pub fn package(&mut self, file: &Path) -> String {
        if let Some(package) = self.packages.get(file) {
            return package.clone();
        }
        let package = std::fs::read_to_string(file)
            .map(|text| package_of_source(&text))
            .unwrap_or_default();
        self.packages.insert(file.to_owned(), package.clone());
        package
    }

    /// The file a class (its signature, and the source name it says) was
    /// compiled from, among the project's.
    pub fn file_of(&mut self, signature: &str, source_name: &str) -> Option<PathBuf> {
        let candidates = self.index().get(source_name)?.clone();
        let package = package_of_signature(signature);
        let matching: Vec<PathBuf> = candidates
            .iter()
            .filter(|file| self.package(file) == package)
            .cloned()
            .collect();
        matching.into_iter().next().or_else(|| match candidates.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_signatures() {
        assert_eq!(package_of_signature("Lcom/example/MainKt;"), "com.example");
        assert_eq!(package_of_signature("LMainKt;"), "");
        assert_eq!(
            class_name("Lcom/example/Outer$Inner;"),
            ("com.example.Outer$Inner".to_owned(), "Inner".to_owned())
        );
        assert_eq!(type_name("[Ljava/lang/String;"), "String[]");
        assert_eq!(type_name("J"), "long");
    }

    #[test]
    fn a_files_classes_are_its_facade_classes_and_lambdas() {
        let file = "Main.kt";
        for class in [
            "Lcom/example/MainKt;",
            "Lcom/example/Point;",
            "Lcom/example/MainKt$main$1;",
            "Lcom/example/Point$Companion;",
        ] {
            assert!(class_of_file(class, "Main.kt", file, "com.example"), "{class}");
        }
        // Another package's Main.kt.
        assert!(!class_of_file("Lother/MainKt;", "Main.kt", file, "com.example"));
        assert!(!class_of_file("Lcom/example/Other;", "Other.kt", file, "com.example"));
    }

    #[test]
    fn lines_map_to_code_and_back() {
        // A loop: line 5 has code in two places.
        let table: LineTable = vec![(0, 3), (4, 4), (9, 5), (15, 6), (20, 5), (26, 8)];
        assert_eq!(index_of_line(&table, 5), Some(9));
        assert_eq!(index_of_line(&table, 7), None);
        assert_eq!(line_of_index(&table, 0), Some(3));
        assert_eq!(line_of_index(&table, 12), Some(5));
        assert_eq!(line_of_index(&table, 22), Some(5));
        assert_eq!(line_of_index(&table, 100), Some(8));
    }

    #[test]
    fn a_class_is_found_among_the_sources_by_name_and_package() {
        let root = std::env::temp_dir().join(format!("bedtime-debug-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = root.join("app/src/main/kotlin/com/example");
        let b = root.join("lib/src/main/kotlin/other");
        let built = root.join("app/build/generated");
        for folder in [&a, &b, &built] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(a.join("Main.kt"), "package com.example\n\nfun main() {}\n").unwrap();
        std::fs::write(b.join("Main.kt"), "package other\n").unwrap();
        std::fs::write(built.join("Main.kt"), "package com.example\n").unwrap();
        let mut sources = Sources::new(root.clone());
        assert_eq!(sources.file_of("Lcom/example/MainKt;", "Main.kt"), Some(a.join("Main.kt")));
        assert_eq!(sources.file_of("Lother/MainKt;", "Main.kt"), Some(b.join("Main.kt")));
        assert_eq!(sources.file_of("Lthird/MainKt;", "Main.kt"), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
