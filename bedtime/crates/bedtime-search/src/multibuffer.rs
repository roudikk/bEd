//! Find in Files' results as one editable text (Zed's multibuffer): every
//! match with a little context, each file under a header. Edit there and
//! save (Ctrl+S): each excerpt's lines are written back to its file, where
//! it still reads as it did; an excerpt whose file changed meanwhile is
//! left alone and said so.
use bedtime_document::{
    DocumentSource, SourceError, SourceId, SourceLoad, SourceVersion, TextBuffer,
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Lines of context kept around each match.
const CONTEXT: usize = 2;
/// Files, and excerpts, at most.
const MAX_FILES: usize = 200;
const MAX_EXCERPTS: usize = 2_000;
const SEPARATOR: &str = "⋯";
const INTRO: &str = "// Edit the results here and save (Ctrl+S): each excerpt's lines are written back to its file.";

/// Some lines of a file, as they were read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Excerpt {
    pub path: PathBuf,
    /// Its first line, from 0.
    pub first: usize,
    pub lines: Vec<String>,
}

/// The lines of `text` around `lines` (from 0), overlapping ones joined.
pub(crate) fn excerpts(path: &Path, text: &str, lines: &[usize]) -> Vec<Excerpt> {
    let all: Vec<&str> = text.lines().collect();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut wanted: Vec<usize> = lines.to_vec();
    wanted.sort_unstable();
    wanted.dedup();
    for line in wanted {
        if line >= all.len() {
            continue;
        }
        let range = line.saturating_sub(CONTEXT)..(line + CONTEXT + 1).min(all.len());
        match ranges.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => ranges.push(range),
        }
    }
    ranges
        .into_iter()
        .map(|range| Excerpt {
            path: path.to_owned(),
            first: range.start,
            lines: all[range].iter().map(|line| line.trim_end_matches('\r').to_owned()).collect(),
        })
        .collect()
}

fn header(path: &Path, root: Option<&Path>) -> String {
    let shown = root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    format!("── {shown} ──")
}

/// The text the excerpts show as.
pub(crate) fn render(excerpts: &[Excerpt], root: Option<&Path>) -> String {
    let mut out = format!("{INTRO}\n");
    let mut last: Option<&Path> = None;
    for excerpt in excerpts {
        if last != Some(excerpt.path.as_path()) {
            out.push_str(&format!("\n{}\n", header(&excerpt.path, root)));
            last = Some(&excerpt.path);
        } else {
            out.push_str(SEPARATOR);
            out.push('\n');
        }
        for line in &excerpt.lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Each excerpt's lines as `text` has them now, in order.
pub(crate) fn parse(text: &str, excerpts: &[Excerpt], root: Option<&Path>) -> Result<Vec<Vec<String>>, String> {
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut current: Option<Vec<String>> = None;
    let mut headers = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with("── ") && line.ends_with(" ──") {
            if let Some(done) = current.take() {
                found.push(trim_blank_end(done));
            }
            headers.push(line.to_owned());
            current = Some(Vec::new());
        } else if line == SEPARATOR && current.is_some() {
            found.push(current.take().unwrap());
            current = Some(Vec::new());
        } else if let Some(lines) = &mut current {
            lines.push(line.to_owned());
        }
    }
    if let Some(done) = current.take() {
        found.push(trim_blank_end(done));
    }
    // The headers and separators as they were: the excerpts line up.
    let mut expected = Vec::new();
    let mut last: Option<&Path> = None;
    for excerpt in excerpts {
        if last != Some(excerpt.path.as_path()) {
            expected.push(header(&excerpt.path, root));
            last = Some(&excerpt.path);
        }
    }
    if headers != expected || found.len() != excerpts.len() {
        return Err("Keep the ── file ── lines and the ⋯ lines between excerpts as they are".into());
    }
    Ok(found)
}

/// The blank line before the next header belongs to no excerpt.
fn trim_blank_end(mut lines: Vec<String>) -> Vec<String> {
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// Write `edited` (each excerpt's lines) back to their files: the excerpts
/// as they now are, and what couldn't be written.
pub(crate) fn apply(excerpts: &[Excerpt], edited: Vec<Vec<String>>) -> (Vec<Excerpt>, Vec<String>) {
    let mut problems = Vec::new();
    let mut next: Vec<Excerpt> = excerpts.to_vec();
    let mut at = 0;
    while at < excerpts.len() {
        let path = excerpts[at].path.clone();
        let end = excerpts[at..].iter().position(|e| e.path != path).map_or(excerpts.len(), |n| at + n);
        let changed = (at..end).any(|index| excerpts[index].lines != edited[index]);
        if changed {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let crlf = text.contains("\r\n");
                    let final_newline = text.ends_with('\n');
                    let mut lines: Vec<String> = text.lines().map(|l| l.trim_end_matches('\r').to_owned()).collect();
                    // From the end, so earlier excerpts' lines stay put.
                    for index in (at..end).rev() {
                        let excerpt = &excerpts[index];
                        if excerpt.lines == edited[index] {
                            continue;
                        }
                        let range = excerpt.first..excerpt.first + excerpt.lines.len();
                        if lines.get(range.clone()) == Some(&excerpt.lines[..]) {
                            lines.splice(range, edited[index].iter().cloned());
                            next[index].lines = edited[index].clone();
                        } else {
                            problems.push(format!(
                                "{} changed since the search: lines {}–{} left alone",
                                path.display(),
                                excerpt.first + 1,
                                excerpt.first + excerpt.lines.len()
                            ));
                        }
                    }
                    let ending = if crlf { "\r\n" } else { "\n" };
                    let mut out = lines.join(ending);
                    if final_newline {
                        out.push_str(ending);
                    }
                    if let Err(error) = std::fs::write(&path, out) {
                        problems.push(format!("{}: {error}", path.display()));
                    }
                }
                Err(error) => problems.push(format!("{}: {error}", path.display())),
            }
            // Later excerpts in the file moved by what earlier ones gained.
            let mut shift: isize = 0;
            for index in at..end {
                next[index].first = (next[index].first as isize + shift).max(0) as usize;
                shift += next[index].lines.len() as isize - excerpts[index].lines.len() as isize;
            }
        }
        at = end;
    }
    (next, problems)
}

