//! Times the code lookups on a real project (`BED_BEVY_PROJECT`).
use bedtime_bevy::source;
use std::time::Instant;

#[test]
#[ignore]
fn scans_a_project_quickly() {
    let Ok(root) = std::env::var("BED_BEVY_PROJECT") else {
        return;
    };
    let t = Instant::now();
    let files = source::rust_files(&[root.into()]);
    println!("{} files in {:?}", files.len(), t.elapsed());
    for ty in ["PlanetCamera", "DirectionalLight", "Transform", "Camera3d", "Settings"] {
        let t = Instant::now();
        let found = source::find_definition(&files, ty);
        println!("definition {ty}: {found:?} in {:?}", t.elapsed());
    }
    for (ty, path) in [("DirectionalLight", ".illuminance"), ("Transform", ".translation.x"), ("PlanetCamera", ".target_distance"), ("Settings", ".camera_speed")] {
        let t = Instant::now();
        let found = source::find_field(&files, ty, path);
        println!("field {ty}{path}: {} in {:?}", found.len(), t.elapsed());
    }
    let t = Instant::now();
    let found = source::find_transform(&files, "Sun");
    println!("transform: {} in {:?}", found.len(), t.elapsed());
}
