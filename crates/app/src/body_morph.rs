//! Apply RaceMenu body sliders once in bind space, after NPC weight blending.
use crate::character::Character;
use aether_core::body_tri::{self, Channel, Morph};
use aether_nif::typed::{controllers::NiStringExtraData, Ctx, TypedBlock};
use aether_nif::NifFile;
use sds_vfs::{normalize, Vfs};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// BodySlide attaches one BODYTRI to the root or to a shape.
pub fn reference(nif: &NifFile) -> Option<String> {
    let ctx = Ctx::of(&nif.header).ok()?;
    nif.blocks.iter().find_map(|block| {
        let extra = NiStringExtraData::decode(block, ctx).ok()?;
        extra
            .name
            .resolve(&nif.header)?
            .eq_ignore_ascii_case("BODYTRI")
            .then_some(())?;
        let path = extra.value.resolve(&nif.header)?.trim();
        if path.is_empty() || path.starts_with(['/', '\\']) || path.contains(':') {
            return None;
        }
        let path = normalize(path);
        let path = path.strip_prefix("data/").unwrap_or(&path);
        if !path.ends_with(".tri") || path.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return None;
        }
        Some(if path.starts_with("meshes/") {
            path.to_owned()
        } else {
            format!("meshes/{path}")
        })
    })
}

pub struct BodyMorphs(BTreeMap<String, f32>);

impl BodyMorphs {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let mut weights = BTreeMap::new();
        if value.is_null() {
            return Ok(Self(weights));
        }
        for item in value.as_array().ok_or("Expected bodyMorphs array")? {
            let name = item["name"].as_str().ok_or("Missing body morph name")?;
            // A preset can store several independent contributors to one slider.
            let mut weight = 0.0;
            for key in item["keys"].as_array().ok_or("Missing body morph keys")? {
                weight += key["value"].as_f64().ok_or("Invalid body morph value")?;
            }
            let weight = weight as f32;
            if !weight.is_finite() {
                return Err(format!("Invalid body morph {name}"));
            }
            if weight != 0.0 {
                weights.insert(name.to_owned(), weight);
            }
        }
        Ok(Self(weights))
    }

    pub fn apply(&self, character: &mut Character, vfs: &Vfs) -> Result<(), String> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut matched = BTreeSet::new();
        let paths: BTreeSet<_> = character.body_tris.values().collect();
        for path in paths {
            let bytes = vfs
                .read(path)
                .map_err(|e| format!("BODYTRI {path} — {e}"))?;
            let morphs = body_tri::parse(&bytes).map_err(|e| format!("BODYTRI {path} — {e}"))?;
            let mut applied = 0;
            for mesh in character
                .meshes
                .iter_mut()
                .chain(&mut character.coll_meshes)
            {
                if character.body_tris.get(&mesh.piece) != Some(path) || mesh.raw.is_empty() {
                    continue;
                }
                for morph in morphs.iter().filter(|m| m.shape == mesh.shape) {
                    let Some(&weight) = self.0.get(morph.name) else {
                        continue;
                    };
                    apply_offsets(morph, weight, &mut mesh.raw, &mut mesh.uvs).map_err(|e| {
                        format!("BODYTRI {path} / {} / {} — {e}", mesh.shape, morph.name)
                    })?;
                    matched.insert(morph.name.to_owned());
                    applied += 1;
                }
            }
            character.notes.push(format!(
                "BODYTRI {path} · {applied} channels · {}",
                vfs.origin(path).unwrap_or_default()
            ));
        }
        let unmatched = self
            .0
            .keys()
            .filter(|name| !matched.contains(name.as_str()))
            .count();
        if unmatched > 0 {
            character.notes.push(format!(
                "BODYTRI · {unmatched} preset entries without matching sliders"
            ));
        }
        Ok(())
    }
}

fn apply_offsets(
    morph: &Morph<'_>,
    weight: f32,
    vertices: &mut [([f32; 3], [f32; 3], [u16; 4], [f32; 4])],
    uvs: &mut [[f32; 2]],
) -> Result<(), String> {
    for (index, delta) in morph.offsets() {
        let target: &mut [f32] = match morph.channel {
            Channel::Position => {
                &mut vertices
                    .get_mut(index)
                    .ok_or_else(|| format!("vertex {index} out of range"))?
                    .0
            }
            Channel::Uv => uvs
                .get_mut(index)
                .ok_or_else(|| format!("UV {index} out of range"))?,
        };
        for (axis, component) in target.iter_mut().zip(delta) {
            *axis += component * weight;
            if !axis.is_finite() {
                return Err(format!("non-finite offset at vertex {index}"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn combines_signed_keys_and_skips_zero() {
        let preset = json!([
            {"name":"A","keys":[{"key":"X","value":-1.0},{"key":"Y","value":0.5}]},
            {"name":"B","keys":[{"key":"X","value":0}]}
        ]);
        let weights = BodyMorphs::parse(&preset).unwrap();
        assert_eq!(weights.0.len(), 1);
        assert_eq!(weights.0["A"], -0.5);
        assert!(BodyMorphs::parse(&json!([])).unwrap().0.is_empty());
        assert!(BodyMorphs::parse(&Value::Null).unwrap().0.is_empty());
    }

    #[test]
    fn offsets_preserve_skin_weights_and_reject_wrong_topology() {
        let bytes = b"PIRT\x01\0\x01B\x01\0\x01A\0\0\0\x3f\x01\0\x01\0\x02\0\xfc\xff\0\0\x01\0\x01B\x01\0\x01A\0\0\0\x3f\x01\0\x01\0\x02\0\xfc\xff";
        let morphs = body_tri::parse(bytes).unwrap();
        let vertex = ([1.; 3], [0., 0., 1.], [1; 4], [0.25; 4]);
        let mut vertices = [vertex; 2];
        let mut uvs = [[0.; 2]; 2];
        for morph in &morphs {
            apply_offsets(morph, -0.5, &mut vertices, &mut uvs).unwrap();
        }
        assert_eq!(vertices[0], vertex);
        assert_eq!(vertices[1], ([0.5, 2., 1.], vertex.1, vertex.2, vertex.3));
        assert_eq!(uvs, [[0.; 2], [-0.5, 1.]]);
        assert!(apply_offsets(&morphs[0], 1., &mut vertices[..1], &mut uvs).is_err());
    }
}
