use crate::InstanceMaterial;
use bevy::{
    asset::UntypedAssetId,
    core_pipeline::{
        core_3d::{
            AlphaMask3d, Opaque3d, Opaque3dBatchSetKey, Opaque3dBinKey, Transparent3d,
            TransparentSortingInfo3d,
        },
        prepass::{OpaqueNoLightmap3dBatchSetKey, OpaqueNoLightmap3dBinKey},
    },
    ecs::{
        query::QueryItem,
        system::{
            SystemParamItem,
            lifetimeless::{Read, SRes},
        },
    },
    material::{
        RenderPhaseType,
        key::{ErasedMaterialPipelineKey, ErasedMeshPipelineKey},
    },
    math::Affine3A,
    pbr::{
        MeshFlags, MeshPipeline, MeshPipelineKey, MeshTransforms, MeshUniform, PreparedMaterial,
        SetMeshViewBindGroup, SetMeshViewBindingArrayBindGroup, Transmissive3d, ViewKeyCache,
        alpha_mode_pipeline_key, base_specialize,
    },
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        erased_render_asset::ErasedRenderAssets,
        extract_component::{ExtractComponent, ExtractComponentPlugin},
        material_bind_groups::{MaterialBindGroupAllocators, MaterialBindGroupSlot},
        mesh::{
            MeshMetadataFallbackBuffer, RenderMesh, RenderMeshBufferInfo, allocator::MeshAllocator,
        },
        render_asset::RenderAssets,
        render_phase::{
            AddRenderCommand, BinnedRenderPhaseType, DrawFunctions, PhaseItem, PhaseItemExtraIndex,
            RenderCommand, RenderCommandResult, TrackedRenderPass, ViewBinnedRenderPhases,
            ViewSortedRenderPhases,
        },
        render_resource::{
            BindGroup, BufferId, CachedRenderPipelineId, GpuArrayBuffer, PipelineCache,
        },
        renderer::{RenderDevice, RenderQueue},
        sync_component::SyncComponent,
        sync_world::MainEntity,
        view::{ExtractedView, RetainedViewEntity},
    },
};
use std::{collections::HashMap, sync::Arc};

pub(crate) struct InstancedPrimitive {
    pub mesh: Handle<Mesh>,
    pub material: Handle<InstanceMaterial>,
    pub transform: Affine3A,
    pub center: Vec3,
}

#[derive(Component, Clone)]
pub(crate) struct InstancedModel {
    pub primitives: Arc<[InstancedPrimitive]>,
    pub instance_count: u32,
}

impl SyncComponent<RenderApp> for InstancedModel {
    type Target = Self;
}

impl ExtractComponent<RenderApp> for InstancedModel {
    type QueryData = &'static Self;
    type QueryFilter = ();
    type Out = Self;

    fn extract_component(model: QueryItem<'_, '_, Self::QueryData>) -> Option<Self> {
        Some(model.clone())
    }
}

pub(crate) struct InstancingPlugin;

impl Plugin for InstancingPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(ExtractComponentPlugin::<InstancedModel>::default());
        app.sub_app_mut(RenderApp)
            .init_resource::<ViewDraws>()
            .add_render_command::<Opaque3d, DrawBatch<OPAQUE>>()
            .add_render_command::<AlphaMask3d, DrawBatch<MASK>>()
            .add_render_command::<Transmissive3d, DrawBatch<TRANSMISSIVE>>()
            .add_render_command::<Transparent3d, DrawBatch<TRANSPARENT>>()
            .add_systems(Render, queue_models.in_set(RenderSystems::QueueMeshes));
    }
}

const OPAQUE: usize = 0;
const MASK: usize = 1;
const TRANSMISSIVE: usize = 2;
const TRANSPARENT: usize = 3;

type DrawBatch<const PHASE: usize> = (
    SetMeshViewBindGroup<0>,
    SetMeshViewBindingArrayBindGroup<1>,
    DrawPrimitives<PHASE>,
);

#[derive(Resource, Default)]
struct ViewDraws(HashMap<(RetainedViewEntity, MainEntity), [Vec<PrimitiveDraw>; 4]>);

struct PrimitiveDraw {
    pipeline: CachedRenderPipelineId,
    mesh: AssetId<Mesh>,
    mesh_group: BindGroup,
    material: UntypedAssetId,
    sorting: TransparentSortingInfo3d,
}

