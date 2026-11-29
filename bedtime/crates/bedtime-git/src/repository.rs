use crate::{
    ConflictChoice, Diff, DiffLine, DiffSide, Error, ErrorKind, Hunk, LineKind, Operation, Output,
    RepositoryOperation, Result, Status, StatusEntry,
    process::{self, Run},
};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// How long an operation waits for another of this app's on the repository.
const LOCK_WAIT: Duration = Duration::from_secs(15);
/// How often, and how many times, a command is run again while another Git
/// process (a terminal, an agent) holds a lock file: about three seconds.
const LOCK_RETRY: Duration = Duration::from_millis(150);
const LOCK_RETRIES: usize = 20;

/// The edition of the crate `file` is in (its nearest Cargo.toml's), for
/// rustfmt; 2021 when it doesn't say.
fn rust_edition(file: &Path) -> String {
    for folder in file.ancestors().skip(1) {
        if let Ok(text) = fs::read_to_string(folder.join("Cargo.toml")) {
            return text
                .lines()
                .find_map(|line| {
                    let value = line.trim().strip_prefix("edition")?.trim_start().strip_prefix('=')?;
                    Some(value.trim().trim_matches('"').to_owned())
                })
                .filter(|edition| edition.len() == 4 && edition.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or_else(|| "2021".into());
        }
    }
    "2021".into()
}

fn locks() -> &'static Mutex<std::collections::HashSet<PathBuf>> {
    static LOCKS: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    LOCKS.get_or_init(Mutex::default)
}

struct RepositoryLock(PathBuf);

