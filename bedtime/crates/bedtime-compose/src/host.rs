//! The preview host process (`host/BedPreviewHost.java`): commands to it on
//! its stdin, its replies read on a thread of their own.
use crate::project::{Classpath, Toolchain, quiet};
use std::{
    io::{BufWriter, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Mutex,
        mpsc::{Receiver, TryRecvError, channel},
    },
};

/// What the host answered.
#[derive(Debug)]
pub enum Reply {
    Frame {
        id: String,
        size: [usize; 2],
        content: [usize; 2],
        rgba: Vec<u8>,
    },
    /// `id` is empty for the host's own commands.
    Error {
        id: String,
        message: String,
    },
    Done {
        id: String,
    },
}

pub struct Host {
    child: Child,
    input: BufWriter<ChildStdin>,
    /// Behind a lock only so the host can live in a resource.
    replies: Mutex<Receiver<Reply>>,
    /// The classpath list and argument file written for it: removed when it
    /// stops (they piled up in the cache, one pair per start).
    files: Vec<std::path::PathBuf>,
}

impl Host {
    /// Start a host (compiled in `host`) for `classpath`.
    pub fn start(
        toolchain: &Toolchain,
        host: &Path,
        classpath: &Classpath,
    ) -> Result<Self, String> {
        static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let started = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if started == 0 {
            sweep_old_lists();
        }
        let list = crate::project::cache().join(format!(
            "host-classpath-{}-{started}.txt",
            std::process::id()
        ));
        let text = classpath
            .entries
            .iter()
            .map(|entry| entry.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&list, text).map_err(|e| e.to_string())?;
        let mut java = quiet(Command::new(toolchain.tool("java")));
        java.args(["-Xss8m", "--enable-native-access=ALL-UNNAMED"]);
        if let Some(listing) = &classpath.android {
            // layoutlib wants its classes on the JVM's own classpath (too long
            // for a command line: an argument file), and attaches an agent
            // to itself (Paparazzi's ByteBuddy).
            let mut entries: Vec<&std::path::PathBuf> = classpath.entries.iter().collect();
            let host = host.to_owned();
            entries.push(&host);
            let arguments = list.with_extension("args");
            std::fs::write(
                &arguments,
                format!(
                    "-cp\n{}\n",
                    crate::project::argument(&crate::project::join(&entries))
                ),
            )
            .map_err(|e| e.to_string())?;
            java.arg(format!("@{}", arguments.display()))
                .arg("-Djdk.attach.allowAttachSelf=true")
                .arg("-Djava.awt.headless=true")
                .arg("BedAndroidPreviewHost")
                .arg(listing);
        } else {
            java.arg("-XX:+UseSerialGC")
                .arg("-Dskiko.renderApi=SOFTWARE")
                .arg("-cp")
                .arg(host)
                .arg("BedPreviewHost");
        }
        let mut child = java
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Couldn't start Java: {e}"))?;
        let output = child.stdout.take().unwrap();
        let input = BufWriter::new(child.stdin.take().unwrap());
        let (sender, replies) = channel();
        std::thread::Builder::new()
            .name("compose preview host".into())
            .spawn(move || {
                let mut output = std::io::BufReader::with_capacity(1 << 20, output);
                while let Ok(reply) = read_reply(&mut output) {
                    if sender.send(reply).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let mut host = Self {
            child,
            input,
            replies: Mutex::new(replies),
            files: vec![list.clone(), list.with_extension("args")],
        };
        host.send(&["classpath", &list.to_string_lossy()])?;
        Ok(host)
    }

    pub fn send(&mut self, fields: &[&str]) -> Result<(), String> {
        let line = fields.join("\t");
        writeln!(self.input, "{line}")
            .and_then(|()| self.input.flush())
            .map_err(|_| "The preview host stopped".to_owned())
    }

    /// The next reply, if one has come; an error if the host is gone.
    pub fn reply(&mut self) -> Result<Option<Reply>, String> {
        let replies = self
            .replies
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match replies.try_recv() {
            Ok(reply) => Ok(Some(reply)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("The preview host stopped".into()),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn read_reply(input: &mut impl Read) -> std::io::Result<Reply> {
    let kind = int(input)?;
    let id = string(input)?;
    Ok(match kind {
        1 => {
            let size = [int(input)? as usize, int(input)? as usize];
            let content = [int(input)? as usize, int(input)? as usize];
            let length = int(input)? as usize;
            if length != size[0] * size[1] * 4 || length > 256 << 20 {
                return Err(std::io::Error::other("bad frame"));
            }
            let mut rgba = vec![0; length];
            input.read_exact(&mut rgba)?;
            Reply::Frame {
                id,
                size,
                content,
                rgba,
            }
        }
        2 => Reply::Error {
            id,
            message: string(input)?,
        },
        3 => Reply::Done { id },
        _ => return Err(std::io::Error::other("unknown reply")),
    })
}

fn int(input: &mut impl Read) -> std::io::Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn string(input: &mut impl Read) -> std::io::Result<String> {
    let length = int(input)? as usize;
    if length > 16 << 20 {
        return Err(std::io::Error::other("string too long"));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_read_as_the_host_writes_them() {
        let mut bytes = Vec::new();
        let put_int = |bytes: &mut Vec<u8>, v: u32| bytes.extend(v.to_be_bytes());
        let put_str = |bytes: &mut Vec<u8>, s: &str| {
            bytes.extend((s.len() as u32).to_be_bytes());
            bytes.extend(s.as_bytes());
        };
        put_int(&mut bytes, 1);
        put_str(&mut bytes, "a");
        for v in [2, 1, 1, 1, 8] {
            put_int(&mut bytes, v);
        }
        bytes.extend([1, 2, 3, 4, 5, 6, 7, 8]);
        put_int(&mut bytes, 2);
        put_str(&mut bytes, "b");
        put_str(&mut bytes, "boom");
        let mut input = &bytes[..];
        assert!(matches!(
            read_reply(&mut input).unwrap(),
            Reply::Frame { size: [2, 1], .. }
        ));
        assert!(
            matches!(read_reply(&mut input).unwrap(), Reply::Error { message, .. } if message == "boom")
        );
        assert!(read_reply(&mut input).is_err());
    }
}

/// Lists left by hosts of earlier runs (before they were removed on stop, or
/// a run that crashed): any not this process's.
fn sweep_old_lists() {
    let Ok(entries) = std::fs::read_dir(crate::project::cache()) else {
        return;
    };
    let mine = format!("host-classpath-{}-", std::process::id());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("host-classpath-") && !name.starts_with(&mine) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