#[derive(Default)]
struct MeshGroups(HashMap<(MainEntity, usize), MeshGroup>);

struct MeshGroup {
    metadata_buffer: BufferId,
    metadata_index: u32,
    material_slot: MaterialBindGroupSlot,
    bind_group: BindGroup,
}

fn queue_models(
    world: &mut World,
    models: &mut QueryState<(Entity, &MainEntity, &InstancedModel)>,
    views: &mut QueryState<&ExtractedView>,
    mut mesh_groups: Local<MeshGroups>,
) {
    let models: Vec<_> = models
        .iter(world)
        .map(|(entity, main, model)| ((entity, *main), model.primitives.clone()))
        .collect();
    mesh_groups
        .0
        .retain(|(main, _), _| models.iter().any(|(entity, _)| entity.1 == *main));
    let view_keys = world.resource::<ViewKeyCache>();
    let views: Vec<_> = views
        .iter(world)
        .filter_map(|view| {
            Some((
                view.retained_view_entity,
                *view_keys.get(&view.retained_view_entity)?,
                view.rangefinder3d(),
            ))
        })
        .collect();
    let previous_draws = std::mem::take(&mut world.resource_mut::<ViewDraws>().0);
    for ((view, entity), _) in previous_draws {
        if let Some(phase) = world
            .resource_mut::<ViewBinnedRenderPhases<Opaque3d>>()
            .get_mut(&view)
        {
            phase.remove(entity);
        }
        if let Some(phase) = world
            .resource_mut::<ViewBinnedRenderPhases<AlphaMask3d>>()
            .get_mut(&view)
        {
            phase.remove(entity);
        }
    }
    let mut view_draws = HashMap::new();

    for (view, view_key, rangefinder) in views {
        for (entity, primitives) in &models {
            let mut draws: [Vec<_>; 4] = std::array::from_fn(|_| Vec::new());
            for (index, primitive) in primitives.iter().enumerate() {
                let mesh_id = primitive.mesh.id();
                let material_id = primitive.material.id().untyped();
                let meshes = world.resource::<RenderAssets<RenderMesh>>();
                let materials = world.resource::<ErasedRenderAssets<PreparedMaterial>>();
                let (Some(mesh), Some(material)) =
                    (meshes.get(mesh_id), materials.get(material_id))
                else {
                    continue;
                };
                let properties = material.properties.clone();
                let mesh_key = view_key
                    | MeshPipelineKey::from_bits_retain(mesh.key_bits.bits())
                        .difference(MeshPipelineKey::MORPH_TARGETS)
                    | properties
                        .mesh_pipeline_key_bits
                        .downcast::<MeshPipelineKey>()
                    | alpha_mode_pipeline_key(
                        properties.alpha_mode,
                        &Msaa::from_samples(view_key.msaa_samples()),
                    );
                let key = ErasedMaterialPipelineKey {
                    type_id: material_id.type_id(),
                    mesh_key: ErasedMeshPipelineKey::new(mesh_key),
                    material_key: properties.material_key.clone(),
                };
                let layout = mesh.layout.clone();
                let Some(mesh_group) = mesh_group(
                    world,
                    &mut mesh_groups,
                    (entity.1, index),
                    primitive,
                    material.binding.slot,
                ) else {
                    continue;
                };
                let pipeline = match base_specialize(world, key, &layout, &properties) {
                    Ok(pipeline) => pipeline,
                    Err(error) => {
                        error!("Could not specialize GLB primitive: {error}");
                        continue;
                    }
                };
                let phase = match properties.render_phase_type {
                    RenderPhaseType::Transmissive
                        if view_key.contains(MeshPipelineKey::VIEW_TRANSMISSION_TEXTURE) =>
                    {
                        TRANSMISSIVE
                    }
                    _ => match properties.alpha_mode {
                        AlphaMode::Opaque | AlphaMode::AlphaToCoverage => OPAQUE,
                        AlphaMode::Mask(_) => MASK,
                        _ => TRANSPARENT,
                    },
                };
                draws[phase].push(PrimitiveDraw {
                    pipeline,
                    mesh: mesh_id,
                    mesh_group,
                    material: material_id,
                    sorting: TransparentSortingInfo3d::Sorted {
                        mesh_center: primitive.center,
                        depth_bias: properties.depth_bias,
                    },
                });
            }

            for phase in [TRANSMISSIVE, TRANSPARENT] {
                draws[phase].sort_by(|a, b| {
                    a.sorting
                        .sort_distance(&rangefinder)
                        .total_cmp(&b.sorting.sort_distance(&rangefinder))
                });
            }
            queue_phases(world, view, *entity, &draws);
            view_draws.insert((view, entity.1), draws);
        }
    }
    world.resource_mut::<ViewDraws>().0 = view_draws;
}

