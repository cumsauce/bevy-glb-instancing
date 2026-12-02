use bevy::{
    asset::{AssetPath, LoadState, RecursiveDependencyLoadState, embedded_asset},
    camera::{primitives::Aabb, visibility::VisibilitySystems},
    gltf::{Gltf, GltfLoaderSettings},
    material::OpaqueRendererMethod,
    math::Vec3A,
    mesh::MeshTag,
    pbr::{ExtendedMaterial, MaterialExtension},
    prelude::*,
    render::{render_resource::AsBindGroup, storage::ShaderBuffer},
    shader::ShaderRef,
    transform::TransformSystems,
    world_serialization::WorldInstanceReady,
};
use std::{collections::HashMap, path::PathBuf};

const GRID_WIDTH: usize = 3;
const GRID_SPACING: f32 = 2.3;
const SHADER: &str = "embedded://pronie/instances.wesl";

type InstanceMaterial = ExtendedMaterial<StandardMaterial, InstanceExtension>;

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
struct InstanceExtension {
    #[storage(100, read_only, visibility(fragment))]
    instances: Handle<ShaderBuffer>,
}

impl MaterialExtension for InstanceExtension {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

#[derive(Resource)]
struct ModelPath(PathBuf);

#[derive(Resource)]
enum ModelLoad {
    Loading(Handle<Gltf>),
    Measuring {
        scene: Handle<WorldAsset>,
        root: Entity,
    },
    Ready,
}

#[derive(Component)]
struct ModelInstance(u32);

#[derive(Component)]
struct ScenePrepared;

#[derive(Resource)]
struct Instances {
    transforms: Vec<Transform>,
    buffer: Handle<ShaderBuffer>,
    materials: HashMap<AssetId<StandardMaterial>, Handle<InstanceMaterial>>,
}

fn main() -> AppExit {
    let Some(path) = std::env::args_os().nth(1) else {
        eprintln!("Usage: cargo run -- /path/to/model.glb");
        return AppExit::error();
    };
    let model = match std::fs::canonicalize(&path) {
        Ok(path) if path.is_file() && path.extension().is_some_and(|ext| ext == "glb") => path,
        _ => {
            eprintln!(
                "Expected a readable .glb file at {}",
                PathBuf::from(path).display()
            );
            return AppExit::error();
        }
    };
    let Some(asset_dir) = model.parent().and_then(|path| path.to_str()) else {
        eprintln!("The model directory must be valid UTF-8.");
        return AppExit::error();
    };
    let filename = PathBuf::from(model.file_name().unwrap());

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(AssetPlugin {
        file_path: asset_dir.to_owned(),
        ..default()
    }));
    embedded_asset!(app, "instances.wesl");

    app.add_plugins(MaterialPlugin::<InstanceMaterial>::default())
        .insert_resource(ModelPath(filename))
        .insert_resource(GlobalAmbientLight {
            brightness: 250.0,
            ..default()
        })
        .add_systems(Startup, setup)
        .add_systems(Update, load_model)
        .add_systems(
            PostUpdate,
            lay_out_grid
                .after(TransformSystems::Propagate)
                .after(VisibilitySystems::CalculateBounds),
        )
        .add_observer(prepare_scene)
        .run()
}

