mod instancing;

use bevy::{
    asset::{AssetPath, LoadState, RecursiveDependencyLoadState, embedded_asset},
    camera::primitives::Aabb,
    ecs::system::SystemParam,
    gltf::{Gltf, GltfLoaderSettings},
    material::OpaqueRendererMethod,
    math::{Affine3A, Vec3A},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline},
    prelude::*,
    render::{
        render_resource::{AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError},
        storage::ShaderBuffer,
    },
    shader::ShaderRef,
};
use instancing::{InstancedModel, InstancedPrimitive, InstancingPlugin};
use std::{collections::HashMap, path::PathBuf};

const GRID_WIDTH: usize = 3;
const GRID_SPACING: f32 = 2.3;
const SHADER: &str = "embedded://pronie/instances.wesl";

type InstanceMaterial = ExtendedMaterial<StandardMaterial, InstanceExtension>;

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
struct InstanceExtension {
    #[storage(100, read_only, visibility(vertex, fragment))]
    instances: Handle<ShaderBuffer>,
}

impl MaterialExtension for InstanceExtension {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // This renderer uses the imported static geometry and one node transform per draw.
        descriptor.layout[2] = pipeline.mesh_pipeline.mesh_layouts.model_only.clone();
        Ok(())
    }
}

#[derive(Resource)]
struct ModelPath(PathBuf);

#[derive(Resource)]
struct ModelLoad(Handle<Gltf>);

#[derive(SystemParam)]
struct GltfAssets<'w> {
    models: Res<'w, Assets<Gltf>>,
    scenes: Res<'w, Assets<WorldAsset>>,
    materials: Res<'w, Assets<StandardMaterial>>,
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

    app.add_plugins((
        MaterialPlugin::<InstanceMaterial>::default(),
        InstancingPlugin,
    ))
    .insert_resource(ModelPath(filename))
    .insert_resource(GlobalAmbientLight {
        brightness: 250.0,
        ..default()
    })
    .add_systems(Startup, setup)
    .add_systems(Update, load_model.run_if(resource_exists::<ModelLoad>))
    .run()
}

fn setup(mut commands: Commands, assets: Res<AssetServer>, model: Res<ModelPath>) {
    let glb = assets
        .load_builder()
        .with_settings(|settings: &mut GltfLoaderSettings| {
            settings.load_cameras = false;
            settings.load_lights = false;
        })
        .load(AssetPath::from(model.0.clone()));
    commands.insert_resource(ModelLoad(glb));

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
    gltf_assets: GltfAssets,
    mut materials: ResMut<Assets<InstanceMaterial>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    load: Res<ModelLoad>,
    mut exit: MessageWriter<AppExit>,
) {
    match assets.get_load_states(load.0.id()) {
        Some((LoadState::Failed(error), _, _))
        | Some((_, _, RecursiveDependencyLoadState::Failed(error))) => {
            error!("Could not load GLB: {error}");
            exit.write(AppExit::error());
            return;
        }
        Some((LoadState::Loaded, _, RecursiveDependencyLoadState::Loaded)) => {}
        _ => return,
    }

    let Some(gltf) = gltf_assets.models.get(&load.0) else {
        return;
    };
    let Some(scene) = gltf
        .default_scene
        .as_ref()
        .or_else(|| gltf.scenes.first())
        .and_then(|scene| gltf_assets.scenes.get(scene))
    else {
        error!("The GLB contains no scene.");
        exit.write(AppExit::error());
        return;
    };

    // Read the scene asset directly. Its nodes never need to enter the app world.
    let nodes: Vec<_> = scene
        .world
        .iter_entities()
        .filter_map(|entity| {
            let material_id = entity.get::<MeshMaterial3d<StandardMaterial>>()?.id();
            let material = gltf_assets.materials.get(material_id)?;
            Some((
                entity.get::<Mesh3d>()?,
                (material_id, material),
                entity.get::<Aabb>()?,
                scene_transform(&scene.world, entity.id()),
            ))
        })
        .collect();

    let corners = nodes.iter().flat_map(|(_, _, bounds, transform)| {
        (0..8).map(move |corner| {
            let signs = Vec3A::new(
                if corner & 1 == 0 { -1.0 } else { 1.0 },
                if corner & 2 == 0 { -1.0 } else { 1.0 },
                if corner & 4 == 0 { -1.0 } else { 1.0 },
            );
            transform.transform_point3(Vec3::from(bounds.center + bounds.half_extents * signs))
        })
    });
    let Some(bounds) = Aabb::enclosing(corners) else {
        error!("The GLB scene contains no renderable mesh bounds.");
        exit.write(AppExit::error());
        return;
    };

    let radius = bounds.half_extents.length();
    let scale = if radius > 0.0 { 0.95 / radius } else { 1.0 };
    let fit = Affine3A::from_scale_rotation_translation(
        Vec3::splat(scale),
        Quat::IDENTITY,
        -Vec3::from(bounds.center) * scale,
    );
    let instance_data = grid_instances();
    let instance_count = instance_data.len() as u32;
    let instance_buffer = buffers.add(ShaderBuffer::from(instance_data));
    let mut material_handles = HashMap::new();
    let primitives: Vec<_> = nodes
        .into_iter()
        .map(|(mesh, (material_id, base), bounds, transform)| {
            let material = material_handles
                .entry(material_id)
                .or_insert_with(|| {
                    let mut base = base.clone();
                    base.opaque_render_method = OpaqueRendererMethod::Forward;
                    materials.add(InstanceMaterial {
                        base,
                        extension: InstanceExtension {
                            instances: instance_buffer.clone(),
                        },
                    })
                })
                .clone();
            let transform = fit * transform;
            InstancedPrimitive {
                mesh: mesh.0.clone(),
                material,
                transform,
                center: transform.transform_point3(bounds.center.into()),
            }
        })
        .collect();
    info!(
        "Loaded {} GLB primitives for {instance_count} instances on one entity",
        primitives.len()
    );
    commands.spawn((
        Name::new("Instanced GLB"),
        InstancedModel {
            primitives: primitives.into(),
            instance_count,
        },
    ));
    commands.remove_resource::<ModelLoad>();
}

fn scene_transform(world: &World, mut entity: Entity) -> Affine3A {
    let mut transform = Affine3A::IDENTITY;
    loop {
        let node = world.entity(entity);
        if let Some(local) = node.get::<Transform>() {
            transform = local.compute_affine() * transform;
        }
        let Some(parent) = node.get::<ChildOf>() else {
            return transform;
        };
        entity = parent.parent();
    }
}

fn grid_instances() -> Vec<[Vec4; 3]> {
    let mut instances = Vec::with_capacity(GRID_WIDTH * GRID_WIDTH);
    let middle = (GRID_WIDTH - 1) as f32 * 0.5;
    for row in 0..GRID_WIDTH {
        for column in 0..GRID_WIDTH {
            let column = column as f32 - middle;
            let row = row as f32 - middle;
            let rotation = Quat::from_rotation_y(column * 0.65 + row * 0.25)
                * Quat::from_rotation_x(row * 0.35);
            // Match InstanceData's translation, rotation, and tint fields in the shader.
            instances.push([
                Vec4::new(column * GRID_SPACING, row * GRID_SPACING, 0.0, 0.0),
                Vec4::from_array(rotation.to_array()),
                Vec4::from_array(LinearRgba::WHITE.to_f32_array()),
            ]);
        }
    }
    instances
}