fn mesh_group(
    world: &World,
    groups: &mut MeshGroups,
    key: (MainEntity, usize),
    primitive: &InstancedPrimitive,
    material_slot: MaterialBindGroupSlot,
) -> Option<BindGroup> {
    let allocator = world.resource::<MeshAllocator>();
    let mesh = primitive.mesh.id();
    let (metadata, metadata_index) = allocator
        .mesh_metadata_slice(&mesh)
        .map(|slice| (slice.buffer, slice.range.start))
        .or_else(|| {
            world
                .get_resource::<MeshMetadataFallbackBuffer>()
                .map(|fallback| (&fallback.buffer, 0))
        })?;
    let metadata_buffer = metadata.id();
    if let Some(group) = groups.0.get(&key)
        && group.metadata_buffer == metadata_buffer
        && group.metadata_index == metadata_index
        && group.material_slot == material_slot
    {
        return Some(group.bind_group.clone());
    }

    let device = world.resource::<RenderDevice>();
    let transform = primitive.transform.into();
    let mut flags = MeshFlags::LOD_INDEX_MASK;
    flags.set(
        MeshFlags::SIGN_DETERMINANT_MODEL_3X3,
        primitive.transform.matrix3.determinant() > 0.0,
    );
    let mut uniform = GpuArrayBuffer::new(&device.limits());
    uniform.push(MeshUniform::new(
        &MeshTransforms {
            world_from_local: transform,
            previous_world_from_local: transform,
            flags: flags.bits(),
        },
        0,
        material_slot,
        None,
        None,
        None,
        None,
        Some(metadata_index),
    ));
    uniform.write_buffer(device, world.resource::<RenderQueue>());
    let bind_group = world.resource::<MeshPipeline>().mesh_layouts.model_only(
        device,
        world.resource::<PipelineCache>(),
        &uniform.binding()?,
        metadata,
    );
    groups.0.insert(
        key,
        MeshGroup {
            metadata_buffer,
            metadata_index,
            material_slot,
            bind_group: bind_group.clone(),
        },
    );
    Some(bind_group)
}

fn queue_phases(
    world: &mut World,
    view: RetainedViewEntity,
    entity: (Entity, MainEntity),
    draws: &[Vec<PrimitiveDraw>; 4],
) {
    // Each phase sees one item for the model. Its draw command binds and draws the
    // appropriate primitives individually, with every grid copy in each draw.
    if let Some(first) = draws[OPAQUE].first() {
        let draw_function = world
            .resource::<DrawFunctions<Opaque3d>>()
            .read()
            .id::<DrawBatch<OPAQUE>>();
        if let Some(phase) = world
            .resource_mut::<ViewBinnedRenderPhases<Opaque3d>>()
            .get_mut(&view)
        {
            phase.add(
                Opaque3dBatchSetKey {
                    pipeline: first.pipeline,
                    draw_function,
                    material_bind_group_index: None,
                    slabs: default(),
                    lightmap_slab: None,
                },
                Opaque3dBinKey {
                    asset_id: first.material,
                },
                entity,
                default(),
                BinnedRenderPhaseType::NonMesh,
            );
        }
    }

    if let Some(first) = draws[MASK].first() {
        let draw_function = world
            .resource::<DrawFunctions<AlphaMask3d>>()
            .read()
            .id::<DrawBatch<MASK>>();
        if let Some(phase) = world
            .resource_mut::<ViewBinnedRenderPhases<AlphaMask3d>>()
            .get_mut(&view)
        {
            phase.add(
                OpaqueNoLightmap3dBatchSetKey {
                    pipeline: first.pipeline,
                    draw_function,
                    material_bind_group_index: None,
                    slabs: default(),
                },
                OpaqueNoLightmap3dBinKey {
                    asset_id: first.material,
                },
                entity,
                default(),
                BinnedRenderPhaseType::NonMesh,
            );
        }
    }

    if let Some(first) = draws[TRANSMISSIVE].first() {
        let draw_function = world
            .resource::<DrawFunctions<Transmissive3d>>()
            .read()
            .id::<DrawBatch<TRANSMISSIVE>>();
        if let Some(phase) = world
            .resource_mut::<ViewSortedRenderPhases<Transmissive3d>>()
            .get_mut(&view)
        {
            phase.add_transient(Transmissive3d {
                sorting_info: first.sorting,
                distance: 0.0,
                pipeline: first.pipeline,
                entity,
                draw_function,
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: false,
            });
        }
    }

    if let Some(first) = draws[TRANSPARENT].first() {
        let draw_function = world
            .resource::<DrawFunctions<Transparent3d>>()
            .read()
            .id::<DrawBatch<TRANSPARENT>>();
        if let Some(phase) = world
            .resource_mut::<ViewSortedRenderPhases<Transparent3d>>()
            .get_mut(&view)
        {
            phase.add_transient(Transparent3d {
                sorting_info: first.sorting,
                distance: 0.0,
                pipeline: first.pipeline,
                entity,
                draw_function,
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed: false,
            });
        }
    }
}