fn setup(
    mut commands: Commands,
    assets: Res<AssetServer>,
    model: Res<ModelPath>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let glb = assets
        .load_builder()
        .with_settings(|settings: &mut GltfLoaderSettings| {
            settings.load_cameras = false;
            settings.load_lights = false;
        })
        .load(AssetPath::from(model.0.clone()));
    commands.insert_resource(ModelLoad::Loading(glb));

    let mut transforms = Vec::with_capacity(GRID_WIDTH * GRID_WIDTH);
    let mut shader_data = Vec::with_capacity(transforms.capacity());
    for i in 0..GRID_WIDTH * GRID_WIDTH {
        let column = (i % GRID_WIDTH) as f32 - 1.0;
        let row = (i / GRID_WIDTH) as f32 - 1.0;
        let rotation =
            Quat::from_rotation_y(column * 0.65 + row * 0.25) * Quat::from_rotation_x(row * 0.35);
        transforms.push(
            Transform::from_xyz(column * GRID_SPACING, row * GRID_SPACING, 0.0)
                .with_rotation(rotation),
        );

        // Two consecutive vec4 values match InstanceData in the fragment shader.
        let [x, y, z, w] = rotation.to_array();
        let tint = LinearRgba::WHITE.to_f32_array();
        shader_data.push([x, y, z, w, tint[0], tint[1], tint[2], tint[3]]);
    }
    commands.insert_resource(Instances {
        transforms,
        buffer: buffers.add(ShaderBuffer::from(shader_data)),
        materials: HashMap::new(),
    });

    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 0.0, 9.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight {
            illuminance: 7_500.0,
            ..default()
        },
        Transform::from_xyz(2.0, 4.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn load_model(
    mut commands: Commands,
    assets: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    mut load: ResMut<ModelLoad>,
    mut exit: MessageWriter<AppExit>,
) {
    let ModelLoad::Loading(handle) = &*load else {
        return;
    };
    match assets.get_load_states(handle.id()) {
        Some((LoadState::Failed(error), _, _))
        | Some((_, _, RecursiveDependencyLoadState::Failed(error))) => {
            error!("Could not load GLB: {error}");
            exit.write(AppExit::error());
            return;
        }
        Some((LoadState::Loaded, _, RecursiveDependencyLoadState::Loaded)) => {}
        _ => return,
    }
    let Some(gltf) = gltfs.get(handle) else {
        return;
    };
    let Some(scene) = gltf.default_scene.as_ref().or_else(|| gltf.scenes.first()) else {
        error!("The GLB contains no scene.");
        exit.write(AppExit::error());
        return;
    };

    // Measure the first copy at its imported size before placing the grid.
    let root = commands
        .spawn((
            WorldAssetRoot(scene.clone()),
            ModelInstance(0),
            Visibility::Hidden,
            Transform::IDENTITY,
        ))
        .id();
    *load = ModelLoad::Measuring {
        scene: scene.clone(),
        root,
    };
}

fn prepare_scene(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    roots: Query<&ModelInstance>,
    children: Query<&Children>,
    primitives: Query<&MeshMaterial3d<StandardMaterial>, With<Mesh3d>>,
    source_materials: Res<Assets<StandardMaterial>>,
    mut materials: ResMut<Assets<InstanceMaterial>>,
    mut instances: ResMut<Instances>,
) {
    let Ok(instance) = roots.get(ready.entity) else {
        return;
    };
    let buffer = instances.buffer.clone();

    for entity in children.iter_descendants(ready.entity) {
        let Ok(source) = primitives.get(entity) else {
            continue;
        };
        let Some(base) = source_materials.get(source.id()) else {
            continue;
        };
        let material = instances
            .materials
            .entry(source.id())
            .or_insert_with(|| {
                let mut base = base.clone();
                base.opaque_render_method = OpaqueRendererMethod::Forward;
                materials.add(InstanceMaterial {
                    base,
                    extension: InstanceExtension {
                        instances: buffer.clone(),
                    },
                })
            })
            .clone();

        commands
            .entity(entity)
            .remove::<MeshMaterial3d<StandardMaterial>>()
            .insert((MeshMaterial3d(material), MeshTag::new(instance.0)));
    }

    commands.entity(ready.entity).insert(ScenePrepared);
}

fn lay_out_grid(
    mut commands: Commands,
    mut load: ResMut<ModelLoad>,
    instances: Res<Instances>,
    prepared: Query<(), With<ScenePrepared>>,
    children: Query<&Children>,
    primitives: Query<(&Aabb, &GlobalTransform), With<Mesh3d>>,
    mut exit: MessageWriter<AppExit>,
) {
    let ModelLoad::Measuring { scene, root } = &*load else {
        return;
    };
    if !prepared.contains(*root) {
        return;
    }

    let corners = children
        .iter_descendants(*root)
        .filter_map(|entity| primitives.get(entity).ok())
        .flat_map(|(bounds, transform)| {
            (0..8).map(move |corner| {
                let signs = Vec3A::new(
                    if corner & 1 == 0 { -1.0 } else { 1.0 },
                    if corner & 2 == 0 { -1.0 } else { 1.0 },
                    if corner & 4 == 0 { -1.0 } else { 1.0 },
                );
                transform.transform_point(Vec3::from(bounds.center + bounds.half_extents * signs))
            })
        });
    let Some(bounds) = Aabb::enclosing(corners) else {
        error!("The GLB scene contains no renderable mesh bounds.");
        exit.write(AppExit::error());
        return;
    };

    let center = Vec3::from(bounds.center);
    let radius = bounds.half_extents.length();
    let scale = if radius > 0.0 { 0.95 / radius } else { 1.0 };
    for (index, pose) in instances.transforms.iter().enumerate() {
        // Rotate each copy around the center of the imported scene.
        let transform = pose
            .with_scale(Vec3::splat(scale))
            .with_translation(pose.translation - pose.rotation * (center * scale));
        if index == 0 {
            commands
                .entity(*root)
                .insert((transform, Visibility::Inherited));
        } else {
            commands.spawn((
                WorldAssetRoot(scene.clone()),
                ModelInstance(index as u32),
                transform,
            ));
        }
    }

    info!(
        "Loaded GLB and placed {} instances",
        instances.transforms.len()
    );
    *load = ModelLoad::Ready;
}
