//! Against crates.io itself (ignored: it needs the network).
//! `cargo test -p bedtime-cargo --test live -- --ignored --nocapture`
use bedtime_cargo::{manifest, registry};
use std::time::{Duration, Instant};

fn wait_for<T>(mut found: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(value) = found() {
            return Some(value);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
#[ignore]
fn asks_crates_io() {
    let start = Instant::now();
    let serde = wait_for(|| registry::lookup("serde")).expect("serde");
    println!("serde: {} releases, latest {} ({:?}, fresh {})", serde.releases.len(), serde.latest().unwrap().num, start.elapsed(), serde.fresh);
    let fresh = wait_for(|| registry::lookup("serde").filter(|k| k.fresh)).expect("serde from crates.io");
    println!("from crates.io: latest {} ({:?})", fresh.latest().unwrap().num, start.elapsed());
    let features: Vec<String> = fresh.latest().unwrap().all_features().into_iter().map(|f| f.0).collect();
    println!("serde features: {features:?}");
    assert!(features.contains(&"derive".to_owned()));
    // A crate that isn't.
    let _ = registry::lookup("no-such-crate-bed-check-xyz");
    assert!(wait_for(|| registry::missing("no-such-crate-bed-check-xyz").then_some(())).is_some());
    // A search.
    let _ = registry::search("bevy_eg");
    let found = wait_for(|| {
        let found = registry::search("bevy_eg");
        found.iter().any(|f| !f.description.is_empty()).then_some(found)
    })
    .expect("search results");
    println!("search bevy_eg: {:?}", found.iter().take(5).map(|f| (&f.name, &f.version)).collect::<Vec<_>>());
    assert!(found.iter().any(|f| f.name == "bevy_egui"));
}

#[test]
#[ignore]
fn reads_real_manifests() {
    let files = std::env::var("BED_CARGO_FILES").unwrap_or_else(|_| "../../../Cargo.toml".to_owned());
    for file in files.split('|') {
        let text = std::fs::read_to_string(file).unwrap();
        let deps = manifest::dependencies(&manifest::parse(&text));
        // Everything looked up, then checked.
        for d in deps.iter().filter(|d| !d.elsewhere) {
            let _ = registry::lookup(d.name());
        }
        for d in deps.iter().filter(|d| !d.elsewhere) {
            let _ = wait_for(|| registry::lookup(d.name()).filter(|k| k.fresh).map(|_| ()).or_else(|| registry::missing(d.name()).then_some(())));
        }
        for problem in bedtime_cargo::problems(std::path::Path::new(file), &text) {
            println!("  ! {problem}");
        }
        println!("{file}: {} dependencies", deps.len());
        for d in deps.iter().take(0) {
            println!("  {:<28} {:<14} features {:?}{}{}", d.name(), d.version.as_ref().map_or("", |v| v.0.as_str()), d.features.iter().map(|f| &f.0).collect::<Vec<_>>(), if d.elsewhere { " (elsewhere)" } else { "" }, if d.workspace { " (workspace)" } else { "" });
        }
    }
}
