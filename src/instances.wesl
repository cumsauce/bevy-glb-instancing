import bevy_pbr::render::{
    forward_io::{FragmentOutput, Vertex, VertexOutput, decompress_vertex},
    mesh_functions,
    view_transformations::position_world_to_clip,
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
    pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT,
};

struct InstanceData {
    translation: vec4<f32>,
    // Model-root rotation in quaternion (x, y, z, w) order.
    rotation: vec4<f32>,
    tint: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100)
var<storage, read> instances: array<InstanceData>;

fn rotate(rotation: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let axis = rotation.xyz;
    let t = 2.0 * cross(axis, v);
    return v + rotation.w * t + cross(axis, t);
}

@vertex
fn vertex(input: Vertex) -> VertexOutput {
    // The mesh binding describes this primitive. The GPU instance index selects a grid copy.
    let node_index = 0u;
    let v = decompress_vertex(input, node_index);
    let instance = instances[input.instance_index];
    let node = mesh_functions::get_world_from_local(node_index);
    let position = (node * vec4<f32>(v.position, 1.0)).xyz;

    var out: VertexOutput;
    out.world_position = vec4<f32>(
        rotate(instance.rotation, position) + instance.translation.xyz, 1.0
    );
    out.position = position_world_to_clip(out.world_position.xyz);
    @if(VERTEX_NORMALS)
    out.world_normal = rotate(
        instance.rotation, mesh_functions::mesh_normal_local_to_world(v.normal, node_index)
    );
    @if(VERTEX_TANGENTS) {
        let tangent = mesh_functions::mesh_tangent_local_to_world(node, v.tangent, node_index);
        out.world_tangent = vec4<f32>(rotate(instance.rotation, tangent.xyz), tangent.w);
    }
    @if(VERTEX_UVS_A)
    out.uv = v.uv;
    @if(VERTEX_UVS_B)
    out.uv_b = v.uv_b;
    @if(VERTEX_COLORS)
    out.color = v.color;
    out.instance_index = input.instance_index;
    return out;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    let instance = instances[in.instance_index];
    var surface_in = in;
    surface_in.instance_index = 0u;
    var surface = pbr_input_from_standard_material(surface_in, is_front);
    surface.material.base_color *= instance.tint;
    surface.material.base_color = alpha_discard(
        surface.material.flags,
        surface.material.alpha_cutoff,
        surface.material.base_color,
    );

    var color = surface.material.base_color;
    if (surface.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        color = apply_pbr_lighting(surface);
    }

    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(surface, color);
    return out;
}