impl RepositoryLock {
    /// Waits for another operation on this repository to finish (another
    /// window, or a linked worktree), rather than failing at once.
    fn acquire(key: PathBuf, canceled: &AtomicBool) -> Result<Self> {
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            if locks().lock().unwrap().insert(key.clone()) {
                return Ok(Self(key));
            }
            if canceled.load(Ordering::Acquire) {
                return Err(Error::new(ErrorKind::Canceled, "Git operation canceled"));
            }
            if Instant::now() >= deadline {
                return Err(Error::new(
                    ErrorKind::Busy,
                    "Another Git operation is still running for this repository",
                ));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for RepositoryLock {
    fn drop(&mut self) {
        locks().lock().unwrap().remove(&self.0);
    }
}

struct Repository {
    root: PathBuf,
    workspace: PathBuf,
    /// This checkout's Git directory (a linked worktree has its own).
    git_dir: PathBuf,
    /// The repository's, shared by its linked worktrees.
    common_dir: PathBuf,
    canceled: Arc<AtomicBool>,
}

impl Repository {
    fn open(root: &Path, canceled: Arc<AtomicBool>) -> Result<Option<Self>> {
        let workspace = bedtime_filesystem::canonicalize(root)?;
        let run = process::git(
            &workspace,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
            None,
            &canceled,
        )?;
        if !run.status.success() {
            if String::from_utf8_lossy(&run.stderr).contains("not a git repository") {
                return Ok(None);
            }
            return run.checked().map(|_| None);
        }
        // One line each, last first: a folder's name may hold a newline.
        let mut lines = text_line(&run.stdout)?.rsplitn(3, '\n');
        let (Some(common_dir), Some(git_dir), Some(root)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return Err(Error::new(
                ErrorKind::Failed,
                "Malformed Git repository paths",
            ));
        };
        Ok(Some(Self {
            root: bedtime_filesystem::canonicalize(root)?,
            workspace,
            git_dir: PathBuf::from(git_dir),
            common_dir: PathBuf::from(common_dir),
            canceled,
        }))
    }

    /// Runs Git, again for a few seconds while another Git process holds a
    /// lock file: Git stops before changing anything when it can't lock.
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<Run> {
        self.run_within(args, input, process::MAX_BYTES)
    }

    fn run_within(&self, args: &[&str], input: Option<&[u8]>, limit: usize) -> Result<Run> {
        let mut tries = 0;
        loop {
            let run = process::git_within(&self.root, args, input, &self.canceled, limit)?;
            if run.status.success() || tries == LOCK_RETRIES || !lock_held(&run.stderr) {
                return Ok(run);
            }
            tries += 1;
            thread::sleep(LOCK_RETRY);
        }
    }

    fn checked(&self, args: &[&str], input: Option<&[u8]>) -> Result<Run> {
        self.run(args, input)?.checked()
    }

    fn writable(&self) -> Result<()> {
        if self.workspace != self.root {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Open the repository root as the workspace before changing Git state",
            ));
        }
        Ok(())
    }

    fn path(&self, path: &str) -> Result<PathBuf> {
        let relative = Path::new(path);
        if path.is_empty()
            || path.contains('\0')
            || relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || relative.components().any(|part| part.as_os_str() == ".git")
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Git paths must be literal repository-relative filenames",
            ));
        }
        let absolute = self.root.join(relative);
        // Follow parents, never the final entry: staging a symlink stages the
        // link itself, including one whose target is outside the repository.
        let parent = absolute.parent().unwrap();
        let ancestor = parent
            .ancestors()
            .find(|ancestor| ancestor.exists())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::PermissionDenied,
                    "Git path has no repository parent",
                )
            })?;
        let parent = bedtime_filesystem::canonicalize(ancestor)?;
        if !parent.starts_with(&self.workspace) {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "Git path escapes workspace",
            ));
        }
        Ok(absolute)
    }

    fn key(&self) -> Result<PathBuf> {
        Ok(bedtime_filesystem::canonicalize(&self.common_dir)?)
    }

    /// Whether `folder` is a linked worktree of this repository: its `.git`
    /// file names a gitdir in `worktrees` (the common dir's).
    fn linked_worktree(&self, worktrees: &Path, folder: &str) -> bool {
        let folder = self.root.join(folder);
        let Ok(link) = fs::read_to_string(folder.join(".git")) else {
            return false;
        };
        link.trim_end()
            .strip_prefix("gitdir: ")
            .and_then(|gitdir| bedtime_filesystem::canonicalize(folder.join(gitdir)).ok())
            .is_some_and(|gitdir| gitdir.parent() == Some(worktrees))
    }

    fn operation(&self) -> RepositoryOperation {
        for (name, operation) in [
            ("rebase-merge", RepositoryOperation::Rebase),
            ("rebase-apply", RepositoryOperation::Rebase),
            ("MERGE_HEAD", RepositoryOperation::Merge),
            ("CHERRY_PICK_HEAD", RepositoryOperation::CherryPick),
            ("REVERT_HEAD", RepositoryOperation::Revert),
        ] {
            if self.git_dir.join(name).exists() {
                return operation;
            }
        }
        RepositoryOperation::None
    }

    fn head(&self) -> Result<Option<String>> {
        let run = self.run(&["rev-parse", "--verify", "HEAD"], None)?;
        if run.status.success() {
            Ok(Some(text_line(&run.stdout)?.to_owned()))
        } else {
            Ok(None)
        }
    }

    fn status(&self) -> Result<Status> {
        self.scan(true)
    }

    /// The status without the branch list: what operations check.
    fn entries(&self) -> Result<Status> {
        self.scan(false)
    }

    fn scan(&self, branches: bool) -> Result<Status> {
        let run = self.checked(
            &[
                "status",
                "--porcelain=v2",
                "-z",
                "--branch",
                "--untracked-files=all",
            ],
            None,
        )?;
        let mut status = Status {
            root: path_text(&self.root)?,
            writable: self.root == self.workspace,
            operation: self.operation(),
            ..Status::default()
        };
        let mut records = run
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty());
        while let Some(record) = records.next() {
            // A filename that isn't UTF-8 can't be shown or named here: leave
            // it out (with a rename's old path) rather than fail the status.
            let Ok(text) = std::str::from_utf8(record) else {
                if record[0] == b'2' {
                    records.next();
                }
                continue;
            };
            if let Some(head) = text.strip_prefix("# branch.oid ") {
                if head != "(initial)" {
                    status.head = Some(head.into());
                }
            } else if let Some(branch) = text.strip_prefix("# branch.head ") {
                status.branch = if branch == "(detached)" {
                    "Detached HEAD".into()
                } else {
                    branch.into()
                };
            } else if let Some(upstream) = text.strip_prefix("# branch.upstream ") {
                status.upstream = Some(upstream.into());
            } else if let Some(ab) = text.strip_prefix("# branch.ab ") {
                let mut values = ab.split_whitespace();
                status.ahead = values
                    .next()
                    .and_then(|s| s.strip_prefix('+'))
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                status.behind = values
                    .next()
                    .and_then(|s| s.strip_prefix('-'))
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            } else if let Some(path) = text.strip_prefix("? ") {
                status.entries.push(StatusEntry {
                    path: path.into(),
                    old_path: None,
                    index_status: '?',
                    worktree_status: '?',
                    conflicted: false,
                });
            } else if matches!(record[0], b'1' | b'2' | b'u') {
                let fields = text
                    .splitn(
                        match record[0] {
                            b'1' => 9,
                            b'2' => 10,
                            _ => 11,
                        },
                        ' ',
                    )
                    .collect::<Vec<_>>();
                let path = *fields
                    .last()
                    .ok_or_else(|| Error::new(ErrorKind::Failed, "Malformed Git status"))?;
                let xy = fields
                    .get(1)
                    .filter(|s| s.len() == 2)
                    .ok_or_else(|| Error::new(ErrorKind::Failed, "Malformed Git status"))?
                    .as_bytes();
                let old_path = if record[0] == b'2' {
                    let old = records
                        .next()
                        .ok_or_else(|| Error::new(ErrorKind::Failed, "Missing renamed Git path"))?;
                    let Ok(old) = std::str::from_utf8(old) else {
                        continue;
                    };
                    Some(old.into())
                } else {
                    None
                };
                status.entries.push(StatusEntry {
                    path: path.into(),
                    old_path,
                    index_status: normalize_status(xy[0]),
                    worktree_status: normalize_status(xy[1]),
                    conflicted: record[0] == b'u',
                });
            }
        }
        // A parent repository remains discoverable, but files outside the
        // workspace capability must never become readable through Git.
        status
            .entries
            .retain(|entry| self.root.join(&entry.path).starts_with(&self.workspace));
        // This repository's linked worktrees nested in it (as agents make
        // them) are other checkouts, not untracked folders.
        let folder = |entry: &StatusEntry| entry.index_status == '?' && entry.path.ends_with('/');
        if status.entries.iter().any(folder) {
            let worktrees = self.key()?.join("worktrees");
            status
                .entries
                .retain(|entry| !(folder(entry) && self.linked_worktree(&worktrees, &entry.path)));
        }
        if branches {
            let refs = self.checked(
                &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
                None,
            )?;
            status.branches = String::from_utf8_lossy(&refs.stdout)
                .lines()
                .map(str::to_owned)
                .collect();
            if let Ok(list) = self.checked(&["stash", "list", "--format=%s"], None) {
                status.stashes = String::from_utf8_lossy(&list.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect();
            }
        }
        status.snapshot = fingerprint(&[&run.stdout]);
        Ok(status)
    }

    fn blob(&self, object: &str) -> Result<Vec<u8>> {
        let run = self.run(&["cat-file", "blob", object], None)?;
        if run.status.success() {
            Ok(run.stdout)
        } else {
            Ok(Vec::new())
        }
    }

    fn diff(&self, path: &str, side: DiffSide) -> Result<PreparedDiff> {
        let absolute = self.path(path)?;
        let status = self.entries()?;
        let entry = status.entries.iter().find(|entry| entry.path == path);
        let old_path = entry.and_then(|entry| entry.old_path.clone());
        if let Some(old_path) = old_path.as_deref() {
            self.path(old_path)?;
        }
        let conflicted = entry.is_some_and(|entry| entry.conflicted);
        let old_object = match side {
            DiffSide::Staged => format!("HEAD:{}", old_path.as_deref().unwrap_or(path)),
            DiffSide::Unstaged if conflicted => format!(":2:{path}"),
            DiffSide::Unstaged => format!(":{path}"),
        };
        let index_entries = self
            .checked(&["ls-files", "--stage", "-z", "--", path], None)?
            .stdout;
        let index_mode = index_entries.get(..6);
        let head_entries = self
            .run(
                &[
                    "ls-tree",
                    "-z",
                    "HEAD",
                    "--",
                    old_path.as_deref().unwrap_or(path),
                ],
                None,
            )?
            .stdout;
        let head_mode = head_entries.get(..6);
        let metadata = fs::symlink_metadata(&absolute).ok();
        let symlink = metadata
            .as_ref()
            .is_some_and(|m| m.file_type().is_symlink())
            || index_mode == Some(b"120000")
            || head_mode == Some(b"120000");
        let gitlink = index_mode == Some(b"160000") || head_mode == Some(b"160000");
        let old_bytes = if gitlink {
            self.object_reference(&old_object)?
        } else {
            self.blob(&old_object)?
        };
        let new_bytes = if gitlink {
            match side {
                DiffSide::Staged => self.object_reference(&format!(":{path}"))?,
                DiffSide::Unstaged => {
                    if metadata.as_ref().is_some_and(|m| m.is_dir())
                        && absolute.join(".git").exists()
                        && bedtime_filesystem::canonicalize(&absolute)?.starts_with(&self.workspace)
                    {
                        let run = process::git(
                            &absolute,
                            &["rev-parse", "--verify", "HEAD"],
                            None,
                            &self.canceled,
                        )?;
                        if run.status.success() {
                            format!("Subproject commit {}\n", text_line(&run.stdout)?).into_bytes()
                        } else {
                            Vec::new()
                        }
                    } else {
                        self.object_reference(&format!(":{path}"))?
                    }
                }
            }
        } else {
            match side {
                DiffSide::Staged => self.blob(&format!(":{path}"))?,
                DiffSide::Unstaged => read_entry(&absolute)?,
            }
        };
        let untracked = entry.is_some_and(|entry| entry.index_status == '?');
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--full-index",
            "--binary",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
        ];
        if side == DiffSide::Staged {
            args.push("--cached");
        }
        if untracked && side == DiffSide::Unstaged {
            args.extend(["--no-index", "--", "/dev/null", path]);
        } else {
            args.extend(["--", path]);
            if let Some(old) = old_path.as_deref() {
                args.push(old);
            }
        }
        let run = self.run_within(&args, None, process::MAX_PATCH_BYTES)?;
        if !run.status.success() && !(untracked && run.status.code() == Some(1)) {
            return run.checked().map(|_| unreachable!());
        }
        let patch = run.stdout;
        let (hunks, patches, header) = parse_patch(&patch)?;
        // `binary` is the presentation's non-text summary flag, including
        // symlinks and gitlinks: a text editor must never follow their targets.
        let binary = symlink
            || gitlink
            || old_bytes.contains(&0)
            || new_bytes.contains(&0)
            || patch.windows(16).any(|w| w == b"GIT binary patch");
        let regular = fs::symlink_metadata(&absolute)
            .map(|m| m.is_file())
            .unwrap_or(false);
        let can_apply_hunks = regular
            && !binary
            && !conflicted
            && !untracked
            && old_path.is_none()
            && !patch.starts_with(b"diff --cc")
            && !patch.windows(14).any(|w| w == b"new file mode ")
            && !patch.windows(18).any(|w| w == b"deleted file mode ")
            && !patch.windows(9).any(|w| w == b"old mode ");
        let snapshot = fingerprint(&[path.as_bytes(), &patch, &old_bytes, &new_bytes]);
        Ok(PreparedDiff {
            diff: Diff {
                path: path.into(),
                old_path,
                side,
                snapshot,
                old_bytes,
                new_bytes,
                hunks,
                binary,
                can_apply_hunks,
            },
            patches,
            header,
        })
    }

    fn object_reference(&self, object: &str) -> Result<Vec<u8>> {
        let run = self.run(&["rev-parse", "--verify", object], None)?;
        if run.status.success() {
            Ok(format!("Subproject commit {}\n", text_line(&run.stdout)?).into_bytes())
        } else {
            Ok(Vec::new())
        }
    }

    fn paths(&self, status: &Status, paths: &[String]) -> Result<Vec<String>> {
        let mut result = Vec::new();
        for path in paths {
            self.path(path)?;
            result.push(path.clone());
            if let Some(old) = status
                .entries
                .iter()
                .find(|entry| &entry.path == path)
                .and_then(|entry| entry.old_path.as_ref())
            {
                self.path(old)?;
                result.push(old.clone());
            }
        }
        if result.is_empty() {
            result.push(".".into());
        }
        Ok(covering(&status.entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), result))
    }

    /// The checks `COMMIT_CHECKS` asks for, on the staged files: what they
    /// did, or why the commit mustn't go ahead.
    fn commit_checks(&self) -> Result<String> {
        let checks = crate::COMMIT_CHECKS.load(Ordering::Relaxed);
        if checks == 0 {
            return Ok(String::new());
        }
        let names = |args: &[&str]| -> Result<Vec<String>> {
            Ok(String::from_utf8_lossy(&self.checked(args, None)?.stdout)
                .split('\0')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect())
        };
        let staged = names(&["diff", "--cached", "--name-only", "-z", "--diff-filter=ACMR"])?;
        let mut said = Vec::new();
        if checks & crate::CHECK_REFORMAT != 0 {
            // Only files staged whole: reformatting one partly staged would
            // stage the rest of its changes too.
            let unstaged = names(&["diff", "--name-only", "-z"])?;
            let whole: Vec<&String> = staged.iter().filter(|name| !unstaged.contains(name)).collect();
            let mut formatted = Vec::new();
            let rust: Vec<&String> = whole.iter().copied().filter(|name| name.ends_with(".rs")).collect();
            for file in &rust {
                let path = self.path(file)?;
                let mut command = std::process::Command::new("rustfmt");
                command.arg("--edition").arg(rust_edition(&path)).arg(&path).current_dir(&self.root);
                bedtime_host::hide_console(&mut command);
                match command.output() {
                    Ok(output) if output.status.success() => formatted.push((*file).clone()),
                    Ok(output) => {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            format!(
                                "Reformat before commit: rustfmt couldn't format {file}:\n{}",
                                String::from_utf8_lossy(&output.stderr).trim()
                            ),
                        ));
                    }
                    // No rustfmt: nothing to reformat Rust with.
                    Err(_) => break,
                }
            }
            let kotlin: Vec<&String> = whole
                .iter()
                .copied()
                .filter(|name| name.ends_with(".kt") || name.ends_with(".kts"))
                .collect();
            if !kotlin.is_empty() {
                let mut command = std::process::Command::new(if cfg!(windows) { "ktlint.bat" } else { "ktlint" });
                command.arg("-F").current_dir(&self.root);
                for file in &kotlin {
                    command.arg(file.as_str());
                }
                bedtime_host::hide_console(&mut command);
                // ktlint fixes what it can; what it can't is only reported.
                if command.output().is_ok() {
                    formatted.extend(kotlin.iter().map(|file| (*file).clone()));
                }
            }
            if !formatted.is_empty() {
                let mut args = vec!["add", "--"];
                args.extend(formatted.iter().map(String::as_str));
                self.checked(&args, None)?;
                // Only those reformatting changed are worth saying.
                said.push(format!("Reformatted {} staged file(s)", formatted.len()));
            }
        }
        if checks & crate::CHECK_DETEKT != 0 && staged.iter().any(|name| name.ends_with(".kt") || name.ends_with(".kts")) {
            let wrapper = self.root.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
            let uses_detekt = ["build.gradle.kts", "build.gradle", "gradle/libs.versions.toml"]
                .iter()
                .any(|file| fs::read_to_string(self.root.join(file)).is_ok_and(|text| text.contains("detekt")));
            if wrapper.is_file() && uses_detekt {
                let mut command = std::process::Command::new(&wrapper);
                command.args(["detekt", "--console=plain", "-q"]).current_dir(&self.root);
                bedtime_host::hide_console(&mut command);
                let output = command
                    .output()
                    .map_err(|error| Error::new(ErrorKind::InvalidInput, format!("detekt couldn't run: {error}")))?;
                if !output.status.success() {
                    let text = String::from_utf8_lossy(&output.stdout).into_owned()
                        + &String::from_utf8_lossy(&output.stderr);
                    let tail: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                    let tail = tail[tail.len().saturating_sub(12)..].join("\n");
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        format!("detekt found problems, so nothing was committed:\n{tail}"),
                    ));
                }
                said.push("detekt: no problems".into());
            }
        }
        Ok(said.join("\n"))
    }

    fn done(&self, args: &[&str], input: Option<&[u8]>) -> Result<Output> {
        Ok(Output::Done {
            output: self.checked(args, input)?.log(),
        })
    }

    fn apply_hunk(
        &self,
        path: &str,
        snapshot: &str,
        hunk: usize,
        side: DiffSide,
        discard: bool,
    ) -> Result<Output> {
        let prepared = self.diff(path, side)?;
        if prepared.diff.snapshot != snapshot {
            return Err(stale());
        }
        if !prepared.diff.can_apply_hunks {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "This change must be applied as a whole file",
            ));
        }
        let hunk = prepared
            .patches
            .get(hunk)
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Unknown Git hunk"))?;
        let mut patch = prepared.header;
        patch.extend_from_slice(hunk);
        let mut args = vec!["apply", "--unidiff-zero", "--whitespace=nowarn"];
        if !discard {
            args.push("--cached");
        }
        if discard || side == DiffSide::Staged {
            args.push("--reverse");
        }
        let mut check = args.clone();
        check.push("--check");
        self.checked(&check, Some(&patch))?;
        self.done(&args, Some(&patch))
    }

    fn apply_range(
        &self,
        path: &str,
        snapshot: &str,
        old_range: &std::ops::Range<usize>,
        new_range: &std::ops::Range<usize>,
        side: DiffSide,
        discard: bool,
    ) -> Result<Output> {
        let prepared = self.diff(path, side)?;
        if prepared.diff.snapshot != snapshot {
            return Err(stale());
        }
        if !prepared.diff.can_apply_hunks
            || bare_cr(&prepared.diff.old_bytes)
            || bare_cr(&prepared.diff.new_bytes)
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "This change must be applied as a whole file",
            ));
        }
        let old_lines = lines(&prepared.diff.old_bytes);
        let raw_new_lines = lines(&prepared.diff.new_bytes);
        let canonical_new = if side == DiffSide::Unstaged && !discard {
            canonical_new_bytes(&prepared)?
        } else {
            prepared.diff.new_bytes.clone()
        };
        let new_lines = lines(&canonical_new);
        if new_lines.len() != raw_new_lines.len() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Git filters change line counts; stage this file as a whole",
            ));
        }
        if old_range.start > old_range.end
            || old_range.end > old_lines.len()
            || new_range.start > new_range.end
            || new_range.end > new_lines.len()
            || (old_range.is_empty() && new_range.is_empty())
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Displayed Git change ranges are outside the current diff",
            ));
        }
        let mut removed = old_lines[old_range.clone()]
            .iter()
            .map(|line| line.to_vec())
            .collect::<Vec<_>>();
        if discard {
            let crlf = prepared.diff.new_bytes.windows(2).any(|w| w == b"\r\n");
            if crlf {
                for line in &mut removed {
                    if line.ends_with(b"\n") && !line.ends_with(b"\r\n") {
                        line.insert(line.len() - 1, b'\r');
                    }
                }
            }
        }
        let target = if side == DiffSide::Staged || discard {
            new_range.start
        } else {
            old_range.start
        };
        let mut patch = prepared.header;
        append_range_header(&mut patch, target, removed.len(), new_range.len());
        for line in &removed {
            append_patch_line(&mut patch, b'-', line);
        }
        for line in &new_lines[new_range.clone()] {
            append_patch_line(&mut patch, b'+', line);
        }
        let mut args = vec!["apply", "--unidiff-zero", "--whitespace=nowarn"];
        if !discard {
            args.push("--cached");
        }
        if side == DiffSide::Staged || discard {
            args.push("--reverse");
        }
        let mut check = args.clone();
        check.push("--check");
        self.checked(&check, Some(&patch))?;
        self.done(&args, Some(&patch))
    }
}

fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}

fn bare_cr(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .enumerate()
        .any(|(i, b)| *b == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
}

fn append_patch_line(patch: &mut Vec<u8>, prefix: u8, line: &[u8]) {
    patch.push(prefix);
    patch.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        patch.extend_from_slice(b"\n\\ No newline at end of file\n");
    }
}

fn append_range_header(patch: &mut Vec<u8>, start: usize, old_count: usize, new_count: usize) {
    patch.extend_from_slice(
        format!(
            "@@ -{},{} +{},{} @@\n",
            if old_count == 0 { start } else { start + 1 },
            old_count,
            if new_count == 0 { start } else { start + 1 },
            new_count
        )
        .as_bytes(),
    );
}

fn canonical_new_bytes(prepared: &PreparedDiff) -> Result<Vec<u8>> {
    let old = lines(&prepared.diff.old_bytes);
    let mut result = Vec::new();
    let mut cursor = 0;
    for (hunk, patch) in prepared.diff.hunks.iter().zip(&prepared.patches) {
        if hunk.old_start < cursor || hunk.old_start + hunk.old_count > old.len() {
            return Err(stale());
        }
        for line in &old[cursor..hunk.old_start] {
            result.extend_from_slice(line);
        }
        let mut previous_added = false;
        for line in patch.split_inclusive(|b| *b == b'\n').skip(1) {
            match line.first() {
                Some(b'+') | Some(b' ') => {
                    result.extend_from_slice(&line[1..]);
                    previous_added = true;
                }
                Some(b'\\') if previous_added => {
                    if result.ends_with(b"\n") {
                        result.pop();
                    }
                    previous_added = false;
                }
                _ => {
                    previous_added = false;
                }
            }
        }
        cursor = hunk.old_start + hunk.old_count;
    }
    for line in &old[cursor..] {
        result.extend_from_slice(line);
    }
    Ok(result)
}

