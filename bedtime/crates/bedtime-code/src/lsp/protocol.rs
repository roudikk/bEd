use bedtime_document::TextBuffer;
use serde::{Deserialize, Serialize};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};

/// A location's URI as a file: a `file:` URI as itself, and one into a
/// library (`jar:`, `jrt:`: an archive's entry, which servers like kotlin-lsp
/// answer with) as the file its text is cached in, which `library_uri` maps
/// back. That file is written when its text is fetched (`textDocumentContent`).
pub fn location_uri(uri: &str) -> Result<FileUri, String> {
    if uri.starts_with("file:") {
        return FileUri::parse(uri);
    }
    let path = library_path(uri).ok_or_else(|| format!("Unsupported location {uri}"))?;
    let file = FileUri::from_path(&path)?;
    libraries()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(path, uri.to_owned());
    Ok(file)
}

/// The library URI a cached file stands for (see `location_uri`).
pub fn library_uri(path: &Path) -> Option<String> {
    libraries()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .cloned()
}

fn libraries() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, String>> {
    static LIBRARIES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
    > = std::sync::OnceLock::new();
    LIBRARIES.get_or_init(Default::default)
}

/// `<cache>/libraries/<archive>/<entry>` for `jar:…/archive.jar!/entry` (and
/// `jrt:/module/entry`). Compiled entries get the extension of the source
/// the server shows for them, for highlighting.
fn library_path(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_once(':')?;
    if !matches!(scheme, "jar" | "jrt") {
        return None;
    }
    let decoded = decode(rest);
    let (archive, entry) = match decoded.split_once('!') {
        Some((archive, entry)) => (
            archive.rsplit(['/', '\\']).next()?.to_owned(),
            entry.to_owned(),
        ),
        None => (scheme.to_owned(), decoded.clone()),
    };
    let clean = |part: &str| -> String {
        part.chars()
            .map(|c| {
                if c.is_alphanumeric() || "-._".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut path = crate::lsp::transport::cache_directory()
        .join("libraries")
        .join(clean(&archive));
    for part in entry
        .split('/')
        .filter(|part| !part.is_empty() && *part != "." && *part != "..")
    {
        path.push(clean(part));
    }
    let shown = match path.extension().and_then(|e| e.to_str()) {
        Some("knm") => Some("kt"),
        Some("class") => Some("java"),
        _ => None,
    };
    if let Some(extension) = shown {
        path.set_extension(extension);
    }
    Some(path)
}

/// `%XX` escapes decoded (invalid ones kept as they are).
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(at + 1).and_then(|b| hex(*b)),
                bytes.get(at + 2).and_then(|b| hex(*b)),
            )
        {
            out.push((high * 16 + low) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Validated absolute, local UTF-8 file URI. No remote authority or query state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileUri(String);
impl FileUri {
    pub fn from_path(path: &Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("LSP source path must be absolute".into());
        }
        let text = path.to_str().ok_or("LSP file names must be UTF-8")?;
        if text.contains('\0') {
            return Err("File name contains NUL".into());
        }
        // Windows: `C:\a\b` is `file:///C:/a/b`, with one drive-letter case.
        #[cfg(windows)]
        let text = &{
            // Canonical paths are verbatim (`\\?\C:\a`); servers want `C:\a`.
            let text = text
                .strip_prefix(r"\\?\UNC\")
                .map(|share| format!(r"\\{share}"))
                .unwrap_or_else(|| text.strip_prefix(r"\\?\").unwrap_or(text).to_owned());
            let mut text = text.replace('\\', "/");
            if text.as_bytes().get(1) == Some(&b':') {
                text[..1].make_ascii_uppercase();
                text.insert(0, '/');
            }
            text
        };
        let mut uri = String::from("file://");
        for b in text.bytes() {
            if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) || (cfg!(windows) && b == b':') {
                uri.push(b as char);
            } else {
                use std::fmt::Write;
                write!(uri, "%{b:02X}").unwrap();
            }
        }
        Ok(Self(uri))
    }
    pub fn parse(uri: &str) -> Result<Self, String> {
        let path = uri
            .strip_prefix("file://")
            .filter(|p| p.starts_with('/'))
            .ok_or("Only absolute local file URIs are supported")?;
        if path.contains(['?', '#']) {
            return Err("File URI cannot contain a query or fragment".into());
        }
        let mut bytes = Vec::with_capacity(path.len());
        let mut it = path.bytes();
        while let Some(b) = it.next() {
            if b == b'%' {
                let hex = |b: u8| {
                    (b as char)
                        .to_digit(16)
                        .map(|n| n as u8)
                        .ok_or("Invalid URI escape")
                };
                let a = hex(it.next().ok_or("Incomplete URI escape")?)?;
                let b = hex(it.next().ok_or("Incomplete URI escape")?)?;
                bytes.push(a * 16 + b);
            } else {
                bytes.push(b);
            }
        }
        let path = String::from_utf8(bytes).map_err(|_| "File URI is not UTF-8")?;
        Self::from_path(&local_path(path))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn path(&self) -> PathBuf {
        // Construction validates escapes and UTF-8 once.
        let source = self.0[7..].as_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        while at < source.len() {
            if source[at] == b'%' {
                let hex = |b: u8| (b as char).to_digit(16).unwrap() as u8;
                out.push(hex(source[at + 1]) * 16 + hex(source[at + 2]));
                at += 3;
            } else {
                out.push(source[at]);
                at += 1;
            }
        }
        local_path(String::from_utf8(out).unwrap())
    }
}
/// Whether two paths name the same file as servers see it: on Windows a
/// canonical path is verbatim (`\\?\C:\a`) while a server's URI decodes to
/// `C:\a` (kotlin-lsp sends `file:///c%3A/a`), and names differ only in case.
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (FileUri::from_path(a), FileUri::from_path(b)) {
        (Ok(a), Ok(b)) if cfg!(windows) => a.0.eq_ignore_ascii_case(&b.0),
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}
/// A decoded URI path as a local path: `/C:/a` is `C:\a` on Windows.
fn local_path(path: String) -> PathBuf {
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        let path = if bytes.len() >= 3 && bytes[0] == b'/' && bytes[2] == b':' {
            &path[1..]
        } else {
            &path
        };
        PathBuf::from(path.replace('/', "\\"))
    }
    #[cfg(not(windows))]
    PathBuf::from(path)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolRange {
    pub start: Position,
    pub end: Position,
}
impl Encoding {
    pub fn position(self, text: &TextBuffer, byte: usize) -> Result<Position, String> {
        if !text.is_char_boundary(byte) {
            return Err("Position is outside UTF-8 text".into());
        }
        let line = text.line_of(byte);
        let range = text.line_range(line);
        if byte > range.end {
            return Err("Position is inside a line ending".into());
        }
        let character = match self {
            Self::Utf8 => byte - range.start,
            Self::Utf16 => text
                .slice(range.start..byte)
                .chunks()
                .map(|s| s.encode_utf16().count())
                .sum(),
        };
        Ok(Position {
            line: u32::try_from(line).map_err(|_| "Line overflow")?,
            character: u32::try_from(character).map_err(|_| "Column overflow")?,
        })
    }
    pub fn offset(self, text: &TextBuffer, position: Position) -> Result<usize, String> {
        let line = position.line as usize;
        if line >= text.line_count() {
            return Err("LSP line is outside the document".into());
        }
        let range = text.line_range(line);
        let column = position.character as usize;
        if self == Self::Utf8 {
            let byte = range.start + column.min(range.len());
            return text
                .is_char_boundary(byte)
                .then_some(byte)
                .ok_or("LSP column splits UTF-8".into());
        }
        let mut units = 0;
        let mut byte = range.start;
        for chunk in text.slice(range.clone()).chunks() {
            for c in chunk.chars() {
                if units == column {
                    return Ok(byte);
                }
                units += c.len_utf16();
                byte += c.len_utf8();
                if units > column {
                    return Err("LSP column splits a surrogate pair".into());
                }
            }
        }
        Ok(range.end) // Protocol columns beyond EOL are clamped.
    }
    pub fn range(self, text: &TextBuffer, range: ProtocolRange) -> Result<Range<usize>, String> {
        let start = self.offset(text, range.start)?;
        let end = self.offset(text, range.end)?;
        if start > end {
            return Err("LSP range is reversed".into());
        }
        Ok(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn a_servers_uri_names_the_same_file_as_a_canonical_path() {
        // What kotlin-lsp answers Go to Definition on a declaration with.
        let uri = FileUri::parse("file:///c%3A/Users/a/Album%20Content.kt").unwrap();
        let canonical = Path::new(r"\\?\C:\Users\a\Album Content.kt");
        assert!(same_file(&uri.path(), canonical));
        assert!(same_file(&uri.path(), Path::new(r"C:\users\A\album content.kt")));
        assert!(!same_file(&uri.path(), Path::new(r"C:\Users\a\Other.kt")));
    }
    #[test]
    fn positions_are_protocol_units_not_display_cells() {
        let text = TextBuffer::from("a\t🙂e\u{301}\r\nnext\rfinal\n");
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for byte in [0, 1, 2, 6, 7, 9, 11, 15, 16, 21, 22] {
                let p = encoding.position(&text, byte).unwrap();
                assert_eq!(encoding.offset(&text, p).unwrap(), byte);
            }
        }
        assert_eq!(Encoding::Utf16.position(&text, 6).unwrap().character, 4);
        assert!(
            Encoding::Utf16
                .offset(
                    &text,
                    Position {
                        line: 0,
                        character: 3
                    }
                )
                .is_err()
        );
        assert!(
            Encoding::Utf8
                .offset(
                    &text,
                    Position {
                        line: 0,
                        character: 3
                    }
                )
                .is_err()
        );
        assert!(Encoding::Utf16.position(&text, 10).is_err());
    }
    #[test]
    fn local_uri_boundary_round_trips_and_refuses_foreign_sources() {
        #[cfg(windows)]
        let path = Path::new(r"C:\tmp\a b🙂%#.rs");
        #[cfg(windows)]
        {
            let uri = FileUri::from_path(path).unwrap();
            assert!(
                uri.as_str().starts_with("file:///C:/tmp/a%20b"),
                "{}",
                uri.as_str()
            );
            // Servers may lowercase or escape the drive; both name the same file.
            for other in ["file:///c:/tmp/x.rs", "file:///c%3A/tmp/x.rs"] {
                assert_eq!(
                    FileUri::parse(other).unwrap().as_str(),
                    "file:///C:/tmp/x.rs"
                );
            }
            let verbatim = FileUri::from_path(Path::new(r"\\?\C:\tmp\x.rs")).unwrap();
            assert_eq!(verbatim.as_str(), "file:///C:/tmp/x.rs");
        }
        #[cfg(not(windows))]
        let path = Path::new("/tmp/a b🙂%#?.rs");
        let uri = FileUri::from_path(path).unwrap();
        assert_eq!(FileUri::parse(uri.as_str()).unwrap().path(), path);
        for value in [
            "file://host/a",
            "file:///a%",
            "file:///a%00",
            "file:///a#x",
            "ssh:///a",
            "file:///a%ff",
        ] {
            assert!(FileUri::parse(value).is_err(), "{value}");
        }
    }
}

#[cfg(test)]
mod library_tests {
    use super::*;

    #[test]
    fn library_locations_become_cached_files_that_map_back() {
        let uri = "jar:///c%3A/repo/.kotlin/metadata/runtime-1.12.0-commonMain.klib!/default/linkdata/package_androidx.compose.runtime/06_runtime.knm";
        let file = location_uri(uri).unwrap();
        let path = file.path();
        assert!(path.ends_with("runtime-1.12.0-commonMain.klib/default/linkdata/package_androidx.compose.runtime/06_runtime.kt"));
        assert_eq!(library_uri(&path).as_deref(), Some(uri));
        let sources = location_uri("jar:file:///home/me/.gradle/ktor-server-core-3.5.1-sources.jar!/commonMain/io/ktor/Application.kt").unwrap();
        assert!(
            sources
                .path()
                .ends_with("ktor-server-core-3.5.1-sources.jar/commonMain/io/ktor/Application.kt")
        );
        assert!(location_uri("https://example.com/a.kt").is_err());
        // Nothing climbs out of the cache.
        let sneaky = location_uri("jar:///a.jar!/../../etc/passwd")
            .unwrap()
            .path();
        assert!(sneaky.starts_with(crate::lsp::transport::cache_directory()));
    }
}
