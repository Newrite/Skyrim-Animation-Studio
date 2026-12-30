//! Offline player preview. This is separate from the preprocessed NPC path.
//! Resolve preset forms through the loaded plugins, including HDPT extra parts.
use crate::character::{Character, Piece, Tint};
use aether_core::face_tri::FaceTri;
use sds_records::{u32_at, zstr, Db, FormKey, Rec};
use sds_vfs::{normalize, Vfs};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

const FGM: &str = "meshes/actors/character/facegenmorphs/";
type Weights = BTreeMap<String, f32>;

use aether_core::face_tint::{rgb, skin};
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn path(root: &str, s: &str) -> String {
    let p = normalize(s.trim());
    if p.is_empty() || p.starts_with(root) {
        p
    } else {
        format!("{root}{p}")
    }
}
fn form(db: &Db, v: &Value) -> Option<FormKey> {
    let (name, id) = if let (Some(m), Some(i)) = (v["mod"].as_str(), v["id"].as_u64()) {
        (m, u32::try_from(i).ok()?)
    } else {
        let (m, i) = v
            .as_str()
            .or_else(|| v["formIdentifier"].as_str())?
            .rsplit_once('|')?;
        (m, u32::from_str_radix(i, 16).ok()?)
    };
    let module = db
        .plugins
        .iter()
        .position(|p| p.name.eq_ignore_ascii_case(name))? as u16;
    Some(FormKey { module, id })
}
fn num(d: &[u8]) -> u32 {
    u32_at(d, 0).unwrap_or_default()
}
struct Part {
    index: usize,
    kind: u32,
    tri: String,
    chargen: String,
    tx: [String; 8],
}
fn textures(r: &Rec) -> [String; 8] {
    std::array::from_fn(|i| {
        r.first(&[b'T', b'X', b'0', b'0' + i as u8])
            .map(|v| path("textures/", &zstr(v)))
            .unwrap_or_default()
    })
}
pub struct Player {
    body_morphs: crate::body_morph::BodyMorphs,
    pub weight: f32,
    pub skin: [f32; 3],
    hair: Option<[f32; 3]>,
    masks: String,
    overlay: [String; 2],
    parts: Vec<Part>,
    sliders: Weights,
    extensions: HashMap<String, Vec<String>>,
    notes: Vec<String>,
}

