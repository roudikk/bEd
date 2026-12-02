//! The editor against a real Bevy game: builds it with the agent, runs it,
//! and drives it as the panel does. Ignored by default (it builds a game,
//! Bevy and all): run with
//! `cargo test -p bedtime-bevy --test live -- --ignored --nocapture`.
//! The game is `tests/game`, or `BED_BEVY_PROJECT` (a Bevy 0.20 project with
//! the same entities). Set `CARGO_TARGET_DIR` to reuse a Bevy build.
use bedtime_bevy::{
    project,
    session::{Pending, Phase, Session},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

struct Driver {
    session: Session,
    messages: Vec<Value>,
}

impl Driver {
    /// Polls until `found` picks something out of a new message.
    fn wait<T>(
        &mut self,
        what: &str,
        seconds: u64,
        mut found: impl FnMut(&Value) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        // What came in while waiting for something else.
        let earlier = std::mem::take(&mut self.messages);
        for (i, message) in earlier.iter().enumerate() {
            if let Some(t) = found(message) {
                self.messages = earlier[i + 1..].to_vec();
                return t;
            }
        }
        loop {
            let (lines, messages) = self.session.poll();
            for line in lines {
                println!("  | {}", line.text.lines().next().unwrap_or(""));
            }
            for message in messages {
                if let Some(t) = found(&message) {
                    return t;
                }
                self.messages.push(message);
            }
            if let Phase::Failed(reason) = self.session.phase.clone().into_failure() {
                panic!("{what}: the game stopped: {reason}");
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn reply(&mut self, message: Value, what: &str) -> Value {
        self.session.request(message, Pending::Ignore);
        self.wait(what, 20, |m| {
            (m["t"] == "reply").then(|| {
                if let Some(error) = m["error"].as_str() {
                    panic!("{what}: {error}");
                }
                m["ok"].clone()
            })
        })
    }

    fn inspect(&mut self, entity: u64, what: &str, check: impl Fn(&Value) -> bool) -> Value {
        self.session
            .send(json!({"t": "select", "entities": [entity]}));
        self.wait(what, 20, |m| {
            (m["t"] == "inspect" && m["e"] == entity && check(m)).then(|| m.clone())
        })
    }
}

trait Failure {
    fn into_failure(self) -> Phase;
}

impl Failure for Phase {
    fn into_failure(self) -> Phase {
        match self {
            Phase::Exited(Some(code)) if code != 0 => Phase::Failed(format!("exit code {code}")),
            Phase::Failed(r) => Phase::Failed(r),
            _ => Phase::Starting,
        }
    }
}

fn component<'a>(inspect: &'a Value, name: &str) -> &'a Value {
    inspect["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

fn field<'a>(node: &'a Value, name: &str) -> &'a Value {
    node["f"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f[0] == name)
        .map(|f| &f[1])
        .unwrap_or_else(|| panic!("no field {name} in {node}"))
}

#[test]
#[ignore]
fn edits_a_running_game() {
    let root = std::env::var("BED_BEVY_PROJECT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/game"));
    assert!(project::looks_like_bevy(&root));
    let project = project::load(&root).expect("cargo metadata");
    assert!(project.supported(), "Bevy {}", project.bevy_version);
    let lock_before = std::fs::read(project.root.join("Cargo.lock")).ok();
    let game = project.games[0].clone();
    let mut driver = Driver {
        session: Session::start(project.clone(), game, true, false),
        messages: Vec::new(),
    };

    driver.wait("the agent's hello", 900, |m| {
        (m["t"] == "hello").then_some(())
    });
    assert_eq!(
        std::fs::read(project.root.join("Cargo.lock")).ok(),
        lock_before,
        "Cargo.lock was put back after the patched build"
    );
    driver.session.send(json!({"t": "views", "scene": {"w": 320, "h": 180, "active": true}, "game": {"w": 320, "h": 180, "active": true}}));

    let rows = driver.wait("the hierarchy", 30, |m| {
        let rows = m["rows"].as_array()?;
        rows.iter().any(|r| r[2] == "Cube 0").then(|| rows.clone())
    });
    let cube = rows.iter().find(|r| r[2] == "Cube 0").unwrap()[0]
        .as_u64()
        .unwrap();
    let turntable = rows.iter().find(|r| r[2] == "Turntable").unwrap()[0]
        .as_u64()
        .unwrap();
    assert_eq!(
        rows.iter().find(|r| r[2] == "Cube 0").unwrap()[1].as_u64(),
        Some(turntable)
    );

    // Pause first, so the game's systems don't move what's edited.
    driver.session.send(json!({"t": "pause"}));
    driver.wait("paused", 10, |m| {
        (m["t"] == "stats" && m["paused"] == true).then_some(())
    });

    // A field, by path.
    driver.session.send(json!({"t": "set", "edits": [{"e": cube, "c": "bevy_transform::components::transform::Transform", "p": ".translation.x", "v": 5.5}]}));
    let inspected = driver.inspect(cube, "the moved cube", |m| {
        m["components"].as_array().is_some_and(|c| {
            c.iter()
                .any(|c| c["name"] == "Transform" && c["value"]["f"][0][1]["f"][0][1]["v"] == 5.5)
        })
    });
    assert!(
        inspected["global"]
            .as_array()
            .is_some_and(|g| g.len() == 16)
    );
    // The game's own component.
    driver
        .session
        .send(json!({"t": "set", "edits": [{"e": cube, "c": "Spinner", "p": ".speed", "v": 9.0}]}));
    driver.inspect(cube, "the spinner's speed", |m| {
        m["components"].as_array().is_some_and(|c| {
            c.iter()
                .any(|c| c["name"] == "Spinner" && c["value"]["f"][0][1]["v"] == 9.0)
        })
    });
    // An enum's variant.
    driver.session.send(json!({"t": "set", "edits": [{"e": cube, "c": "Visibility", "p": "", "v": {"$variant": "Hidden"}}]}));
    driver.inspect(cube, "the hidden cube", |m| {
        m["components"].as_array().is_some_and(|c| {
            c.iter()
                .any(|c| c["name"] == "Visibility" && c["value"]["v"] == "Hidden")
        })
    });
    // The material, through its handle.
    let inspected = driver.inspect(cube, "the material", |m| {
        m["components"].as_array().is_some_and(|c| {
            c.iter().any(|c| {
                c["name"]
                    .as_str()
                    .is_some_and(|n| n.starts_with("MeshMaterial3d"))
            })
        })
    });
    let material = component(&inspected, "MeshMaterial3d<StandardMaterial>");
    let handle = &material["value"]["f"][0];
    assert_eq!(handle["k"], "h", "{handle}");
    let hid = handle["hid"].as_u64().expect("the material is inlined");
    let base_color = field(&handle["asset"], "base_color");
    assert_eq!(base_color["k"], "en");
    assert_eq!(
        base_color["rgba"].as_array().map(Vec::len),
        Some(4),
        "{base_color}"
    );
    driver.reply(json!({"t": "set_asset", "edits": [{"hid": hid, "p": ".base_color", "v": {"$srgba": [1.0, 0.0, 1.0, 1.0]}}]}), "recolour");
    driver.inspect(cube, "the recoloured material", |m| {
        m["components"].as_array().is_some_and(|c| {
            c.iter().any(|c| {
                c["name"] == "MeshMaterial3d<StandardMaterial>"
                    && c["value"]["f"][0]["asset"]["f"]
                        .as_array()
                        .and_then(|f| f.iter().find(|f| f[0] == "base_color"))
                        .is_some_and(|f| f[1]["v"] == "Srgba" && f[1]["rgba"][1] == 0.0)
            })
        })
    });
    // Adding and removing a component.
    driver.reply(json!({"t": "insert", "e": cube, "c": "Bob"}), "insert Bob");
    let types = driver.reply(json!({"t": "types"}), "types");
    assert!(
        types
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "Spinner")
    );
    driver.reply(
        json!({"t": "remove", "e": cube, "c": "Spinner"}),
        "remove Spinner",
    );
    driver.inspect(cube, "Spinner gone", |m| {
        m["components"]
            .as_array()
            .is_some_and(|c| !c.iter().any(|c| c["name"] == "Spinner"))
    });
    // Spawning, duplicating, reparenting, renaming, despawning.
    let spawned = driver
        .reply(
            json!({"t": "spawn", "name": "Made in bEd", "parent": turntable}),
            "spawn",
        )
        .as_u64()
        .unwrap();
    let copies = driver.reply(json!({"t": "duplicate", "entities": [cube]}), "duplicate");
    assert_eq!(copies.as_array().unwrap().len(), 1);
    driver.reply(
        json!({"t": "reparent", "entities": [spawned], "parent": null}),
        "reparent",
    );
    driver.reply(
        json!({"t": "rename", "e": spawned, "name": "Renamed"}),
        "rename",
    );
    driver.wait("the renamed root", 10, |m| {
        m["rows"]
            .as_array()?
            .iter()
            .any(|r| r[2] == "Renamed" && r[1].is_null())
            .then_some(())
    });
    // Picking at the Scene view's centre finds something.
    let picked = driver.reply(json!({"t": "pick", "x": 160, "y": 90}), "pick");
    println!("picked {picked}");
    // A scene file of the turntable.
    let scene = std::env::temp_dir().join("bed-live-turntable.scn.ron");
    let saved = driver.reply(
        json!({"t": "save_scene", "entities": [turntable], "path": scene.to_string_lossy()}),
        "save scene",
    );
    let text = std::fs::read_to_string(&scene).expect("the scene file");
    assert!(text.contains("Spinner") || text.contains("Bob"), "{text}");
    println!("scene: {} bytes, left out {}", text.len(), saved["dropped"]);
    // Resources.
    let resources = driver.reply(json!({"t": "resources"}), "resources");
    let score = resources
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "Score")
        .expect("Score")
        .clone();
    driver.reply(
        json!({"t": "set_resource", "edits": [{"c": score["path"], "p": ".0", "v": 41}]}),
        "set Score",
    );
    let value = driver.reply(json!({"t": "resource", "c": score["path"]}), "Score");
    assert_eq!(value["f"][0]["v"], 41, "{value}");
    // A model from a file: placed, saved as a scene (its handles as paths),
    // and the scene loaded back.
    if project.games[0].dir.join("assets/models/cube.glb").exists() {
        driver.session.send(json!({"t": "play"}));
        let model = driver
            .reply(json!({"t": "spawn_asset", "path": "models/cube.glb", "translation": [2.0, 0.0, 2.0]}), "place a model")
            .as_u64()
            .unwrap();
        driver.wait("the model's entities", 60, |m| {
            m["rows"]
                .as_array()?
                .iter()
                .any(|r| r[1].as_u64() == Some(model))
                .then_some(())
        });
        let file = project.games[0]
            .dir
            .join("assets/scenes/bed-live-model.scn.ron");
        let saved = driver.reply(
            json!({"t": "save_scene", "entities": [model], "path": file.to_string_lossy()}),
            "save the model",
        );
        let text = std::fs::read_to_string(&file).unwrap();
        println!(
            "model scene: {} bytes, left out {}",
            text.len(),
            saved["dropped"]
        );
        assert!(text.contains("cube.glb"), "handles saved as paths");
        let loaded = driver
            .reply(json!({"t": "load_scene", "path": "scenes/bed-live-model.scn.ron", "translation": [-2.0, 0.0, -2.0]}), "load the scene")
            .as_u64()
            .unwrap();
        driver.wait("the loaded scene's entities", 60, |m| {
            m["rows"]
                .as_array()?
                .iter()
                .any(|r| r[1].as_u64() == Some(loaded))
                .then_some(())
        });
        let _ = std::fs::remove_file(&file);
        driver.session.send(json!({"t": "pause"}));
    }
    // Stepping one frame while paused.
    driver.session.send(json!({"t": "step", "frames": 1}));
    // Frames of both views.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = [false, false];
    while Instant::now() < deadline && !(seen[0] && seen[1]) {
        driver.session.poll();
        for (i, slot) in driver.session.frames.iter().enumerate() {
            if let Some(frame) = slot.lock().unwrap().take() {
                assert_eq!((frame.width, frame.height), (320, 180));
                assert!(frame.rgba.iter().any(|b| *b != 0));
                seen[i] = true;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen, [true, true], "frames of the Scene and Game views");
    driver.session.stop();
}

/// Any game (`BED_BEVY_PROJECT`): it runs in the editor with its assets
/// found, and its Game view isn't black. Writes the Game view to
/// `BED_BEVY_FRAME` (a .bmp) when that's set.
#[test]
#[ignore]
fn runs_a_project() {
    let Ok(root) = std::env::var("BED_BEVY_PROJECT") else {
        println!("BED_BEVY_PROJECT isn't set");
        return;
    };
    let project = project::load(std::path::Path::new(&root)).expect("cargo metadata");
    let game = project.games[0].clone();
    let mut session = Session::start(project, game, true, false);
    let started = Instant::now();
    let mut missing = Vec::new();
    let mut hello = false;
    while started.elapsed() < Duration::from_secs(1500) {
        let (lines, messages) = session.poll();
        for line in lines {
            if line.text.contains("Path not found") {
                missing.push(line.text.clone());
            }
        }
        if messages.iter().any(|m| m["t"] == "hello") {
            hello = true;
            break;
        }
        if let Phase::Failed(reason) = session.phase.clone().into_failure() {
            panic!("the game stopped: {reason}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(hello, "no hello from the agent");
    session.send(json!({"t": "views", "scene": {"w": 640, "h": 360, "active": false}, "game": {"w": 640, "h": 360, "active": true}}));
    // A while for the game to load and draw.
    let settle = Instant::now();
    while settle.elapsed() < Duration::from_secs(25) {
        let (lines, _) = session.poll();
        for line in lines {
            if line.text.contains("Path not found") {
                missing.push(line.text.clone());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Into a loaded game (BED_BEVY_CLICK="x,y": a menu button), then its fps.
    if let Ok(at) = std::env::var("BED_BEVY_CLICK") {
        let (x, y) = at.split_once(',').unwrap();
        let (x, y) = (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap());
        session.send(json!({"t": "input", "events": [
            {"k": "focus", "on": true}, {"k": "move", "x": x, "y": y},
        ]}));
        std::thread::sleep(Duration::from_millis(300));
        session.send(json!({"t": "input", "events": [
            {"k": "button", "b": 0, "down": true}, {"k": "button", "b": 0, "down": false},
            {"k": "leave"}, {"k": "focus", "on": false},
        ]}));
        let watch = Instant::now();
        let mut hierarchy_at = Vec::new();
        let settle = std::env::var("BED_BEVY_SETTLE").ok().and_then(|s| s.parse().ok()).unwrap_or(70);
        while watch.elapsed() < Duration::from_secs(settle) {
            let (_, messages) = session.poll();
            for m in messages {
                if m["t"] == "stats" {
                    println!("  {:>3}s fps {:>5.1}  {} entities", watch.elapsed().as_secs(), m["fps"].as_f64().unwrap_or(0.0), m["entities"]);
                }
                if m["t"] == "hierarchy" {
                    hierarchy_at.push((watch.elapsed().as_secs_f32(), m["rows"].as_array().map_or(0, Vec::len)));
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("hierarchy sent at {:?}", hierarchy_at.iter().rev().take(6).collect::<Vec<_>>());
        // Selecting entities of each kind: does the game keep its fps?
        session.send(json!({"t": "refresh"}));
        let mut rows = Vec::new();
        let look = Instant::now();
        while look.elapsed() < Duration::from_secs(5) && rows.is_empty() {
            for m in session.poll().1 {
                if let Some(r) = m["rows"].as_array() {
                    rows = r.clone();
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut picks: Vec<(String, u64)> = vec![("nothing".into(), u64::MAX)];
        for row in &rows {
            let kind = row[3].to_string();
            if picks.iter().filter(|(k, _)| *k == kind).count() < 2 {
                picks.push((kind, row[0].as_u64().unwrap()));
            }
        }
        // The roots with the most below them.
        let mut below: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
        let parent: std::collections::HashMap<u64, u64> = rows.iter().filter_map(|r| Some((r[0].as_u64()?, r[1].as_u64()?))).collect();
        for row in &rows {
            let mut at = row[0].as_u64().unwrap();
            while let Some(&p) = parent.get(&at) {
                *below.entry(p).or_default() += 1;
                at = p;
            }
        }
        let mut big: Vec<_> = below.into_iter().collect();
        big.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (entity, n) in big.into_iter().take(3) {
            picks.push((format!("root of {n}"), entity));
        }
        // With the Scene view open, as in the editor: it draws the selection.
        session.send(json!({"t": "views", "scene": {"w": 640, "h": 360, "active": true}, "game": {"w": 640, "h": 360, "active": true}}));
        // A sweep: the costliest inspection over many entities.
        session.send(json!({"t": "views", "scene": {"w": 640, "h": 360, "active": true}, "game": {"w": 640, "h": 360, "active": true}}));
        let step = (rows.len() / 60).max(1);
        let mut worst: Vec<(f64, String, u64)> = Vec::new();
        for row in rows.iter().step_by(step) {
            let entity = row[0].as_u64().unwrap();
            session.send(json!({"t": "select", "entities": [entity]}));
            let watch = Instant::now();
            let mut most = 0.0f64;
            while watch.elapsed() < Duration::from_millis(1100) {
                for m in session.poll().1 {
                    if m["t"] == "stats" && watch.elapsed() > Duration::from_millis(150) {
                        most = most.max(m["inspect_ms"].as_f64().unwrap_or(0.0));
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            worst.push((most, row[3].to_string(), entity));
        }
        worst.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("  sweep of {}: costliest {:?}", worst.len(), &worst[..worst.len().min(5)]);
        for (kind, entity) in picks {
            let entities: Vec<u64> = if entity == u64::MAX { vec![] } else { vec![entity] };
            session.send(json!({"t": "select", "entities": entities}));
            let watch = Instant::now();
            let (mut fps, mut ms, mut bytes, mut sends) = (Vec::new(), 0.0, 0, 0);
            while watch.elapsed() < Duration::from_secs(4) {
                for m in session.poll().1 {
                    if m["t"] == "stats" && watch.elapsed() > Duration::from_millis(1200) {
                        fps.push(m["fps"].as_f64().unwrap_or(0.0));
                        ms = m["inspect_ms"].as_f64().unwrap_or(0.0);
                    }
                    if m["t"] == "inspect" {
                        sends += 1;
                        bytes = bytes.max(m.to_string().len());
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("  select {kind:<12} {entity:>12}: fps {fps:.0?} inspect {ms:.1}ms, {sends} sends, {bytes} bytes");
        }
        session.send(json!({"t": "select", "entities": []}));
    }
    // The game camera, with nothing sent to the game: does it move?
    session.send(json!({"t": "refresh"}));
    let mut camera = None;
    let mut rows_seen = Vec::new();
    let look = Instant::now();
    while look.elapsed() < Duration::from_secs(5) && camera.is_none() {
        let (_, messages) = session.poll();
        for m in messages {
            if let Some(rows) = m["rows"].as_array() {
                rows_seen = rows.clone();
                camera = rows.iter().find(|r| r[3] == "camera").and_then(|r| r[0].as_u64());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(camera) = camera {
        session.send(json!({"t": "select", "entities": [camera]}));
        let mut samples = Vec::new();
        let watch = Instant::now();
        while watch.elapsed() < Duration::from_secs(4) {
            let (_, messages) = session.poll();
            for m in messages {
                if m["t"] == "inspect" && m["e"] == camera {
                    if let Some(t) = m["components"].as_array().and_then(|c| c.iter().find(|c| c["name"] == "Transform")) {
                        samples.push(t["value"]["f"][0][1]["f"].clone());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let first = samples.first().cloned();
        let last = samples.last().cloned();
        println!("camera translation: first {first:?}
                    last  {last:?} ({} samples)", samples.len());
    } else {
        println!("no Camera3d row; kinds: {:?}", rows_seen.iter().map(|r| r[3].to_string()).collect::<std::collections::BTreeSet<_>>());
    }
    let frame = session.frames[1].lock().unwrap().take().expect("a Game view frame");
    // Hovering the game's UI (BED_BEVY_HOVER="x,y", in view pixels).
    if let (Ok(at), Ok(path)) = (std::env::var("BED_BEVY_HOVER"), std::env::var("BED_BEVY_FRAME")) {
        let (x, y) = at.split_once(',').unwrap();
        session.send(json!({"t": "input", "events": [{"k": "focus", "on": true}, {"k": "move", "x": x.parse::<f32>().unwrap(), "y": y.parse::<f32>().unwrap()}]}));
        let wait = Instant::now();
        while wait.elapsed() < Duration::from_secs(2) {
            let _ = session.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        let hovered = session.frames[1].lock().unwrap().take().expect("a frame after hovering");
        write_bmp(&path.replace(".bmp", "-hover.bmp"), hovered.width, hovered.height, &hovered.rgba);
        session.send(json!({"t": "input", "events": [{"k": "leave"}, {"k": "focus", "on": false}]}));
    }
    let lit = frame
        .rgba
        .chunks(4)
        .filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30)
        .count();
    let share = lit as f32 / (frame.width * frame.height) as f32;
    println!("frame {}x{}, {:.0}% lit, {} missing assets", frame.width, frame.height, share * 100.0, missing.len());
    if let Ok(path) = std::env::var("BED_BEVY_FRAME") {
        write_bmp(&path, frame.width, frame.height, &frame.rgba);
    }
    session.stop();
    for line in missing.iter().take(5) {
        println!("  {line}");
    }
    assert!(missing.is_empty(), "{} assets weren't found", missing.len());
    assert!(share > 0.05, "the Game view is black");
}

fn write_bmp(path: &str, width: u32, height: u32, rgba: &[u8]) {
    let row = (width * 3).div_ceil(4) * 4;
    let size = 54 + row * height;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..height).rev() {
        let start = out.len();
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i]]);
        }
        out.resize(start + row as usize, 0);
    }
    std::fs::write(path, out).unwrap();
}
