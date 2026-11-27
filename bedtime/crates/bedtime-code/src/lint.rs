//! Diagnostics from outside the language server: a linter's (detekt's), kept
//! on the document and drawn with the server's; and the server warnings a
//! language's IDE plugins would hide.
use crate::editor::{Diagnostic, Diagnostics};
use bedtime_document::TextBuffer;
use bevy::prelude::*;
use std::sync::{Arc, Mutex};

/// A linter's findings for a document (on its entity), at the revision they
/// were found at: drawn while the text is still at it.
#[derive(Component, Default)]
pub struct LintDiagnostics {
    pub report: Option<Arc<Diagnostics>>,
    /// The last merge with the server's, by both reports' addresses.
    merged: Mutex<Option<(usize, usize, Arc<Diagnostics>)>>,
}

impl LintDiagnostics {
    pub fn new(report: Arc<Diagnostics>) -> Self {
        Self {
            report: Some(report),
            merged: Mutex::default(),
        }
    }
}

/// What a document's editor draws: the server's diagnostics and the
/// linter's, together when they're of the same revision, else the newer.
pub fn shown(
    server: Option<Arc<Diagnostics>>,
    lint: Option<&LintDiagnostics>,
) -> Option<Arc<Diagnostics>> {
    let Some(report) = lint.and_then(|lint| lint.report.clone()) else {
        return server;
    };
    let Some(server) = server else {
        return Some(report);
    };
    if server.revision != report.revision {
        return Some(if report.revision > server.revision {
            report
        } else {
            server
        });
    }
    let key = (Arc::as_ptr(&server) as usize, Arc::as_ptr(&report) as usize);
    let mut cache = lint.unwrap().merged.lock().unwrap();
    if let Some((a, b, merged)) = cache.as_ref()
        && (*a, *b) == key
    {
        return Some(merged.clone());
    }
    let items: Vec<Diagnostic> = server.items().iter().chain(report.items()).cloned().collect();
    let merged = Arc::new(Diagnostics::new(server.revision, server.verified, items));
    *cache = Some((key.0, key.1, merged.clone()));
    Some(merged)
}

/// A server diagnostic an IDE wouldn't show: IntelliJ's Kotlin naming
/// inspection on a `@Composable` function, which Compose names as a type
/// (IntelliJ's Compose plugin turns it off for them).
pub(crate) fn hidden(text: &TextBuffer, start: usize, code: &str, message: &str) -> bool {
    let naming = code == "FunctionName"
        || (message.contains("Function name") && message.contains("lowercase"));
    naming && composable_at(text, start)
}

/// Whether the declaration at `byte` is annotated `@Composable`: its line,
/// and the annotation and comment lines just above it.
fn composable_at(text: &TextBuffer, byte: usize) -> bool {
    let row = text.line_of(byte.min(text.len()));
    let first = row.saturating_sub(12);
    for line in (first..=row).rev() {
        let content = text.range_text(text.line_range(line));
        let trimmed = content.trim();
        if trimmed.contains("@Composable") {
            return true;
        }
        let above = line != row;
        if above
            && !(trimmed.starts_with('@')
                || trimmed.starts_with("//")
                || trimmed.starts_with('*')
                || trimmed.starts_with("/*")
                || trimmed.ends_with(',')
                || trimmed.ends_with('(')
                || trimmed.ends_with(')'))
        {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> TextBuffer {
        TextBuffer::from(s)
    }

    #[test]
    fn composables_named_as_types_are_not_flagged() {
        let source = "@Preview\n@Composable\nprivate fun AlbumPreview() {}\n\nfun Other() {}\n";
        let buffer = text(source);
        let preview = source.find("AlbumPreview").unwrap();
        let other = source.find("Other").unwrap();
        let message = "Function name 'AlbumPreview' should start with a lowercase letter";
        assert!(hidden(&buffer, preview, "FunctionName", message));
        assert!(!hidden(&buffer, other, "FunctionName", message));
        assert!(!hidden(&buffer, preview, "UnusedSymbol", "Unused"));
        let inline = "@Composable fun Avatar() {}";
        assert!(hidden(&text(inline), 16, "FunctionName", ""));
    }
}