impl Player {
    pub fn load(
        vfs: &Vfs,
        db: &Db,
        file: &str,
        female: bool,
        pieces: &mut Vec<Piece>,
    ) -> Result<Self, String> {
        let file = path("skse/plugins/chargen/presets/", file);
        if !file.ends_with(".jslot") || file.contains(':') || file.split('/').any(|p| p == "..") {
            return Err("Expected a VFS .jslot preset".into());
        }
        let bytes = vfs.read(&file).map_err(|e| format!("{file} — {e}"))?;
        let root: Value =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|e| e.to_string())?;
        let actor = &root["actor"];
        let mut notes = vec![format!(
            "Preset {file} — {}",
            vfs.origin(&file).unwrap_or_default()
        )];
        let head_tx =
            form(db, &actor["headTextureForm"]).or_else(|| form(db, &actor["headTexture"]));
        let mut todo = Vec::new();
        for p in array(&root["headParts"]) {
            todo.push(
                form(db, p).ok_or_else(|| format!("Unresolved HDPT {}", p["formIdentifier"]))?,
            );
        }
        let mut parts = Vec::new();
        let mut visited = HashSet::new();
        while let Some(k) = todo.pop() {
            if !visited.insert(k) {
                continue;
            }
            let r = db
                .get(k)
                .filter(|r| &r.sig == b"HDPT")
                .ok_or_else(|| format!("Missing HDPT {}|{:06x}", db.plugin_name(k), k.id))?;
            let kind = r.first(b"PNAM").map(num).unwrap_or_default();
            let mut slot = 0;
            let (mut tri, mut chargen) = (String::new(), String::new());
            for (s, d) in r.subs() {
                match s {
                    b"HNAM" => {
                        if let Some(extra) = db.link(r, num(d)) {
                            todo.push(extra)
                        }
                    }
                    b"NAM0" => slot = num(d),
                    b"NAM1" if slot == 1 => tri = path("meshes/", &zstr(d)),
                    b"NAM1" if slot == 2 => chargen = path("meshes/", &zstr(d)),
                    _ => {}
                }
            }
            let model = path("meshes/", &r.first(b"MODL").map(zstr).unwrap_or_default());
            if model.is_empty() {
                continue;
            }
            let tx = (if kind == 1 { head_tx } else { None })
                .or_else(|| r.first(b"TNAM").and_then(|d| db.link(r, num(d))))
                .and_then(|id| db.get(id))
                .filter(|r| &r.sig == b"TXST")
                .map(textures)
                .unwrap_or_default();
            parts.push(Part {
                index: pieces.len(),
                kind,
                tri,
                chargen,
                tx,
            });
            pieces.push(Piece {
                label: r.edid(),
                path: model,
                texture_sets: Vec::new(),
                attach: None,
                hide_shapes: vec![],
                scabbard: None,
                visible: true,
            });
        }
        if !parts.iter().any(|p| p.kind == 1) {
            return Err("Preset has no playable face HDPT".into());
        }
        let mut masks = String::new();
        let mut tone = [0.5; 3];
        let mut tints = array(&root["tintInfo"]).iter().collect::<Vec<_>>();
        tints.sort_by_key(|t| t["index"].as_u64());
        for t in tints {
            let col = t["color"].as_u64().unwrap_or_default() as u32;
            if t["index"] == 0 {
                tone = skin(col)
            }
            let file = path("textures/", t["texture"].as_str().unwrap_or_default());
            if (col >> 24) > 0 && !file.is_empty() {
                if vfs.exists(&file) {
                    masks.push_str(&format!("#mask={col},{file}"))
                } else {
                    notes.push(format!("Missing tint {file}"))
                }
            }
        }
        let mut overlay = [String::new(), String::new()];
        for o in array(&root["overrides"]) {
            let slot = match o["node"].as_str().unwrap_or_default().split(' ').next() {
                Some("Face") => 0,
                Some("Body") => 1,
                _ => continue,
            };
            let get = |key: i32| {
                array(&o["values"])
                    .iter()
                    .find(|p| p["key"] == key)
                    .map(|p| &p["data"])
            };
            if let Some(p) = get(9).and_then(Value::as_str) {
                let tex = path("textures/", p);
                if !tex.ends_with(".dds") {
                    continue;
                }
                let color = get(7).and_then(Value::as_u64).unwrap_or(0xffffff) as u32 & 0xffffff;
                let opacity = get(8).and_then(Value::as_f64).unwrap_or(1.).clamp(0., 1.);
                let argb = color | (((opacity * 255.).round() as u32) << 24);
                if vfs.exists(&tex) {
                    overlay[slot].push_str(&format!("#overlay={argb},{tex}"))
                } else {
                    notes.push(format!("Missing overlay {tex}"))
                }
            }
        }
        let mut sliders = Weights::new();
        let mut extensions: HashMap<String, Vec<String>> = HashMap::new();
        let mut files = vfs.paths(|k| {
            k.starts_with(FGM)
                && k.ends_with(".ini")
                && (k.contains("/sliders/") || k.ends_with("/morphs.ini"))
        });
        files.sort();
        let mut defs = HashMap::new();
        for ini in files {
            let Ok(bytes) = vfs.read(&ini) else { continue };
            let mut enabled = true;
            for l in String::from_utf8_lossy(&bytes).lines() {
                let l = l.split('#').next().unwrap().trim();
                if l.starts_with('[') {
                    enabled = l.eq_ignore_ascii_case(if female { "[female]" } else { "[male]" });
                    continue;
                }
                let Some((key, value)) = l.split_once('=') else {
                    continue;
                };
                let args: Vec<_> = value.split(',').map(str::trim).collect();
                if key.trim().eq_ignore_ascii_case("extension") && args.len() >= 2 {
                    let dst = extensions.entry(path("meshes/", args[0])).or_default();
                    for f in &args[1..] {
                        if !f.is_empty() {
                            let p = normalize(&format!("{FGM}morphs/{f}"));
                            if !dst.contains(&p) {
                                dst.push(p)
                            }
                        }
                    }
                } else if enabled && args.len() >= 4 && args[1].eq_ignore_ascii_case("slider") {
                    defs.entry(key.trim().to_lowercase())
                        .or_insert((args[2].to_lowercase(), args[3].to_lowercase()));
                }
            }
        }
        for item in array(&root["morphs"]["custom"]) {
            let name = item["name"].as_str().unwrap_or_default().to_lowercase();
            let v = item["value"].as_f64().unwrap_or_default() as f32;
            if !v.is_finite() || v == 0. {
                continue;
            }
            if let Some((lo, hi)) = defs.get(&name) {
                *sliders
                    .entry(if v < 0. { lo } else { hi }.clone())
                    .or_default() += v.abs();
            } else {
                notes.push(format!("Unknown slider {name}"))
            }
        }
        let vanilla = [
            ("NoseShort", "NoseLong"),
            ("NoseDown", "NoseUp"),
            ("JawUp", "JawDown"),
            ("JawNarrow", "JawWide"),
            ("JawBack", "JawForward"),
            ("CheeksDown", "CheeksUp"),
            ("CheeksIn", "CheeksOut"),
            ("EyesMoveDown", "EyesMoveUp"),
            ("EyesMoveIn", "EyesMoveOut"),
            ("BrowDown", "BrowUp"),
            ("BrowIn", "BrowOut"),
            ("BrowBack", "BrowForward"),
            ("LipMoveDown", "LipMoveUp"),
            ("LipMoveIn", "LipMoveOut"),
            ("ChinThin", "ChinWide"),
            ("ChinMoveUp", "ChinMoveDown"),
            ("Overbite", "Underbite"),
            ("EyesBack", "EyesForward"),
        ];
        for (val, (lo, hi)) in array(&root["morphs"]["default"]["morphs"])
            .iter()
            .zip(vanilla)
        {
            let v = val.as_f64().unwrap_or_default() as f32;
            if v != 0. && v.is_finite() {
                sliders.insert(if v < 0. { lo } else { hi }.to_lowercase(), v.abs());
            }
        }
        for key in ["sculpt", "transforms"] {
            if !array(&root[key]).is_empty() {
                notes.push(format!("Preset {key} not applied"))
            }
        }
        let body_morphs = crate::body_morph::BodyMorphs::parse(&root["bodyMorphs"])?;
        // PresetInterface::ApplyPreset writes twice the normalized RGB to HairTint.
        let hair = actor["hairColor"]
            .as_u64()
            .map(|n| rgb(n as u32).map(|v| 2. * v));
        Ok(Self {
            body_morphs,
            parts,
            skin: tone,
            hair,
            weight: actor["weight"].as_f64().unwrap_or(100.).clamp(0., 100.) as f32,
            masks,
            overlay,
            sliders,
            extensions,
            notes,
        })
    }
    pub fn apply(mut self, c: &mut Character, vfs: &Vfs, weight: f32) -> Result<(), String> {
        self.body_morphs.apply(c, vfs)?;
        let mut all = HashSet::new();
        let mut neck = 0;
        for part in &self.parts {
            let mut meshes = c
                .meshes
                .iter_mut()
                .filter(|m| m.piece == part.index)
                .peekable();
            if meshes.peek().is_none() {
                if part.kind == 1 || !vfs.exists(&c.pieces[part.index].path) {
                    return Err(format!("Missing head part {}", c.pieces[part.index].path));
                }
                self.notes.push(format!(
                    "Non-rendered head part {}",
                    c.pieces[part.index].path
                ));
                continue;
            }
            for m in meshes {
                if !part.tx[0].is_empty() {
                    m.base_texture = part.tx[0].clone()
                }
                let mat = &mut Arc::make_mut(&mut m.surface).lighting;
                if !part.tx[1].is_empty() {
                    mat.normal_texture = part.tx[1].clone()
                }
                if mat.msn && !part.tx[7].is_empty() {
                    mat.specular_texture = part.tx[7].clone()
                }
                if part.kind == 1 {
                    m.tint = Tint::Face;
                }
                if let Some(h) = self.hair {
                    if matches!(m.tint, Tint::Hair(_)) || part.kind == 6 {
                        m.tint = Tint::Hair(h);
                    }
                }
                let mut applied = HashSet::new();
                let mut deltas = vec![[0.; 3]; m.raw.len()];
                let files = std::iter::once(&part.tri)
                    .chain(std::iter::once(&part.chargen))
                    .chain(self.extensions.get(&part.chargen).into_iter().flatten());
                for file in files.filter(|s| !s.is_empty()) {
                    let Ok(bytes) = vfs.read(file) else {
                        self.notes.push(format!("Missing TRI {file}"));
                        continue;
                    };
                    let tri = match FaceTri::read(&bytes) {
                        Ok(t) if t.vertices == m.raw.len() => t,
                        Ok(t) => {
                            self.notes.push(format!(
                                "TRI vertex mismatch {file} — {} vs {}",
                                t.vertices,
                                m.raw.len()
                            ));
                            continue;
                        }
                        Err(e) => {
                            self.notes.push(format!("{file} — {e}"));
                            continue;
                        }
                    };
                    for (n, delta) in tri.morphs {
                        let name = n.to_lowercase();
                        let is_neck = name == "skinnymorph";
                        let amount = if is_neck {
                            1. - weight / 100.
                        } else if let Some(v) = self.sliders.get(&name) {
                            *v
                        } else {
                            continue;
                        };
                        if !applied.insert(name.clone()) {
                            continue;
                        }
                        if !is_neck {
                            all.insert(name);
                        }
                        for (v, d) in deltas.iter_mut().zip(delta.offsets(amount)) {
                            if is_neck && d != [0.; 3] {
                                neck += 1;
                            }
                            for i in 0..3 {
                                v[i] += d[i];
                            }
                        }
                    }
                }
                for (raw, d) in m.raw.iter_mut().zip(deltas) {
                    for i in 0..3 {
                        raw.0[i] += d[i];
                    }
                }
                self.notes.push(format!(
                    "HDPT {} · {} vertices · {} morphs",
                    m.shape,
                    m.raw.len(),
                    applied.len()
                ));
            }
        }
        self.notes.push(format!("Player weight {weight} · SkinnyMorph {neck} affected vertices · {}/{} sliders · {} masks",all.len(),self.sliders.len(),self.masks.matches("#mask=").count()));
        for name in self.sliders.keys().filter(|s| !all.contains(*s)) {
            self.notes.push(format!("Unmatched morph {name}"))
        }
        c.apply_tints(Some(self.skin));
        for m in &mut c.meshes {
            if self.parts.iter().any(|p| p.index == m.piece && p.kind == 1) {
                if !self.masks.is_empty() {
                    m.texture = format!("{}{}", m.base_texture, self.masks);
                }
                m.texture.push_str(&self.overlay[0]);
            } else if matches!(m.tint, Tint::Skin(_))
                && m.base_texture.to_lowercase().contains("body")
            {
                m.texture.push_str(&self.overlay[1]);
            }
        }
        for note in self.notes {
            if std::env::var_os("SDS_SHAPES").is_some() {
                eprintln!("PLAYER {note}")
            }
            c.notes.push(note);
        }
        Ok(())
    }
}

