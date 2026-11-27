//! Bounded, nonrecursive directory invalidations. Consumers reconcile their
//! own observations; notifications are never a complete filesystem history.
#[cfg(target_os = "macos")]
use crate::mac_watch::DirectoryWatcher as NativeWatcher;
#[cfg(not(target_os = "macos"))]
use notify::{Event, EventKind, RecommendedWatcher as NativeWatcher, RecursiveMode, Watcher};
#[cfg(not(target_os = "macos"))]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
#[cfg(target_os = "macos")]
use std::sync::{Arc, atomic::Ordering};
use std::{
    io,
    path::{Path, PathBuf},
    sync::atomic::AtomicU64,
};

pub struct DirectoryEvent {
    pub path: PathBuf,
    pub lost: bool,
}
#[derive(Default)]
pub struct WatchBatch {
    pub events: Vec<DirectoryEvent>,
    pub rescan: bool,
    pub error: Option<String>,
}
pub struct DirectoryWatcher {
    native: NativeWatcher,
    #[cfg(not(target_os = "macos"))]
    receiver: Receiver<notify::Result<Event>>,
    #[cfg(not(target_os = "macos"))]
    overflow: Arc<AtomicBool>,
}
impl DirectoryWatcher {
    pub fn new() -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                native: NativeWatcher::new()?,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (sender, receiver) = mpsc::sync_channel(128);
            let overflow = Arc::new(AtomicBool::new(false));
            let callback_overflow = overflow.clone();
            let native = notify::recommended_watcher(move |event: notify::Result<Event>| {
                if event.as_ref().is_ok_and(|event| event.paths.len() > 256) {
                    callback_overflow.store(true, Ordering::Release);
                    return;
                }
                if sender.try_send(event).is_err() {
                    callback_overflow.store(true, Ordering::Release);
                }
            })
            .map_err(io::Error::other)?;
            Ok(Self {
                native,
                receiver,
                overflow,
            })
        }
    }
    pub fn watch(&mut self, path: &Path) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            self.native.watch(path)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.native
                .watch(path, RecursiveMode::NonRecursive)
                .map_err(io::Error::other)
        }
    }
    pub fn unwatch(&mut self, path: &Path) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            self.native.unwatch(path)
        }
        #[cfg(not(target_os = "macos"))]
        {
            match self.native.unwatch(path) {
                Ok(()) => Ok(()),
                Err(error)
                    if matches!(
                        error.kind,
                        notify::ErrorKind::WatchNotFound | notify::ErrorKind::PathNotFound
                    ) =>
                {
                    Ok(())
                }
                Err(error) => Err(io::Error::other(error)),
            }
        }
    }
    pub fn poll(&mut self) -> io::Result<WatchBatch> {
        #[cfg(target_os = "macos")]
        {
            Ok(WatchBatch {
                events: self
                    .native
                    .poll()?
                    .into_iter()
                    .map(|event| DirectoryEvent {
                        path: event.path,
                        lost: event.lost,
                    })
                    .collect(),
                ..Default::default()
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut batch = WatchBatch {
                rescan: self.overflow.swap(false, Ordering::AcqRel),
                ..Default::default()
            };
            for _ in 0..128 {
                match self.receiver.try_recv() {
                    Ok(Ok(event)) => {
                        if matches!(event.kind, EventKind::Access(_)) {
                            continue;
                        }
                        batch.rescan |= event.need_rescan() || event.paths.is_empty();
                        let lost = matches!(
                            event.kind,
                            EventKind::Remove(_)
                                | EventKind::Modify(notify::event::ModifyKind::Name(_))
                        );
                        batch.events.extend(
                            event
                                .paths
                                .into_iter()
                                .map(|path| DirectoryEvent { path, lost }),
                        );
                    }
                    Ok(Err(error)) => {
                        batch.error = Some(error.to_string());
                        batch.rescan = true;
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
            Ok(batch)
        }
    }
}

/// A count of changes anywhere under a folder that can change what Git says
/// about it: a recursive watch, past build output and Git's own internals
/// other than its index, HEAD and refs. Readers ask again only when the count
/// moves, instead of running `git status` every few seconds.
pub struct TreeChanges {
    count: Arc<AtomicU64>,
    #[cfg(not(target_os = "macos"))]
    _native: NativeWatcher,
}

/// Folders whose changes never matter to Git's status (build output and
/// tools' caches; Git ignores them in practice).
const UNWATCHED: &[&str] = &[
    "build", ".gradle", "target", ".kotlin", "node_modules", ".idea", ".fleet",
];

/// Whether a change at `relative` (to the watched folder) counts.
pub fn tree_change_counts(relative: &Path) -> bool {
    let parts: Vec<_> = relative.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    let Some((last, folders)) = parts.split_last() else {
        return true;
    };
    if folders.first().is_some_and(|first| first == ".git") || (folders.is_empty() && last == ".git") {
        // The index, HEAD and refs say what's staged and committed.
        let inside: Vec<&str> = parts.iter().skip(1).map(|p| p.as_ref()).collect();
        return matches!(inside.as_slice(), ["index"] | ["HEAD"] | ["packed-refs"])
            || inside.first() == Some(&"refs");
    }
    !folders.iter().any(|folder| UNWATCHED.contains(&folder.as_ref()))
}

impl TreeChanges {
    #[cfg(not(target_os = "macos"))]
    pub fn new(root: &Path) -> io::Result<Self> {
        let count = Arc::new(AtomicU64::new(0));
        let counter = count.clone();
        let watched = root.to_owned();
        let mut native = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let counts = match &event {
                // An overflow or error: something may have changed.
                Err(_) => true,
                Ok(event) => {
                    !matches!(event.kind, EventKind::Access(_))
                        && (event.paths.is_empty()
                            || event.paths.iter().any(|path| {
                                path.strip_prefix(&watched).map_or(true, tree_change_counts)
                            }))
                }
            };
            if counts {
                counter.fetch_add(1, Ordering::Release);
            }
        })
        .map_err(io::Error::other)?;
        native
            .watch(root, RecursiveMode::Recursive)
            .map_err(io::Error::other)?;
        Ok(Self {
            count,
            _native: native,
        })
    }

    /// Not offered here (macOS has its own watcher): readers keep polling.
    #[cfg(target_os = "macos")]
    pub fn new(_root: &Path) -> io::Result<Self> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no recursive watch"))
    }

    /// Changes seen so far.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tree_change_tests {
    use super::*;

    #[test]
    fn build_output_and_git_internals_do_not_count() {
        for (path, counts) in [
            ("src/main.rs", true),
            ("README.md", true),
            ("app/build/classes/A.class", false),
            ("target/debug/bed.exe", false),
            (".gradle/8.10/fileHashes/fileHashes.lock", false),
            ("feature/album/impl/build.gradle.kts", true),
            (".git/index", true),
            (".git/HEAD", true),
            (".git/refs/heads/main", true),
            (".git/objects/ab/cdef", false),
            (".git/logs/HEAD", false),
            (".git/index.lock", false),
        ] {
            assert_eq!(tree_change_counts(Path::new(path)), counts, "{path}");
        }
    }
}
