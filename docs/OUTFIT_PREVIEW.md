# Review an outfit in motion

## Which application owns what

Aether owns the NIF reader, MO2 game source for the world editor, projected
world materials, DDS interpretation and common material math. Its core crate
supplies the WGSL surface functions, tint composition, sparse body morphs and
studio light controls. The five shared Rust dependencies have one
[revision](AETHER.md). Aether exports room references and resolved lighting.

Studio owns actor selection, equipment slots, the player's head assembly,
animation binding, simulated motion, per-pose skinning, deformation display
and camera playback. It uses its existing VFS for the actor, clips and stage.
Both applications must use the same MO2 profile. Studio's room view renders
local room models and light data. It does not import Aether's entire world
renderer or the projected snow pass.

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