struct DrawPrimitives<const PHASE: usize>;

impl<P: PhaseItem, const PHASE: usize> RenderCommand<P> for DrawPrimitives<PHASE> {
    type Param = (
        SRes<ViewDraws>,
        SRes<PipelineCache>,
        SRes<RenderAssets<RenderMesh>>,
        SRes<MeshAllocator>,
        SRes<ErasedRenderAssets<PreparedMaterial>>,
        SRes<MaterialBindGroupAllocators>,
    );
    type ViewQuery = Read<ExtractedView>;
    type ItemQuery = Read<InstancedModel>;

    fn render<'w>(
        item: &P,
        view: &'w ExtractedView,
        model: Option<&'w InstancedModel>,
        (draws, pipelines, meshes, allocator, materials, material_groups): SystemParamItem<
            'w,
            '_,
            Self::Param,
        >,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(model) = model else {
            return RenderCommandResult::Skip;
        };
        let Some(draws) = draws
            .into_inner()
            .0
            .get(&(view.retained_view_entity, item.main_entity()))
        else {
            return RenderCommandResult::Skip;
        };
        let pipelines = pipelines.into_inner();
        let meshes = meshes.into_inner();
        let allocator = allocator.into_inner();
        let materials = materials.into_inner();
        let material_groups = material_groups.into_inner();

        for draw in &draws[PHASE] {
            let Some(pipeline) = pipelines.get_render_pipeline(draw.pipeline) else {
                continue;
            };
            let Some(material_group) = materials.get(draw.material).and_then(|material| {
                material_groups
                    .get(&draw.material.type_id())?
                    .get(material.binding.group)?
                    .bind_group()
            }) else {
                continue;
            };
            let (Some(mesh), Some(vertices)) = (
                meshes.get(draw.mesh),
                allocator.mesh_vertex_slice(&draw.mesh),
            ) else {
                continue;
            };

            pass.set_render_pipeline(pipeline);
            pass.set_bind_group(2, &draw.mesh_group, &[]);
            pass.set_bind_group(3, material_group, &[]);
            pass.set_vertex_buffer(0, vertices.buffer.slice(..));
            let instances = 0..model.instance_count;
            match mesh.buffer_info {
                RenderMeshBufferInfo::Indexed {
                    index_format,
                    count,
                } => {
                    let Some(indices) = allocator.mesh_index_slice(&draw.mesh) else {
                        continue;
                    };
                    pass.set_index_buffer(indices.buffer.slice(..), index_format);
                    pass.draw_indexed(
                        indices.range.start..indices.range.start + count,
                        vertices.range.start as i32,
                        instances,
                    );
                }
                RenderMeshBufferInfo::NonIndexed => {
                    pass.draw(
                        vertices.range.start..vertices.range.start + mesh.vertex_count,
                        instances,
                    );
                }
            }
        }
        RenderCommandResult::Success
    }
}
