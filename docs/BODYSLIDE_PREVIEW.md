# BodySlide morphs in player previews

Load a RaceMenu preset with an outfit built using BodySlide's **Build Morphs** option. Studio reads each piece's `BODYTRI` string from its NIF and resolves the referenced TRI through the active VFS. Paths such as `actors\character\character assets\femalebody.tri` are relative to `meshes/`. Each distinct TRI is read once per player build.

The player loader sums signed `bodyMorphs[].keys[].value` entries for each slider. The preview uses additive key aggregation and exact shape and slider names. Empty or zero-valued presets skip TRI loading. A preset can also contain plugin settings such as XPMSE weapon positions. The log counts entries without matching sliders.

Studio first blends the weight pair, then applies the sparse position and UV changes to the skinned bind buffers, including collision meshes. Skinning and SMP use the resulting geometry. Authored normals, bone weights and indices are preserved. A missing referenced file, invalid TRI or out-of-range active vertex stops the player build with a diagnostic. Check that the NIF and TRI come from compatible builds.

## Source and verification

BodySlide's `src/bodyslide/BodySlideAppMorphFiles.cpp` excludes clamp and zap sliders and removes zapped vertices before assigning indices. Its `src/files/TriFile.cpp` writes the little-endian `TRIP` constant as `PIRT`. Each table contains named shapes and sliders, a float scale and sparse unsigned 16-bit indices with signed 16-bit deltas. The position table has three components per record. The optional UV table has two. Aether's `body_tri` parser borrows the records and decodes the active sliders on demand.

The offline bind-space check in `jobs/cs-preview/check_body_morph.rs` used the Vanilla MO2 profile, the Dint999 combined female body and the winning `Output_Bodyslide` TRI. It exercised the Studio morph loader against actual skinned buffers before animation.

| Preset | Applied channels | CBBE vertices moved | Bra | Panty |
| --- | ---: | ---: | ---: | ---: |
| Obsidian Orbit - Cool Local A | 0 | 0 / 13,554 | 0 / 500 | 0 / 664 |
| Angi Replacer | 93 | 13,374 / 13,554 | 500 / 500 | 664 / 664 |

Run the parser tests from AetherRust with `cargo test --offline -p aether-core --lib body_tri`. Run the slider tests from Skyrim-Animation-Studio with `cargo test --locked -p sds-anim-studio body_morph`.