struct State {
    excerpts: Vec<Excerpt>,
    version: u64,
}

/// The results as a document: loading shows them, saving writes them back.
pub(crate) struct Multibuffer {
    id: SourceId,
    title: String,
    root: Option<PathBuf>,
    state: Arc<Mutex<State>>,
    /// What saving couldn't do, for the panel to say.
    pub problems: Arc<Mutex<Vec<String>>>,
}

impl Multibuffer {
    pub fn new(title: String, root: Option<PathBuf>, excerpts: Vec<Excerpt>) -> Self {
        Self {
            id: SourceId::new(),
            title,
            root,
            state: Arc::new(Mutex::new(State { excerpts, version: 1 })),
            problems: Arc::default(),
        }
    }
}

/// Excerpts for search results: each file's matched lines, read now.
pub(crate) fn for_results(files: &[(PathBuf, Vec<usize>)]) -> Vec<Excerpt> {
    let mut all = Vec::new();
    for (path, lines) in files.iter().take(MAX_FILES) {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        all.extend(excerpts(path, &text, lines));
        if all.len() >= MAX_EXCERPTS {
            break;
        }
    }
    all
}

impl DocumentSource<TextBuffer> for Multibuffer {
    fn id(&self) -> SourceId {
        self.id
    }

    fn title(&self) -> String {
        self.title.clone()
    }

    fn load(&self) -> Result<SourceLoad<TextBuffer>, SourceError> {
        let state = self.state.lock().unwrap();
        Ok(SourceLoad {
            model: TextBuffer::from(render(&state.excerpts, self.root.as_deref()).as_str()),
            version: Some(SourceVersion(state.version.to_string())),
            saved: true,
        })
    }

    fn save(&self, model: TextBuffer, _: Option<SourceVersion>) -> Result<Option<SourceVersion>, SourceError> {
        let mut state = self.state.lock().unwrap();
        let edited = parse(&model.to_string(), &state.excerpts, self.root.as_deref()).map_err(SourceError::Failed)?;
        let (next, problems) = apply(&state.excerpts, edited);
        state.excerpts = next;
        state.version += 1;
        *self.problems.lock().unwrap() = problems.clone();
        if !problems.is_empty() {
            return Err(SourceError::Failed(problems.join("\n")));
        }
        Ok(Some(SourceVersion(state.version.to_string())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_in_the_results_go_back_to_their_files() {
        let folder = std::env::temp_dir().join(format!("bed-multibuffer-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("a.txt");
        let text: String = (1..=20).map(|n| format!("line {n}\r\n")).collect();
        std::fs::write(&file, &text).unwrap();
        // Matches on lines 3 and 15 (from 1): two excerpts.
        let found = excerpts(&file, &text, &[2, 14]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].first, 0);
        assert_eq!(found[1].lines, vec!["line 13", "line 14", "line 15", "line 16", "line 17"]);
        let shown = render(&found, Some(&folder));
        assert!(shown.contains("── a.txt ──"));
        // Change line 3, add a line after line 15.
        let changed = shown.replace("line 3\n", "LINE THREE\n").replace("line 15\n", "line 15\nnew\n");
        let edited = parse(&changed, &found, Some(&folder)).unwrap();
        let (next, problems) = apply(&found, edited);
        assert!(problems.is_empty(), "{problems:?}");
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.contains("line 2\r\nLINE THREE\r\nline 4\r\n"));
        assert!(after.contains("line 15\r\nnew\r\nline 16\r\n"));
        assert_eq!(next[1].first, 12);
        // A header taken out: refused.
        assert!(parse(&changed.replace("── a.txt ──", ""), &found, Some(&folder)).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
