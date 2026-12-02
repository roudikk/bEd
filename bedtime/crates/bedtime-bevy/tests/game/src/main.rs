use bevy::prelude::*;

/// Spins its entity around Y.
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct Spinner {
    speed: f32,
}

/// Bobs up and down.
#[derive(Component, Reflect)]
#[reflect(Component)]
struct Bob {
    height: f32,
    rate: f32,
    origin: f32,
}

#[derive(Resource, Reflect, Default)]
#[reflect(Resource)]
struct Score(u32);

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .register_type::<Spinner>()
        .register_type::<Bob>()
        .register_type::<Score>()
        .init_resource::<Score>()
        .add_systems(Startup, setup)
        .add_systems(Update, (spin, bob, count))
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Name::new("Ground"),
        Mesh3d(meshes.add(Plane3d::default().mesh().size(20.0, 20.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.3, 0.5, 0.3))),
    ));
    let parent = commands
        .spawn((
            Name::new("Turntable"),
            Spinner { speed: 0.6 },
            Transform::from_xyz(0.0, 0.5, 0.0),
            Visibility::default(),
        ))
        .id();
    for i in 0..5 {
        let angle = i as f32 / 5.0 * std::f32::consts::TAU;
        commands.spawn((
            Name::new(format!("Cube {i}")),
            Mesh3d(meshes.add(Cuboid::new(0.8, 0.8, 0.8))),
            MeshMaterial3d(materials.add(Color::hsl(i as f32 * 72.0, 0.7, 0.55))),
            Transform::from_xyz(angle.cos() * 3.0, 0.4, angle.sin() * 3.0),
            Spinner { speed: 2.0 },
            Bob { height: 0.4, rate: 1.0 + i as f32 * 0.3, origin: 0.4 },
            ChildOf(parent),
        ));
    }
    commands.spawn((
        Name::new("Sphere"),
        Mesh3d(meshes.add(Sphere::new(0.7))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.9, 0.9, 1.0),
            metallic: 0.8,
            perceptual_roughness: 0.2,
            ..default()
        })),
        Transform::from_xyz(0.0, 1.2, 0.0),
        ChildOf(parent),
    ));
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { shadow_maps_enabled: true, illuminance: 8000.0, ..default() },
        Transform::from_xyz(4.0, 8.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Name::new("Main Camera"),
        Camera3d::default(),
        Transform::from_xyz(-6.0, 5.0, 9.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}

fn spin(time: Res<Time>, mut q: Query<(&Spinner, &mut Transform)>) {
    for (s, mut t) in &mut q {
        t.rotate_y(s.speed * time.delta_secs());
    }
}

fn bob(time: Res<Time>, mut q: Query<(&Bob, &mut Transform)>) {
    for (b, mut t) in &mut q {
        t.translation.y = b.origin + (time.elapsed_secs() * b.rate).sin() * b.height;
    }
}

fn count(mut score: ResMut<Score>, keys: Res<ButtonInput<KeyCode>>) {
    if keys.just_pressed(KeyCode::Space) {
        score.0 += 1;
    }
}
