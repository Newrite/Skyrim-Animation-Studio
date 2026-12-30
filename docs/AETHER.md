# Aether dependencies

Studio and the cell importer share six GPL-3.0 crates from
[Newrite/AetherRust](https://github.com/Newrite/AetherRust). The root
[`Cargo.toml`](../Cargo.toml) pins the same commit for all six. The Git CLI
must have read access to that private repository on the first build and
when the pin changes. Use your normal Git credential manager. Run Cargo
from the Studio root so it reads [the project config](../.cargo/config.toml).

## Build and update

```powershell
git ls-remote https://github.com/Newrite/AetherRust.git refs/heads/main
cargo +1.95.0 build --locked -p sds-anim-studio -p sds-projectile-studio
cargo +1.95.0 test --locked --workspace
```

To update Aether, replace all six `rev` values in the root manifest with
the same full commit SHA. Run `cargo +1.95.0 build --workspace` to refresh
`Cargo.lock`, then repeat the locked checks above and [import a cell](SCENE.md).
Commit both files together. CollisionTool is only required for the
`studio-cell-import` binary with its `collision-tool` feature enabled.

## Work on Aether locally

Save the following as `.cargo/aether-local.toml` in Studio. These paths
assume sibling checkouts. Adjust them if needed.

```toml
[patch."https://github.com/Newrite/AetherRust.git"]
aether = { path = "../AetherRust/crates/app" }
aether-codecs = { path = "../AetherRust/crates/codecs" }
aether-core = { path = "../AetherRust/crates/core" }
aether-esp = { path = "../AetherRust/crates/esp" }
aether-nif = { path = "../AetherRust/crates/nif" }
aether-world = { path = "../AetherRust/crates/world" }
```

Start with a clean lockfile. Cargo changes the source entries in
`Cargo.lock` when switching between Git and local paths. Pass the override
on every local invocation, including the importer.

```powershell
cargo +1.95.0 --config .cargo/aether-local.toml build --workspace
cargo +1.95.0 --config .cargo/aether-local.toml run -p studio-cell-import --features collision-tool -- C:/SkyrimRP/MO2 'REBORN Beta 0.5' RP_Mapping.esp 83FE96 room-local.json
```

Set `$env:COLLISION_TOOL_DIR` to the CollisionTool root if it is outside
the default sibling directory. To switch back, run
`cargo +1.95.0 build --workspace` without the override and check
`git diff -- Cargo.lock` before committing.

See [Outfit preview](OUTFIT_PREVIEW.md) for the actor, room and lighting workflow.
