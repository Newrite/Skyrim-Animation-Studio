# Build the bridge outside the Studio workspace. No changes to either external checkout.
param(
    [Parameter(Mandatory)] [string] $Instance,
    [Parameter(Mandatory)] [string] $Profile,
    [Parameter(Mandatory)] [string] $Plugin,
    [Parameter(Mandatory)] [string] $Cell,
    [Parameter(Mandatory)] [string] $OutputFile,
    [string] $Aether = "$PSScriptRoot\..\..\Skyrim VFX Editor Rust",
    [string] $CollisionTool = "$PSScriptRoot\..\..\CollisionTool"
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..").Path.Replace('\','/')
$core = (Resolve-Path "$Aether\crates").Path.Replace('\','/')
$collision = (Resolve-Path "$CollisionTool\Cargo\crates\collide\src").Path.Replace('\','/')
$build = "$root/target/cell-import"
New-Item -ItemType Directory -Force -Path $build | Out-Null
$utf8 = [System.Text.UTF8Encoding]::new($false)
$manifest = @"
[workspace]
[package]
name = "studio-cell-import"
version = "0.1.0"
edition = "2021"
[lib]
name = "sds_vfs"
path = "$root/crates/vfs/src/lib.rs"
[[bin]]
name = "studio-cell-import"
path = "bridge.rs"
[dependencies]
aether-core = { path = "$core/core" }
aether-nif = { path = "$core/nif" }
aether-esp = { path = "$core/esp" }
aether-world = { path = "$core/world" }
serde_json = "1"
[profile.dev]
opt-level = 1
"@
# Use only the wireframe reader and its two dependencies. CollisionTool's
# normal manifest expects a sibling SkyrimVFXEditor and builds the simulator.
$bridge = @"
#[allow(dead_code)] #[path = "$collision/hull.rs"] mod hull;
#[allow(dead_code)] #[path = "$collision/cms.rs"] mod cms;
#[allow(dead_code)] #[path = "$collision/draw.rs"] mod draw;
include!("$root/tools/import_cell.rs");
"@
[IO.File]::WriteAllText("$build/Cargo.toml", $manifest, $utf8)
[IO.File]::WriteAllText("$build/bridge.rs", $bridge, $utf8)
cargo run --manifest-path "$build/Cargo.toml" -- "$Instance" "$Profile" "$Plugin" "$Cell" "$OutputFile"
exit $LASTEXITCODE
