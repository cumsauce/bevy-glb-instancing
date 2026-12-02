# Bevy GLB instancing

Run the demo with a GLB file. It opens the model’s default scene and shows nine copies at different rotations.

```sh
cargo run -- "/path/to/model.glb"
```

Requires Rust 1.97.1 or newer.

- The [Bevy instancing example](https://bevy.org/examples/shaders/custom-shader-instancing/) starts with a cube. This demo loads a GLB scene so it can keep the model’s meshes, node transforms, and materials.
- Each copy reuses the imported mesh handles and shares one extended material per original material. That lets Bevy batch copies that use the same mesh and material.
- The fragment shader samples the imported textures and applies a tint. A mesh tag tells the shader which instance to read for its tint and rotation. The rotation is stored as an `(x, y, z, w)` quaternion and also applied to the instance’s transform.
