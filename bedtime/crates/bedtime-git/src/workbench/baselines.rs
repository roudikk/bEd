//! The committed text of each file editors show (`LineBaselines`), for the
//! gutter's change marks. Read with one `git cat-file --batch` for the files
//! newly opened, and again for all of them when HEAD moves (a commit, a
//! checkout, a pull). HEAD is checked every few seconds while editors are
//! open; nothing runs while none are.
use bedtime_code::{Baseline, BlameCommit, EditorDefaults, EditorPanel, FileBlame, LineBaselines};
use bedtime_document::text::TextBuffer;
use bedtime_workbench::*;
use bevy::prelude::*;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How often HEAD is checked while editors are open.
const CHECK: Duration = Duration::from_secs(4);
/// Committed files past this size get no marks.
const LARGEST: usize = 8 * 1024 * 1024;

#[derive(Resource, Default)]
pub(super) struct BaselineReader {
    /// The commit the baselines are from.
    head: Option<String>,
    /// The files read for `head` (with a committed text or without).
    read: BTreeSet<PathBuf>,
    checked: Option<Instant>,
    task: Option<ManagedTask<Result<Read, String>>>,
    next_id: u64,
    /// The blame being read: its file and baseline.
    blaming: Option<(PathBuf, u64, ManagedTask<Result<FileBlame, String>>)>,
    /// Blames that failed (a file Git can't blame), not asked again.
    unblamable: BTreeSet<(PathBuf, u64)>,
}

struct Read {
    head: Option<String>,
    /// Every file asked for when HEAD moved, else the new ones.
    files: Vec<(PathBuf, Option<TextBuffer>)>,
    all: bool,
}