fn lock_held(stderr: &[u8]) -> bool {
    stderr.windows(19).any(|w| w == b".lock': File exists")
}

/// Whether a file being resolved still holds a conflict: a line opening one
/// and a line closing it. A `=======` line alone is also a heading underline.
/// The fewest pathspecs that name exactly `chosen` among the `changed`
/// paths: a folder where every change under it is chosen, `.` when all of
/// them are. Git matches each pathspec against every file, so thousands of
/// file paths (Stage All) take it seconds where a few folders take
/// milliseconds.
fn covering(changed: &[&str], chosen: Vec<String>) -> Vec<String> {
    use std::collections::{BTreeMap, HashSet};
    if chosen.iter().any(|path| path == ".") {
        return vec![".".into()];
    }
    let picked: HashSet<&str> = chosen.iter().map(String::as_str).collect();
    // Per folder (and the root, ""): how many changes it holds, how many picked.
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut seen = HashSet::new();
    for path in changed.iter().copied().chain(chosen.iter().map(String::as_str)) {
        if !seen.insert(path) {
            continue;
        }
        let is_picked = picked.contains(path);
        let mut end = path.len();
        loop {
            let folder = &path[..end];
            let folder = folder.rfind('/').map_or("", |at| &path[..at]);
            let entry = counts.entry(folder).or_default();
            entry.0 += 1;
            if is_picked {
                entry.1 += 1;
            }
            if folder.is_empty() {
                break;
            }
            end = folder.len();
        }
    }
    let whole = |folder: &str| counts.get(folder).is_some_and(|(all, picked)| all == picked);
    if whole("") {
        return vec![".".into()];
    }
    let mut out: Vec<String> = Vec::new();
    for path in &chosen {
        // The outermost folder above it that's wholly chosen, else the path.
        let mut best: Option<&str> = None;
        let mut at = 0;
        while let Some(slash) = path[at..].find('/') {
            let folder = &path[..at + slash];
            if whole(folder) {
                best = Some(folder);
                break;
            }
            at += slash + 1;
        }
        out.push(best.unwrap_or(path).to_owned());
    }
    out.sort();
    out.dedup();
    out
}

