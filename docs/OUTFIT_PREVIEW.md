# Review an outfit in motion

## Which application owns what

The shared [Aether renderer](AETHER.md) creates the scene pipelines, packs
camera, surface and light data and runs the shadow, material and display
passes. Aether also resolves world records, NIF materials, DDS data and
the stage manifest. The same fragment shader receives static and posed
geometry. All six Aether dependencies use a single revision.

Studio supplies the VFS, actor and head assembly, ARMA selection, pose,
skinning, deformation colors, stage playback and timeline. It submits
mesh data to Aether, schedules the passes, draws animation-specific
effects and puts editor guides over the resolved frame. The skeleton,
annotations and trails stay in Studio. Keep both editors on the same
MO2 profile. Re-export a version 2 stage after changing plugin winners.

## Interactive review

1. Load a build and open **NPC → Outfit preview**. Enter one Data-relative
   `meshes/.../*.nif` path per line. Use the high-weight file of a pair.
   **Apply / reload NIF and DDS** reads the current VFS winners and drops
   cached GPU assets on success. A bad piece leaves the current actor intact.
   Rebuild the VFS after changing profile, archive contents or mod order.
2. With an NPC selected, the preview uses that NPC's weight, skeleton and
   FaceGen. The preview pieces occupy their biped slots before the skin is
   selected. **Keep original NPC parts** allows deliberate additional layers.
   Check the source and slots in the piece inspector.
3. For a player, clear the NPC and set the skeleton, a CharGen preset filename
   under `SKSE/Plugins/CharGen/Presets` and either its weight or a manual
   value. The equipped pieces still need to supply the intended body, hands
   and feet. [BodySlide morphs](BODYSLIDE_PREVIEW.md) apply before skinning.
4. Choose a clip from the animation library, scrub it and toggle **SMP**.
   The [SMP solver](SMP_PREVIEW.md) uses NIF XML links. Check the log for
   missing collision shapes and dropped constraints. Export uses a separate
   in-place simulation state so the timeline retains its moving-root state.
   Alpha-blended shapes with completely transparent DDS levels stay in the
   simulation and are excluded from export camera bounds.
5. Use **Light and material** to rotate or lock the key, adjust ambient light,
   place a colored point light, set vertical FOV and inspect individual maps.
   Material ID uses gray for legacy, amber for Complex Material, cyan for
   PBR and red for PBR with no RMAOS. **Edge strain** hides the room and
   visualizes the largest signed adjacent-edge length change against the
   weighted rest mesh. It removes uniform actor scale, shows compression
   in blue and stretch in red, and saturates at 25 percent. Intersections
   require visual inspection at multiple angles.
6. In Aether, use **View → Animation Studio stage** to export an interior at
   the desired foot position and heading. In Studio use **Light and material
   → Load Aether stage**. Toggle **Stage lighting** to isolate the material.
   Save a project to retain references to the outfit, room, light rig, clip,
   camera and display state. Reopening requires the same source assets.

**Skeleton → Mesh bones** limits links to visible mesh bindings and their
parent chains. Turn it off to see the complete skeleton and SMP overlay.
The timeline clamps saved project times and screenshot offsets to the
loaded clip duration. Frame capture retains subframe times.

## Matching a shot

Shift-click an opaque triangle on the posed character or stage to position
the point light just in front of it. The log shows the hit, lamp coordinates
and texture. The pick uses triangle geometry and can hit a cutout's clear
texels. Use **Light and material → Point light** for the radius, power and
color. Save the project to preserve the rig. The stage path continues to
reference the separate JSON file.

Fixed exposure is the default. **Auto exposure** uses the visible scene.
**Supersample 2x2** helps evaluate hair cards and narrow trim. For repeat
captures use `--fixed-exposure --exposure 1 --supersample`. The stage's
lighting, cell fog and image-space transform can be isolated independently.
To try several rigs, add `--light-series rigs.json` to a screenshot command.
Use a JSON array of option strings such as
`["--exposure 0", "--exposure 1 --supersample"]`. Each entry starts from
default controls. The base shot and its saved project retain their original
settings. Extra frames use the suffixes `.light-01.png`, `.light-02.png`
and so on. For a stage probe set `SDS_PROBE=0.5,0.5;0.6,0.3`. Pairs are
viewport-relative coordinates from the top left. The result appears on
stderr once the actor and room are loaded.