pub(super) fn update(world: &mut World) {
    if world
        .get_resource::<ManagedWork>()
        .is_none_or(ManagedWork::is_closing)
    {
        return;
    }
    let on = world
        .get_resource::<EditorDefaults>()
        .is_none_or(|defaults| defaults.change_marks || defaults.inline_blame);
    let Some(root) = world.get_resource::<Root>().map(|root| root.0.clone()).filter(|_| on) else {
        if let Some(mut baselines) = world.get_resource_mut::<LineBaselines>()
            && (!baselines.files.is_empty() || !baselines.blames.is_empty())
        {
            baselines.files.clear();
            baselines.blames.clear();
        }
        world.remove_resource::<BaselineReader>();
        return;
    };
    let documents: Vec<DocumentId> = world
        .query_filtered::<&DocumentReference, With<EditorPanel>>()
        .iter(world)
        .map(DocumentReference::document)
        .collect();
    let wanted: BTreeSet<PathBuf> = documents
        .into_iter()
        .filter_map(|document| world.bedtime().document_file(document))
        .filter(|file| file.starts_with(&root))
        .collect();
    let mut reader = world.remove_resource::<BaselineReader>().unwrap_or_default();
    if let Some(task) = reader.task.take() {
        match task.try_recv() {
            Ok(Ok(read)) => {
                let mut baselines = world.get_resource_or_init::<LineBaselines>();
                if read.all {
                    reader.read.clear();
                    baselines.files.clear();
                }
                reader.head = read.head;
                for (file, text) in read.files {
                    reader.read.insert(file.clone());
                    match text {
                        Some(text) => {
                            reader.next_id += 1;
                            let id = reader.next_id;
                            baselines.files.insert(file, Baseline { id, text });
                        }
                        None => {
                            baselines.files.remove(&file);
                        }
                    }
                }
            }
            // Not a repository, or Git failed: tried again at the next check.
            Ok(Err(_)) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => reader.task = Some(task),
            Err(_) => {}
        }
    }
    // Closed files' baselines go.
    reader.read.retain(|file| wanted.contains(file));
    if let Some(mut baselines) = world.get_resource_mut::<LineBaselines>()
        && (baselines.files.keys().any(|file| !wanted.contains(file))
            || baselines.blames.keys().any(|file| !wanted.contains(file)))
    {
        baselines.files.retain(|file, _| wanted.contains(file));
        baselines.blames.retain(|file, _| wanted.contains(file));
    }
    blame(world, &mut reader, &root);
    let new: Vec<PathBuf> = wanted
        .iter()
        .filter(|file| !reader.read.contains(*file))
        .cloned()
        .collect();
    // Power Save Mode: HEAD isn't polled (new files are still read).
    let saving = world
        .get_resource::<bedtime_workbench::PowerSaveMode>()
        .is_some_and(|mode| mode.0);
    let due = !saving && reader.checked.is_none_or(|at| at.elapsed() >= CHECK);
    if reader.task.is_none() && !wanted.is_empty() && (due || !new.is_empty()) {
        reader.checked = Some(Instant::now());
        let head = reader.head.clone();
        let all: Vec<PathBuf> = wanted.into_iter().collect();
        if let Ok(task) = world.resource_mut::<ManagedWork>().spawn_task(
            None,
            "Read committed files",
            move |cancel| {
                let flag = Arc::new(AtomicBool::new(false));
                let watch = flag.clone();
                std::thread::scope(|scope| {
                    let worker = scope.spawn(|| read(&root, head, all, new, &watch));
                    while !worker.is_finished() {
                        if cancel.is_cancelled() {
                            flag.store(true, Ordering::Release);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    worker.join().unwrap_or_else(|_| Err("The reader panicked".into()))
                })
            },
        ) {
            reader.task = Some(task);
        }
    }
    world.insert_resource(reader);
}

/// Read the blame an editor wants (one at a time), for the commit its
/// baseline is from.
fn blame(world: &mut World, reader: &mut BaselineReader, root: &Path) {
    let Some(mut baselines) = world.get_resource_mut::<LineBaselines>() else {
        return;
    };
    let wanted = std::mem::take(&mut baselines.wanted_blame);
    if let Some((file, id, task)) = reader.blaming.take() {
        match task.try_recv() {
            Ok(Ok(mut blame)) => {
                if baselines.files.get(&file).is_some_and(|b| b.id == id) {
                    blame.baseline = id;
                    baselines.blames.insert(file, Arc::new(blame));
                }
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                reader.unblamable.insert((file, id));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                reader.blaming = Some((file, id, task));
                return;
            }
        }
    }
    let (Some(head), true) = (reader.head.clone(), reader.blaming.is_none()) else {
        return;
    };
    let next = wanted.into_iter().find_map(|file| {
        let id = baselines.files.get(&file)?.id;
        let current = baselines.blames.get(&file).is_some_and(|b| b.baseline == id);
        (!current && !reader.unblamable.contains(&(file.clone(), id))).then_some((file, id))
    });
    let Some((file, id)) = next else {
        return;
    };
    let root = root.to_path_buf();
    let path = file.clone();
    if let Ok(task) = world.resource_mut::<ManagedWork>().spawn_task(
        None,
        "Read Git blame",
        move |cancel| {
            let flag = Arc::new(AtomicBool::new(false));
            let watch = flag.clone();
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| read_blame(&root, &head, &path, &watch));
                while !worker.is_finished() {
                    if cancel.is_cancelled() {
                        flag.store(true, Ordering::Release);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                worker.join().unwrap_or_else(|_| Err("The reader panicked".into()))
            })
        },
    ) {
        reader.blaming = Some((file, id, task));
    }
}

fn read_blame(root: &Path, head: &str, file: &Path, cancel: &Arc<AtomicBool>) -> Result<FileBlame, String> {
    let relative = file.strip_prefix(root).unwrap_or(file);
    let relative = relative.to_string_lossy().replace('\\', "/");
    let run = crate::process::git(
        root,
        &["blame", "--porcelain", head, "--", &relative],
        None,
        cancel,
    )
    .and_then(|run| run.checked())
    .map_err(|error| error.to_string())?;
    let user = crate::process::git(root, &["config", "user.name"], None, cancel)
        .ok()
        .map(|run| String::from_utf8_lossy(&run.stdout).trim().to_owned())
        .filter(|name| !name.is_empty());
    Ok(parse_blame(&String::from_utf8_lossy(&run.stdout), user.as_deref()))
}

/// `git blame --porcelain`: each line's commit, each commit's details the
/// first time it's named.
fn parse_blame(out: &str, user: Option<&str>) -> FileBlame {
    let mut blame = FileBlame::default();
    let mut index: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut current: Option<u32> = None;
    let mut lines = out.lines();
    while let Some(line) = lines.next() {
        if let Some(_content) = line.strip_prefix('\t') {
            continue;
        }
        let mut words = line.split(' ');
        let first = words.next().unwrap_or_default();
        if first.len() == 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            let final_line: usize = words.nth(1).and_then(|n| n.parse().ok()).unwrap_or(0);
            let next = blame.commits.len() as u32;
            let at = *index.entry(first.to_owned()).or_insert_with(|| {
                blame.commits.push(BlameCommit {
                    hash: first.to_owned(),
                    ..Default::default()
                });
                next
            });
            current = Some(at);
            if final_line > 0 {
                if blame.lines.len() < final_line {
                    blame.lines.resize(final_line, at);
                }
                blame.lines[final_line - 1] = at;
            }
            continue;
        }
        let Some(at) = current else {
            continue;
        };
        let commit = &mut blame.commits[at as usize];
        let rest = line.split_once(' ').map_or("", |(_, rest)| rest);
        match first {
            "author" => {
                commit.author = rest.to_owned();
                commit.yours = user == Some(rest);
            }
            "author-time" => commit.time = rest.parse().unwrap_or(0),
            "summary" => commit.summary = rest.to_owned(),
            _ => {}
        }
    }
    blame
}