fn has_conflict_markers(bytes: &[u8]) -> bool {
    let line = |prefix: &[u8]| bytes.split(|b| *b == b'\n').any(|l| l.starts_with(prefix));
    !bytes.contains(&0) && line(b"<<<<<<<") && line(b">>>>>>>")
}

/// A failed command's headline: what happened and what to do, for the
/// failures people meet. Git's own words stay in `output`.
fn explain(mut error: Error) -> Error {
    if error.kind != ErrorKind::Failed || error.output.is_empty() {
        return error;
    }
    let has = |text: &str| error.output.contains(text);
    let message = if has(".lock': File exists") {
        "Another Git process is using this repository. Retry when it finishes"
    } else if has("divergent branches") || has("Not possible to fast-forward") {
        "Your branch and its upstream have both moved. Choose how to combine them"
    } else if has("[rejected]") || has("fetch first") || has("non-fast-forward") {
        "The remote has commits this branch doesn't. Pull, then push again"
    } else if has("terminal prompts disabled")
        || has("Authentication failed")
        || has("could not read Username")
        || has("could not read Password")
        || has("Permission denied (")
        || has("Host key verification failed")
    {
        "Git couldn't sign in to the remote. Run the command once in a terminal to sign in"
    } else if has("Could not resolve host") || has("Could not resolve hostname") {
        "The remote couldn't be reached. Check the network connection"
    } else if has("There is no tracking information") || has("no upstream") {
        "This branch has no upstream yet. Push to publish it"
    } else if has("No configured push destination")
        || has("No remote repository specified")
        || has("does not appear to be a git repository")
    {
        "This repository has no remote to use"
    } else if has("would be overwritten") {
        "Your local changes would be overwritten. Commit or discard them first"
    } else if has("Automatic merge failed") || has("CONFLICT (") || has("could not apply") {
        "Git stopped on conflicts. Resolve them, stage the files, then continue"
    } else if has("Please tell me who you are") || has("empty ident name") {
        "Git doesn't know who you are. Set user.name and user.email"
    } else if has("nothing to commit") || has("nothing added to commit") {
        "There is nothing staged to commit"
    } else if has("gpg failed to sign") || has("failed to write commit object") {
        "The commit couldn't be signed"
    } else if has("hook") && has("rejected") {
        "A Git hook rejected this"
    } else {
        return error;
    };
    error.message = message.into();
    error
}

