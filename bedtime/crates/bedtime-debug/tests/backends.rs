//! The backends against real programs: a Rust program under lldb-dap, a
//! Java program over JDWP. They need LLVM's lldb-dap and a JDK, so they're
//! ignored by default: `cargo test -p bedtime-debug -- --ignored`.
use bedtime_code::runnables::{Runnable, RunnableKind};
use bedtime_debug::{
    jdwp::{self, JvmLaunch},
    launch,
    session::{Command, Event, LineBreakpoint, Link},
};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("bedtime-debug-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// The next event that `wanted` takes, printing the others.
fn wait<T>(link: &Link, seconds: u64, mut wanted: impl FnMut(&Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        match link.try_event() {
            Ok(Some(event)) => {
                if let Some(found) = wanted(&event) {
                    return found;
                }
                if let Event::Finished { .. } = event {
                    panic!("ended early: {event:?}");
                }
                eprintln!("{event:?}");
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(()) => panic!("the backend ended"),
        }
    }
    panic!("timed out");
}

fn stopped_at(link: &Link) -> (u64, Option<usize>, Vec<bedtime_debug::session::Variable>) {
    let thread = wait(link, 120, |e| match e {
        Event::Stopped { thread, .. } => Some(*thread),
        _ => None,
    });
    let line = wait(link, 30, |e| match e {
        Event::Frames { frames, .. } => Some(frames.first().and_then(|f| f.line)),
        _ => None,
    });
    let locals = wait(link, 30, |e| match e {
        Event::Locals { variables, .. } => Some(variables.clone()),
        _ => None,
    });
    (thread, line, locals)
}

#[test]
#[ignore]
fn a_rust_program_stops_steps_and_finishes_under_lldb() {
    let root = folder("rust");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    let main = root.join("src/main.rs");
    std::fs::write(
        &main,
        "fn main() {\n    let count = 3;\n    let name = \"bEd\";\n    let doubled = count * 2;\n    println!(\"{name} {doubled}\");\n}\n",
    )
    .unwrap();
    let adapter = launch::adapter(None, &root.join("cache")).expect("lldb");
    eprintln!("{adapter:?}");
    let runnable = Runnable {
        line: 0,
        kind: RunnableKind::Main,
    };
    let (_, prepare) = launch::cargo(&main, &runnable).unwrap();
    let link = bedtime_debug::dap::lldb::start(
        adapter,
        prepare,
        vec![(main.clone(), vec![LineBreakpoint { line: 1, condition: None }])],
    );
    let (_, line, locals) = stopped_at(&link);
    assert_eq!(line, Some(1));
    // Run to Cursor: on to line 4 (from 0, 3).
    link.send(Command::RunTo { file: main.clone(), line: 3 });
    let (_, line, locals) = stopped_at(&link);
    assert_eq!(line, Some(3));
    assert!(locals.iter().any(|v| v.name == "count" && v.value == "3"), "{locals:?}");
    link.send(Command::StepOver);
    let (_, line, locals) = stopped_at(&link);
    assert_eq!(line, Some(4));
    assert!(locals.iter().any(|v| v.name == "doubled" && v.value == "6"), "{locals:?}");
    // A string slice reads as its text.
    assert!(locals.iter().any(|v| v.name == "name" && v.value == "\"bEd\""), "{locals:?}");
    link.send(Command::Resume);
    let code = wait(&link, 60, |e| match e {
        Event::Finished { code, error } => Some((*code, error.clone())),
        _ => None,
    });
    assert_eq!(code, (Some(0), None));
}

/// A JDK's `bin` program.
fn jdk_tool(name: &str) -> PathBuf {
    let host = bedtime_host::Host::current();
    let home = bedtime_host::jdk(&host).expect("a JDK");
    home.join("bin").join(host.platform.executable(name))
}

#[test]
#[ignore]
fn a_java_program_stops_shows_objects_and_steps_over_jdwp() {
    let root = folder("java");
    let source = root.join("Main.java");
    std::fs::write(
        &source,
        "import java.util.*;\n\
         public class Main {\n\
         \x20   record Point(int x, int y) {}\n\
         \x20   public static void main(String[] args) {\n\
         \x20       String name = \"bEd\";\n\
         \x20       List<Integer> numbers = new ArrayList<>(List.of(1, 2, 3));\n\
         \x20       Point point = new Point(3, 4);\n\
         \x20       int sum = 0;\n\
         \x20       for (int n : numbers) sum += n;\n\
         \x20       System.out.println(name + sum + point);\n\
         \x20   }\n\
         }\n",
    )
    .unwrap();
    let status = std::process::Command::new(jdk_tool("javac"))
        .args(["-g", "Main.java"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(status.success());
    let port = jdwp::free_port().unwrap();
    let link = jdwp::start(
        JvmLaunch {
            program: jdk_tool("java").to_string_lossy().into_owned(),
            args: vec![jdwp::agent_option(port), "-cp".into(), ".".into(), "Main".into()],
            env: Vec::new(),
            cwd: root.clone(),
            port,
            sources: root.clone(),
        },
        // `System.out.println(...)`, line 10.
        vec![(source.clone(), vec![LineBreakpoint { line: 9, condition: Some("sum == 6".into()) }])],
    );
    let (_, line, locals) = stopped_at(&link);
    assert_eq!(line, Some(9));
    let value = |name: &str| locals.iter().find(|v| v.name == name).map(|v| v.value.clone());
    assert_eq!(value("name").as_deref(), Some("\"bEd\""));
    assert_eq!(value("sum").as_deref(), Some("6"));
    assert_eq!(value("numbers").as_deref(), Some("size = 3"));
    assert!(value("point").unwrap().contains("Point[x=3, y=4]"), "{locals:?}");
    // The list's elements, and a watch.
    let reference = locals.iter().find(|v| v.name == "numbers").unwrap().reference;
    link.send(Command::Children { reference });
    let elements = wait(&link, 30, |e| match e {
        Event::Children { variables, .. } => Some(variables.clone()),
        _ => None,
    });
    assert_eq!(elements.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
    let frame = 0;
    let _ = frame;
    link.send(Command::StepOver);
    let (_, line, _) = stopped_at(&link);
    assert_eq!(line, Some(10));
    link.send(Command::Resume);
    let finished = wait(&link, 60, |e| match e {
        Event::Finished { code, error } => Some((*code, error.clone())),
        _ => None,
    });
    assert_eq!(finished.1, None);
    let _ = Path::new("");
}
