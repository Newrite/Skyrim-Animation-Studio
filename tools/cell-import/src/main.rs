include!(concat!(env!("OUT_DIR"), "/collision.rs"));

use aether_esp::world::{enabled_placement, model_path, RefrView, WorldIndex, REFR_DELETED};
use aether_esp::{resolve::RecordSource, GlobalId, LoadedSet, PluginFile};
use aether_world::scene::refr_rows;
use sds_vfs::{Progress, Source, Vfs};
use serde_json::json;
use std::error::Error;
use std::io::BufWriter;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [instance, profile, plugin, cell, output] = args.as_slice() else {
        return Err(
            "expected MO2 instance, profile, cell plugin, local hexadecimal ID and output path"
                .into(),
        );
    };
    let vfs = Vfs::build(
        &Source::Mo2 {
            instance: instance.into(),
            profile: profile.clone(),
        },
        &Progress::default(),
    )?;
    let mut set = LoadedSet::default();
    for name in &vfs.plugins {
        let path = vfs
            .loose_path(name)
            .ok_or_else(|| format!("Missing plugin: {name}"))?;
        set.push(name, PluginFile::open(&path)?)?;
    }
    let id = GlobalId {
        module: set.module_of(plugin).ok_or("Cell plugin not loaded")?,
        object_id: u32::from_str_radix(cell.trim_start_matches("0x"), 16)?,
    };
    let index = WorldIndex::build(&set)?;
    let room = index
        .interiors
        .get(&id)
        .ok_or("No interior with that form ID")?;
    let source = RecordSource::from(&set);
    let mut props = Vec::new();
    let mut shapes = serde_json::Map::new();
    let mut edges = 0;
    for &key in &room.refs {
        let Some(reference) = source.winner(key) else {
            continue;
        };
        if &reference.record.header.sig != b"REFR" {
            continue;
        }
        let data = reference.record.decoded_data(&reference.file.bytes)?;
        let Some(view) = RefrView::decode(&data)? else {
            continue;
        };
        let base_id = source.resolve(reference.module, view.base);
        if !enabled_placement(source, key, reference, view.enable_parent) {
            continue;
        }
        let Some(base) = source.winner(base_id) else {
            continue;
        };
        if base.record.header.flags & REFR_DELETED != 0 {
            continue;
        }
        let data = base.record.decoded_data(&base.file.bytes)?;
        let Some(model) = model_path(&base.record.header.sig, &data)? else {
            continue;
        };
        let path = sds_vfs::normalize(&format!("meshes/{}", model.trim_start_matches('\\')));
        if !shapes.contains_key(&path) {
            let bytes = match vfs.read(&path) {
                Ok(data) => data,
                Err(err) => {
                    eprintln!("Missing {path}: {err}");
                    continue;
                }
            };
            let nif = aether_nif::NifFile::parse(&bytes).map_err(|e| format!("{path}: {e:?}"))?;
            let lines: Vec<_> = draw::collision_shapes(&nif)
                .into_iter()
                .flat_map(|s| s.lines)
                .collect();
            edges += lines.len();
            shapes.insert(path.clone(), json!(lines));
        }
        props.push(json!({
            "reference": format!("{:06X}", key.object_id),
            "model": path, "position": view.position,
            "rotation": refr_rows(view.rotation), "scale": view.scale
        }));
    }
    if props.is_empty() {
        return Err("No visible models in this cell".into());
    }
    let mut out = BufWriter::new(std::fs::File::create_new(output)?);
    serde_json::to_writer(&mut out, &json!({"props":props, "collisions":shapes}))?;
    std::io::Write::flush(&mut out)?;
    println!(
        "{}: {} references, {} models, {} collision edges",
        room.edid,
        props.len(),
        shapes.len(),
        edges
    );
    Ok(())
}