fn normalize_status(byte: u8) -> char {
    if byte == b'.' { ' ' } else { byte as char }
}

fn text_line(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes.strip_suffix(b"\n").unwrap_or(bytes))
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "Git path is not valid UTF-8"))
}

fn path_text(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Git path is not valid UTF-8"))
}

fn stale() -> Error {
    Error::new(
        ErrorKind::Stale,
        "The Git diff changed; refresh and review it before applying this action",
    )
}

fn read_entry(path: &Path) -> Result<Vec<u8>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    if metadata.file_type().is_symlink() {
        return Ok(path_text(&fs::read_link(path)?)?.into_bytes());
    }
    if !metadata.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Git diff supports files and symbolic links",
        ));
    }
    if metadata.len() > process::MAX_BYTES as u64 {
        return Err(Error::new(
            ErrorKind::TooLarge,
            "File exceeds the 16 MiB diff limit",
        ));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Git diff requires a regular file",
        ));
    }
    let mut bytes = Vec::new();
    use std::io::Read;
    file.take(process::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > process::MAX_BYTES {
        return Err(Error::new(
            ErrorKind::TooLarge,
            "File exceeds the 16 MiB diff limit",
        ));
    }
    Ok(bytes)
}

fn fingerprint(parts: &[&[u8]]) -> String {
    // Stable change identity, not an authentication digest. Applying a patch
    // still asks Git to validate the exact old content while locking the index.
    let mut hash = 0xcbf29ce484222325_u64;
    for part in parts {
        for byte in (part.len() as u64).to_le_bytes().iter().chain(part.iter()) {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    format!("{hash:016x}")
}

struct PreparedDiff {
    diff: Diff,
    header: Vec<u8>,
    patches: Vec<Vec<u8>>,
}

fn range(text: &str) -> Result<(usize, usize)> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let start: usize = start
        .parse()
        .map_err(|_| Error::new(ErrorKind::Failed, "Malformed Git hunk range"))?;
    let count: usize = count
        .parse()
        .map_err(|_| Error::new(ErrorKind::Failed, "Malformed Git hunk range"))?;
    Ok((
        if count == 0 {
            start
        } else {
            start.saturating_sub(1)
        },
        count,
    ))
}

type ParsedPatch = (Vec<Hunk>, Vec<Vec<u8>>, Vec<u8>);

fn parse_patch(patch: &[u8]) -> Result<ParsedPatch> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut patches: Vec<Vec<u8>> = Vec::new();
    let mut header = Vec::new();
    for line in patch.split_inclusive(|byte| *byte == b'\n') {
        if line.starts_with(b"@@ ") {
            let text = String::from_utf8_lossy(line);
            let mut fields = text.split_whitespace();
            fields.next();
            let old = fields
                .next()
                .and_then(|s| s.strip_prefix('-'))
                .ok_or_else(|| Error::new(ErrorKind::Failed, "Malformed Git hunk"))?;
            let new = fields
                .next()
                .and_then(|s| s.strip_prefix('+'))
                .ok_or_else(|| Error::new(ErrorKind::Failed, "Malformed Git hunk"))?;
            let (old_start, old_count) = range(old)?;
            let (new_start, new_count) = range(new)?;
            hunks.push(Hunk {
                old_start,
                old_count,
                new_start,
                new_count,
                header: text.trim_end_matches('\n').into(),
                lines: Vec::new(),
            });
            patches.push(line.to_vec());
        } else if let Some(hunk) = hunks.last_mut() {
            patches.last_mut().unwrap().extend_from_slice(line);
            let kind = match line.first() {
                Some(b' ') => Some(LineKind::Context),
                Some(b'+') => Some(LineKind::Added),
                Some(b'-') => Some(LineKind::Removed),
                _ => None,
            };
            if let Some(kind) = kind {
                hunk.lines.push(DiffLine {
                    kind,
                    text: String::from_utf8_lossy(
                        line[1..].strip_suffix(b"\n").unwrap_or(&line[1..]),
                    )
                    .into(),
                });
            }
        } else {
            header.extend_from_slice(line);
        }
    }
    Ok((hunks, patches, header))
}

pub fn repository_key(root: &Path) -> Result<PathBuf> {
    let canceled = Arc::new(AtomicBool::new(false));
    let repo = Repository::open(root, canceled)?
        .ok_or_else(|| Error::new(ErrorKind::NotRepository, "Folder is not a Git repository"))?;
    repo.key()
}

pub fn execute(root: &Path, operation: &Operation) -> Result<Output> {
    execute_with_cancel(root, operation, Arc::new(AtomicBool::new(false)))
}

pub(crate) fn execute_with_cancel(
    root: &Path,
    operation: &Operation,
    canceled: Arc<AtomicBool>,
) -> Result<Output> {
    run(root, operation, canceled).map_err(explain)
}

