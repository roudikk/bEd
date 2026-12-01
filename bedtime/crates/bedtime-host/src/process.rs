//! Ending a program and what it started, but not a Gradle daemon.
//!
//! On Windows a program's children outlive it, so stopping one (a run in
//! the terminal, a cancelled Gradle call) ends its process tree. A Gradle
//! daemon is in that tree: the `gradlew` client that found no idle daemon
//! started it, as its child. Ending it mid-build leaves its entry in
//! Gradle's registry marked busy, so the next build starts another daemon
//! ("46 busy Daemons could not be reused"), cold. Ending the client alone
//! is enough: the daemon sees it go, cancels the build itself, and waits,
//! idle, for the next one.

/// The command line's mark of a Gradle daemon: its main class.
pub const GRADLE_DAEMON: &str = "org.gradle.launcher.daemon.bootstrap.GradleDaemon";

/// `root`'s descendants in a table of (process, parent), nearest first,
/// leaving out each `spared` one and what it started.
pub fn tree(root: u32, table: &[(u32, u32)], spared: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for &(process, of) in table {
            // A process is never its own parent, but the idle process (0)
            // claims to be; skip it and anything seen.
            if of == parent
                && process != parent
                && process != root
                && !found.contains(&process)
                && !spared(process)
            {
                found.push(process);
                parents.push(process);
            }
        }
    }
    found
}

/// End `root`'s descendants, but not Gradle daemons (nor what they started:
/// a daemon ends its own build's test workers and programs when it cancels
/// the build). `root` itself is left to the caller, who has its handle.
/// Elsewhere than Windows, nothing to do: a process group is ended instead.
pub fn end_descendants(root: u32) {
    #[cfg(windows)]
    for process in windows::descendants(root, true) {
        windows::terminate(process);
    }
    #[cfg(not(windows))]
    let _ = root;
}

/// All of `root`'s descendants, Gradle daemons too (for tests).
#[cfg(windows)]
pub fn descendants(root: u32) -> Vec<u32> {
    windows::descendants(root, false)
}

/// Whether `process` is a Gradle daemon, by its command line.
#[cfg(windows)]
pub fn is_gradle_daemon(process: u32) -> bool {
    windows::command_line(process).is_some_and(|line| line.contains(GRADLE_DAEMON))
}

#[cfg(windows)]
mod windows {
    use windows_sys::{
        Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
        Win32::{
            Foundation::{CloseHandle, INVALID_HANDLE_VALUE, UNICODE_STRING},
            System::{
                Diagnostics::ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
                Threading::{
                    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                    TerminateProcess,
                },
            },
        },
    };

    /// `root`'s descendants from one snapshot of the process table (one
    /// started after it is missed); with `spare_daemons`, without Gradle
    /// daemons and theirs.
    pub fn descendants(root: u32, spare_daemons: bool) -> Vec<u32> {
        // SAFETY: plain calls on a snapshot handle closed below, with an
        // entry structure sized as the calls require.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut table = Vec::new();
        let mut java = Vec::new();
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            table.push((entry.th32ProcessID, entry.th32ParentProcessID));
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]).to_lowercase();
            if name == "java.exe" || name == "javaw.exe" {
                java.push(entry.th32ProcessID);
            }
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        // Only a JVM's command line is read: a daemon is one.
        super::tree(root, &table, |process| {
            spare_daemons && java.contains(&process) && super::is_gradle_daemon(process)
        })
    }

    pub fn terminate(process: u32) {
        // SAFETY: the handle is checked and closed.
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, process);
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }

    /// `process`'s command line, if it can be read.
    pub fn command_line(process: u32) -> Option<String> {
        // SAFETY: the handle is checked and closed; the buffer is sized as
        // the first call says, u64-aligned for the UNICODE_STRING at its
        // start, whose text points inside the buffer.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
            if handle.is_null() {
                return None;
            }
            let mut needed = 0u32;
            NtQueryInformationProcess(handle, ProcessCommandLineInformation, std::ptr::null_mut(), 0, &mut needed);
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(4)];
            let size = (buffer.len() * 8) as u32;
            let status = NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                size,
                &mut needed,
            );
            CloseHandle(handle);
            if status < 0 {
                return None;
            }
            let text = &*buffer.as_ptr().cast::<UNICODE_STRING>();
            if text.Buffer.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(text.Buffer, text.Length as usize / 2);
            Some(String::from_utf16_lossy(units))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_tree_is_found_from_its_root() {
        // (process, parent): 1 started 2 and 3, 3 started 4; 0 is idle.
        let table = [(0, 0), (1, 9), (2, 1), (3, 1), (4, 3), (5, 8)];
        let mut found = tree(1, &table, |_| false);
        found.sort();
        assert_eq!(found, [2, 3, 4]);
        assert!(tree(0, &table, |_| false).iter().all(|&process| process != 0));
    }

    #[test]
    fn a_spared_process_keeps_what_it_started() {
        // cmd (1) runs the client (2), which started the daemon (3), whose
        // test worker is 4; 5 is another child of the client.
        let table = [(1, 9), (2, 1), (3, 2), (4, 3), (5, 2)];
        let mut found = tree(1, &table, |process| process == 3);
        found.sort();
        assert_eq!(found, [2, 5]);
    }

    /// Stopping a Gradle build mid-way ends its client and spares the daemon
    /// it started. Needs a build: `BED_GRADLE_BUILD=<its root>`, run with
    /// `--ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a Gradle build in BED_GRADLE_BUILD"]
    fn stopping_a_build_spares_its_daemon() {
        use std::time::{Duration, Instant};
        let root = std::path::PathBuf::from(std::env::var("BED_GRADLE_BUILD").unwrap());
        // JVM options of its own: a new daemon, this build's child, busy
        // configuring the build (no configuration cache) when it's stopped.
        let mut build = std::process::Command::new(root.join("gradlew.bat"))
            .current_dir(&root)
            .args(["help", "--no-configuration-cache"])
            // (A heap of its own: Gradle matches daemons by it, not by -D.)
            .arg(format!("-Dorg.gradle.jvmargs=-Xmx{}m", 1024 + std::process::id() % 512))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        let daemon = loop {
            assert!(started.elapsed() < Duration::from_secs(120), "no daemon started");
            if let Some(&daemon) = descendants(build.id()).iter().find(|&&p| is_gradle_daemon(p)) {
                break daemon;
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        // Building now.
        std::thread::sleep(Duration::from_secs(3));
        assert!(build.try_wait().unwrap().is_none(), "the build ended before it was stopped");
        end_descendants(build.id());
        let _ = build.kill();
        let _ = build.wait();
        std::thread::sleep(Duration::from_secs(2));
        assert!(is_gradle_daemon(daemon), "the daemon was ended with its client");
        eprintln!("daemon {daemon} kept");
    }

    #[cfg(windows)]
    #[test]
    fn this_process_is_not_a_gradle_daemon_but_its_command_line_is_read() {
        let line = windows::command_line(std::process::id()).unwrap();
        assert!(!line.is_empty());
        assert!(!is_gradle_daemon(std::process::id()));
    }
}