/// HEAD, and the files' committed texts: all of them if HEAD moved from
/// `head`, else the `new` ones.
fn read(
    root: &Path,
    head: Option<String>,
    all: Vec<PathBuf>,
    new: Vec<PathBuf>,
    cancel: &Arc<AtomicBool>,
) -> Result<Read, String> {
    let run = crate::process::git(root, &["rev-parse", "--verify", "-q", "HEAD"], None, cancel)
        .map_err(|error| error.to_string())?;
    let current = run
        .status
        .success()
        .then(|| String::from_utf8_lossy(&run.stdout).trim().to_owned())
        .filter(|head| !head.is_empty());
    let moved = current != head;
    let files = if moved { all } else { new };
    let Some(commit) = &current else {
        // No commits yet: nothing is committed.
        return Ok(Read {
            head: current,
            files: files.into_iter().map(|file| (file, None)).collect(),
            all: moved,
        });
    };
    if files.is_empty() {
        return Ok(Read {
            head: current,
            files: Vec::new(),
            all: false,
        });
    }
    // `commit:./path` is relative to the folder Git runs in: the workspace,
    // which may be inside the repository.
    let mut input = Vec::new();
    for file in &files {
        let relative = file.strip_prefix(root).unwrap_or(file);
        let relative = relative.to_string_lossy().replace('\\', "/");
        input.extend_from_slice(format!("{commit}:./{relative}\n").as_bytes());
    }
    let run = crate::process::git(root, &["cat-file", "--batch"], Some(&input), cancel)
        .and_then(|run| run.checked())
        .map_err(|error| error.to_string())?;
    let texts = parse_batch(&run.stdout, files.len());
    Ok(Read {
        head: current,
        files: files.into_iter().zip(texts).collect(),
        all: moved,
    })
}

/// `git cat-file --batch`'s answers, in order: each blob's text, `None` for
/// what's missing, binary or too big.
fn parse_batch(mut out: &[u8], count: usize) -> Vec<Option<TextBuffer>> {
    let mut texts = Vec::with_capacity(count);
    while texts.len() < count {
        let Some(end) = out.iter().position(|&b| b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&out[..end]).into_owned();
        out = &out[end + 1..];
        let mut words = header.split(' ');
        let (_, kind, size) = (words.next(), words.next(), words.next());
        let size = size.and_then(|size| size.parse::<usize>().ok());
        match (kind, size) {
            (Some(kind), Some(size)) if size <= out.len() => {
                let bytes = &out[..size];
                out = &out[(size + 1).min(out.len())..];
                texts.push(
                    (kind == "blob" && size <= LARGEST && !bytes.contains(&0))
                        .then(|| std::str::from_utf8(bytes).ok().map(TextBuffer::from))
                        .flatten(),
                );
            }
            // "<object> missing" (not in that commit), or ambiguous.
            _ => texts.push(None),
        }
    }
    texts.resize_with(count, || None);
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_blame_names_each_lines_commit() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let out = format!(
            "{a} 1 1 2\nauthor Ada\nauthor-time 100\nsummary First\nfilename f\n\tone\n\
             {a} 2 2\n\ttwo\n\
             {b} 3 3 1\nauthor Bo\nauthor-time 200\nsummary Second\nfilename f\n\tthree\n"
        );
        let blame = parse_blame(&out, Some("Bo"));
        assert_eq!(blame.lines, [0, 0, 1]);
        assert_eq!(blame.commits[0].author, "Ada");
        assert_eq!(blame.commits[0].summary, "First");
        assert!(!blame.commits[0].yours);
        assert_eq!(blame.commits[1].time, 200);
        assert!(blame.commits[1].yours);
    }

    #[test]
    fn batch_answers_are_read_in_order() {
        let out = b"abc blob 4\nfoo\n\nHEAD:./gone missing\ndef blob 3\nb\0c\n";
        let texts = parse_batch(out, 3);
        assert_eq!(texts[0].as_ref().map(|t| t.to_string()), Some("foo\n".into()));
        assert!(texts[1].is_none());
        assert!(texts[2].is_none(), "binary");
    }

    #[test]
    fn committed_texts_come_from_head_and_follow_it() {
        let dir = std::env::temp_dir().join(format!("bed-baselines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        std::fs::write(dir.join("src/a.txt"), "one\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "one"]);
        let cancel = Arc::new(AtomicBool::new(false));
        let a = dir.join("src/a.txt");
        let new = dir.join("new.txt");
        let first = read(&dir, None, vec![a.clone(), new.clone()], Vec::new(), &cancel).unwrap();
        assert!(first.all);
        assert_eq!(first.files[0].1.as_ref().map(|t| t.to_string()), Some("one\n".into()));
        assert!(first.files[1].1.is_none());
        // HEAD unchanged: only the new files are read.
        let again = read(&dir, first.head.clone(), vec![a.clone()], Vec::new(), &cancel).unwrap();
        assert!(!again.all && again.files.is_empty());
        std::fs::write(&a, "two\n").unwrap();
        git(&["commit", "-qam", "two"]);
        let moved = read(&dir, first.head, vec![a.clone()], Vec::new(), &cancel).unwrap();
        assert!(moved.all);
        assert_eq!(moved.files[0].1.as_ref().map(|t| t.to_string()), Some("two\n".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