fn run(root: &Path, operation: &Operation, canceled: Arc<AtomicBool>) -> Result<Output> {
    let Some(repo) = Repository::open(root, canceled.clone())? else {
        return if matches!(operation, Operation::Status) {
            Ok(Output::Status(Status::default()))
        } else {
            Err(Error::new(
                ErrorKind::NotRepository,
                "Folder is not a Git repository",
            ))
        };
    };
    if canceled.load(Ordering::Acquire) {
        return Err(Error::new(ErrorKind::Canceled, "Git operation canceled"));
    }
    let _lock = if operation.is_mutating() {
        repo.writable()?;
        Some(RepositoryLock::acquire(repo.key()?, &canceled)?)
    } else {
        None
    };
    match operation {
        Operation::Status => Ok(Output::Status(repo.status()?)),
        Operation::Diff { path, side } => Ok(Output::Diff(repo.diff(path, *side)?.diff)),
        Operation::Stage { paths } | Operation::Unstage { paths } => {
            let stage = matches!(operation, Operation::Stage { .. });
            let status = repo.entries()?;
            let mut paths = paths.clone();
            if stage {
                // Staging everything leaves conflicts alone: each resolution
                // is staged by name.
                if paths.is_empty() && status.entries.iter().any(|entry| entry.conflicted) {
                    paths = status
                        .entries
                        .iter()
                        .filter(|entry| !entry.conflicted)
                        .map(|entry| entry.path.clone())
                        .collect();
                    if paths.is_empty() {
                        return Ok(Output::Done {
                            output: String::new(),
                        });
                    }
                }
                for path in &paths {
                    if status
                        .entries
                        .iter()
                        .any(|entry| entry.path == *path && entry.conflicted)
                        && has_conflict_markers(&read_entry(&repo.path(path)?)?)
                    {
                        return Err(Error::new(
                            ErrorKind::InvalidInput,
                            format!(
                                "{path} still has conflict markers. Resolve them before staging it"
                            ),
                        ));
                    }
                }
            }
            let paths = repo.paths(&status, &paths)?;
            // The paths go on stdin, NUL-separated: thousands of them
            // (Stage All on a big change) overflow Windows' command line.
            let mut args = if stage {
                vec!["add", "-A"]
            } else if repo.head()?.is_some() {
                vec!["reset", "-q", "HEAD"]
            } else {
                vec!["rm", "--cached", "--force", "--ignore-unmatch", "-r"]
            };
            args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
            let mut input = Vec::new();
            for path in &paths {
                input.extend_from_slice(path.as_bytes());
                input.push(0);
            }
            repo.done(&args, Some(&input))
        }
        Operation::StageHunk {
            path,
            snapshot,
            hunk,
        } => repo.apply_hunk(path, snapshot, *hunk, DiffSide::Unstaged, false),
        Operation::UnstageHunk {
            path,
            snapshot,
            hunk,
        } => repo.apply_hunk(path, snapshot, *hunk, DiffSide::Staged, false),
        Operation::DiscardHunk {
            path,
            snapshot,
            hunk,
        } => repo.apply_hunk(path, snapshot, *hunk, DiffSide::Unstaged, true),
        Operation::StageRange {
            path,
            snapshot,
            old_range,
            new_range,
        } => repo.apply_range(
            path,
            snapshot,
            old_range,
            new_range,
            DiffSide::Unstaged,
            false,
        ),
        Operation::UnstageRange {
            path,
            snapshot,
            old_range,
            new_range,
        } => repo.apply_range(
            path,
            snapshot,
            old_range,
            new_range,
            DiffSide::Staged,
            false,
        ),
        Operation::DiscardRange {
            path,
            snapshot,
            old_range,
            new_range,
        } => repo.apply_range(
            path,
            snapshot,
            old_range,
            new_range,
            DiffSide::Unstaged,
            true,
        ),
        Operation::Discard { path, snapshot } => {
            let prepared = repo.diff(path, DiffSide::Unstaged)?;
            if &prepared.diff.snapshot != snapshot {
                return Err(stale());
            }
            let status = repo.entries()?;
            if status
                .entries
                .iter()
                .any(|entry| entry.path == *path && entry.conflicted)
            {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Choose a conflict resolution before discarding this file",
                ));
            }
            if status
                .entries
                .iter()
                .any(|entry| entry.path == *path && entry.index_status == '?')
            {
                let absolute = repo.path(path)?;
                fs::remove_file(absolute)?;
                Ok(Output::Done {
                    output: String::new(),
                })
            } else {
                repo.done(&["restore", "--worktree", "--", path], None)
            }
        }
        Operation::Commit { message, mode } => {
            // Amending without a message keeps the last commit's.
            let keep = *mode == crate::CommitMode::Amend && message.trim().is_empty();
            if message.trim().is_empty() && !keep {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Enter a commit message",
                ));
            }
            if repo.entries()?.entries.iter().any(|entry| entry.conflicted) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Resolve and stage all conflicts before committing",
                ));
            }
            let checked = repo.commit_checks()?;
            let done = if keep {
                repo.done(&["commit", "--amend", "--no-edit"], None)?
            } else {
                let mut args = vec!["commit", "--file=-"];
                match mode {
                    crate::CommitMode::Commit => {}
                    crate::CommitMode::Amend => args.push("--amend"),
                    crate::CommitMode::Signoff => args.push("--signoff"),
                }
                repo.done(&args, Some(message.as_bytes()))?
            };
            Ok(match done {
                Output::Done { output } if !checked.is_empty() => Output::Done {
                    output: format!("{checked}\n{output}"),
                },
                done => done,
            })
        }
        Operation::CreateBranch { name } | Operation::SwitchBranch { name } => {
            if name.starts_with('-') || name.contains('\0') {
                return Err(Error::new(ErrorKind::InvalidInput, "Invalid branch name"));
            }
            repo.checked(&["check-ref-format", "--branch", name], None)?;
            if matches!(operation, Operation::CreateBranch { .. }) {
                repo.done(&["switch", "-c", name], None)
            } else {
                repo.done(&["switch", name], None)
            }
        }
        Operation::RenameBranch { from, to } => {
            if to.starts_with('-') || from.starts_with('-') {
                return Err(Error::new(ErrorKind::InvalidInput, "Invalid branch name"));
            }
            repo.checked(&["check-ref-format", "--branch", to], None)?;
            repo.done(&["branch", "-m", from, to], None)
        }
        Operation::DeleteBranch { name, force } => {
            if name.starts_with('-') {
                return Err(Error::new(ErrorKind::InvalidInput, "Invalid branch name"));
            }
            repo.done(&["branch", if *force { "-D" } else { "-d" }, name], None)
        }
        Operation::Fetch => repo.done(&["fetch"], None),
        // No dialog from a credential helper either.
        Operation::AutoFetch => repo.done(&["-c", "credential.interactive=never", "fetch", "--quiet"], None),
        Operation::Stash => repo.done(&["stash", "push", "--include-untracked"], None),
        Operation::StashApply { index, drop } => {
            let stash = format!("stash@{{{index}}}");
            repo.done(&["stash", if *drop { "pop" } else { "apply" }, &stash], None)
        }
        Operation::CherryPick { hash } => repo.done(&["cherry-pick", hash], None),
        Operation::RevertCommit { hash } => repo.done(&["revert", "--no-edit", hash], None),
        Operation::Reset { hash, mode } => {
            let mode = match mode {
                crate::ResetMode::Soft => "--soft",
                crate::ResetMode::Mixed => "--mixed",
                crate::ResetMode::Hard => "--hard",
            };
            repo.done(&["reset", mode, hash], None)
        }
        Operation::StashDrop { index } => {
            let stash = format!("stash@{{{index}}}");
            repo.done(&["stash", "drop", &stash], None)
        }
        Operation::Pull => repo.done(&["pull"], None),
        Operation::PullRebase => repo.done(&["pull", "--rebase"], None),
        Operation::PullMerge => repo.done(&["pull", "--no-rebase"], None),
        Operation::Push => repo.done(&["-c", "push.autoSetupRemote=true", "push"], None),
        Operation::Resolve { path, choice } => {
            repo.path(path)?;
            if !repo
                .entries()?
                .entries
                .iter()
                .any(|entry| entry.path == *path && entry.conflicted)
            {
                return Err(Error::new(
                    ErrorKind::Stale,
                    "This file is no longer conflicted",
                ));
            }
            match choice {
                ConflictChoice::Delete => repo.done(&["rm", "--", path], None),
                ConflictChoice::Current | ConflictChoice::Incoming => {
                    let side = if *choice == ConflictChoice::Current {
                        "--ours"
                    } else {
                        "--theirs"
                    };
                    repo.done(&["checkout", side, "--", path], None)
                }
            }
        }
        Operation::ResolveSimpleConflicts => {
            let conflicted: Vec<String> = repo
                .entries()?
                .entries
                .iter()
                .filter(|entry| entry.conflicted)
                .map(|entry| entry.path.clone())
                .collect();
            let (mut resolved, mut left, mut staged) = (0, 0, Vec::new());
            for path in &conflicted {
                let absolute = repo.path(path)?;
                // With the base in the markers, to tell one side's change.
                if repo.checked(&["checkout", "--conflict=diff3", "--", path], None).is_err() {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&absolute) else {
                    continue;
                };
                let (out, done, remaining) = crate::conflicts::resolve_simple(&text);
                resolved += done;
                left += remaining;
                if done > 0 {
                    fs::write(&absolute, out)?;
                }
                if remaining == 0 && !crate::conflicts::parse(&fs::read_to_string(&absolute)?).is_empty() {
                    continue;
                }
                if remaining == 0 {
                    staged.push(path.as_str());
                }
            }
            if !staged.is_empty() {
                let mut args = vec!["add", "--"];
                args.extend(staged.iter().copied());
                repo.checked(&args, None)?;
            }
            Ok(Output::Done {
                output: format!(
                    "Resolved {resolved} simple conflict(s); {} file(s) done and staged; {left} conflict(s) left to resolve by hand",
                    staged.len()
                ),
            })
        }
        Operation::Continue => match repo.operation() {
            RepositoryOperation::Rebase => repo.done(&["rebase", "--continue"], None),
            RepositoryOperation::CherryPick => repo.done(&["cherry-pick", "--continue"], None),
            RepositoryOperation::Revert => repo.done(&["revert", "--continue"], None),
            RepositoryOperation::Merge => repo.done(&["commit", "--no-edit"], None),
            RepositoryOperation::None => Err(Error::new(
                ErrorKind::InvalidInput,
                "No Git operation to continue",
            )),
        },
        Operation::Abort => match repo.operation() {
            RepositoryOperation::Rebase => repo.done(&["rebase", "--abort"], None),
            RepositoryOperation::CherryPick => repo.done(&["cherry-pick", "--abort"], None),
            RepositoryOperation::Revert => repo.done(&["revert", "--abort"], None),
            RepositoryOperation::Merge => repo.done(&["merge", "--abort"], None),
            RepositoryOperation::None => Err(Error::new(
                ErrorKind::InvalidInput,
                "No Git operation to abort",
            )),
        },
    }
}

#[cfg(test)]
mod covering_tests {
    use super::covering;

    #[test]
    fn whole_folders_are_named_once_and_everything_is_a_dot() {
        let changed = ["a/1", "a/2", "a/b/3", "c/4", "d"];
        let all: Vec<String> = changed.iter().map(|s| s.to_string()).collect();
        assert_eq!(covering(&changed, all), ["."]);
        let some = vec!["a/1".into(), "a/2".into(), "a/b/3".into(), "c/4".into()];
        assert_eq!(covering(&changed, some), ["a", "c"]);
        let part = vec!["a/1".into(), "a/b/3".into()];
        assert_eq!(covering(&changed, part), ["a/1", "a/b"]);
        assert_eq!(covering(&changed, vec!["d".into()]), ["d"]);
    }
}