## Repeatable checks

```powershell
sds-anim-studio.exe --project review.sdsproj --wide --maximize-viewport --screenshot check.png
sds-anim-studio.exe --outfit meshes/armor/example/body_1.nif --preset Review.jslot --open meshes/actors/character/animations/mrh_idle.hkx --time 2.5 --stage room.json --yaw 5 --pitch -4 --height 96 --dist 84 --vfov 55 --no-grid --save-project review.sdsproj --screenshot review.png
```

The shot loader accepts repeated `--outfit` arguments, `--outfit-weight`,
`--outfit-male`, `--npc`, `--unarmed`, `--outfit-add`, `--no-smp` and
`--strain`. Use `--project` for interactive loading. Batch PNG and GIF
export accepts the same outfit paths and preset with `--export-batch list.txt
--export-dir review`. Each list row is a clip path or `label|clip path`.
Set `SDS_SHAPES=1` and `SDS_SMP_DEBUG=1` for assets, material classification,
neck distances, steps and contacts. Check failures in the logs and batch CSV.

## Player reconstruction evidence

The following observations use the local SkyrimSE 1.5.97 IDA database,
RaceMenuNG, CommonLibSSE-NG and Community Shaders 5a55f20.

| Evidence | Preview consequence |
| --- | --- |
| TESNPC weight morph 0x1403607E0, 0x1403D7740, 0x1403D72A0 and lookup 0x1403D9D00 | Apply SkinnyMorph at 1 − weight / 100 to the matching TRI. CommonLib identifies ApplySkinnyMorph by IDs 24208 and 24712 |
| Head part preparation 0x1403D2A60, NPC masks 0x140368660 | Resolve the player's HDPT links, extra parts, TXST and TRI independently of baked NPC FaceGen |
| Player tint refresh 0x1408B40C0, mask application 0x1403DB420 and ISAlphaBlend.hlsl | Use ordered mask coverage and tint opacity. The game has dedicated render targets. The preview composes a CPU texture |
| RaceMenuNG PresetInterface.cpp lines 166–170 and 295–318 | Decode hair color, skin tint, packed channels and opacity |
| RaceMenuNG FaceMorphInterface.cpp lines 1135–1174 | Resolve positive and negative slider directions separately and use magnitude for morph application |
| BSLightingShaderMaterialBase texture setup 0x1412CF480 | Inspect the actual bound texture set and flags, including model-space normals, glow and separate specular masks |

A missing extension TRI is reported. A slider count is a count of matched
inputs and cannot certify the final face. Complex RaceMenu overlays, sculpt
data, expressions, hair anisotropy, reflection probes, dynamic shadows and
particle effects still need an in-game comparison. The preview never writes
the player's save or replaces the game's face texture.

Named oversized clips bind by bone name with required humanoid anchors.
For unnamed oversized clips, accept a 99-track character prefix only with
matching skeleton layout, identity binding and thirteen compatible rest
offsets. The viewport reports the mapping. Unrecognized layouts fall back
to the reference pose. A selected OAR variant exercises that clip directly
and does not evaluate the runtime OAR conditions.

## Loading diagnostics

Use `SKYRIM_LOAD_TRACE` with a fresh absolute file path per run. Each row
reports milliseconds from startup and the completed stage. The MO2 index
starts before the window is ready. Library, record and settings work then
overlap. Compare the latest of those three timestamps with `vfs`. On a saved
project, look for `clip`, `room`, `outfit`, `project`, and the first pair of
`texture_begin` and `texture_end`. Screenshot settling adds frames after
the renderer has loaded its assets. Compare the log counts with the same
profile before measuring speed.

Studio rebuilds the virtual filesystem at profile load and discards GPU
textures on profile reload, including replacements under the same key.
Tinted textures, face masks and body overlays still use the CPU compositor.
Ordinary textures use Aether's shared upload path. For a pixel comparison
set `SKYRIM_CPU_DDS=1` and repeat the same capture. Unset the variable
to enable native BC uploads again. Disable `SDS_TEX_DUMP` during benchmarks
because it requires decoding the pixels and writing images.