/// Compare the lowest open head boundary against the posed body vertices.
/// Weld exact duplicate UV splits first. Positions remain untouched.
pub fn neck_report(app: &crate::app::StudioApp) -> Option<String> {
    let c = app.character.as_ref()?;
    // Mouth geometry can use the same FaceGen shader. Prefer the
    // anatomical head over the oral cavity, even when it loads last.
    let head = c
        .meshes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.tint == Tint::Face && !m.raw.is_empty())
        .max_by_key(|(_, m)| (m.shape.to_lowercase().contains("head"), m.raw.len()))?
        .0;
    let body = c.meshes.iter().position(|m| {
        matches!(m.tint, Tint::Skin(_))
            && m.base_texture.to_lowercase().contains("body")
            && !m.raw.is_empty()
    })?;
    let mesh = &c.meshes[head];
    let mut welded = HashMap::new();
    let ids: Vec<usize> = mesh
        .raw
        .iter()
        .enumerate()
        .map(|(i, r)| *welded.entry(r.0.map(f32::to_bits)).or_insert(i))
        .collect();
    let mut counts = HashMap::new();
    for tri in mesh.indices.chunks_exact(3) {
        for j in 0..3 {
            let a = *ids.get(tri[j] as usize)?;
            let b = *ids.get(tri[(j + 1) % 3] as usize)?;
            *counts.entry((a.min(b), a.max(b))).or_insert(0_u32) += 1;
        }
    }
    let low = mesh
        .raw
        .iter()
        .map(|r| r.0[2])
        .fold(f32::INFINITY, f32::min);
    let seam: HashSet<_> = counts
        .into_iter()
        .filter(|(_, count)| *count == 1)
        .flat_map(|((a, b), _)| [a, b])
        .filter(|&i| mesh.raw[i].0[2] < low + 5.)
        .collect();
    let frame =
        crate::paired::skin_all(app, app.play.time, &aether_core::mesh::Transform::IDENTITY);
    let get = |id: usize| {
        frame
            .iter()
            .find(|m| m.id == app.character_gen * 10000 + id as u64)
    };
    let (a, b) = (get(head)?, get(body)?);
    let mut distances = Vec::new();
    for i in seam {
        let p = a.verts.get(i)?.pos;
        let d = b
            .verts
            .iter()
            .map(|v| (0..3).map(|j| (p[j] - v.pos[j]).powi(2)).sum::<f32>())
            .fold(f32::INFINITY, f32::min);
        distances.push(d.sqrt());
    }
    distances.sort_by(f32::total_cmp);
    Some(format!(
        "{} samples · median {:.5} · max {:.5} units",
        distances.len(),
        distances.get(distances.len() / 2)?,
        distances.last()?
    ))
}
