# Bevy GLB instancing

This Bevy demo draws nine copies of a GLB scene from a single model entity. Each copy has a different rotation, and each mesh primitive keeps its imported material.

## Run

Requires Rust 1.97.1 or newer and a GPU supported by Bevy.

```sh
cargo run -- "/path/to/model.glb"
```

The demo uses the GLB’s default scene, or the first scene if the file specifies no default. It fits the scene to a common size and arranges the copies in a 3×3 grid.

## How it works

1. **Import the scene.** The loader reads the scene asset directly and walks each mesh node’s parent chain to recover its transform. It stores the mesh handles, transforms, and materials on one entity named **Instanced GLB**. The GLB’s scene hierarchy stays in the asset. [`src/main.rs`](src/main.rs)
2. **Submit the instanced draws.** The render command binds each primitive’s geometry and material, then draws with an instance range of `0..9`. In the main pass, a GLB with four primitives therefore uses four draws to render all nine copies. With an ECS inspector attached, you can verify that **Instanced GLB** is the only model entity. [`src/instancing.rs`](src/instancing.rs)
3. **Place and shade each copy.** The vertex shader uses `@builtin(instance_index)` to look up the copy’s translation and quaternion in a shared storage buffer. It applies the imported node transform, rotates the copy around the scene center, and moves it into place. The fragment shader reads the same instance’s tint and retains Bevy’s PBR texture sampling, alpha handling, and lighting. [`src/instances.wesl`](src/instances.wesl)

## Scope

The demo renders static geometry. Skinning and morph targets are outside this draw path. Blended primitives are sorted as instanced batches.
