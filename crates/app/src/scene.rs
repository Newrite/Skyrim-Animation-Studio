//! Independent, synchronized clips over a read-only snapshot of a game interior.
use crate::{
    app::{build_npc, game_language, NpcChoice},
    character::{load_texture, to_transform, Character},
    fx::{self, FxAsset, FxPlayer},
    paired::{skin_character, Skinned},
    render::{look_at, mat_mul, perspective, Frame, Gpu, LineVertex, MeshVertex},
};
use aether_core::mesh::{BlendMode, Transform};
use sds_hkx::anim::{animation_from_map, local_pose, model_pose, Animation};
use sds_records::{Db, FormKey};
use sds_vfs::{Progress, Source, Vfs};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    instance: PathBuf,
    profile: String,
    interior: PathBuf,
    fps: f32,
    cameras: Vec<Camera>,
    actors: Vec<Role>,
    #[serde(default)]
    collision_refs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Camera {
    name: String,
    eye: [f32; 3],
    target: [f32; 3],
    horizontal_fov: f32,
    near: f32,
}

impl Camera {
    fn effects(&self) -> fx::Camera {
        let [x, y, z] = std::array::from_fn(|i| self.target[i] - self.eye[i]);
        let horizontal = x.hypot(y);
        let distance = horizontal.hypot(z);
        let right = [y / horizontal, -x / horizontal, 0.];
        let up = [
            right[1] * z / distance,
            -right[0] * z / distance,
            horizontal / distance,
        ];
        fx::Camera {
            eye: self.eye,
            right,
            up,
        }
    }

    fn matrix(&self) -> [f32; 16] {
        let fov = 2.0 * ((self.horizontal_fov.to_radians() / 2.0).tan() / ASPECT).atan();
        mat_mul(
            &perspective(fov, ASPECT, self.near, 50000.0),
            &look_at(self.eye, self.target, [0.0, 0.0, 1.0]),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    name: String,
    plugin: String,
    id: String,
    clip: String,
    position: [f32; 3],
    yaw: f32,
    scale: Option<f32>,
}

fn placement(position: [f32; 3], yaw: f32, scale: f32) -> Transform {
    // Skyrim yaw is clockwise from +Y when seen from above.
    let (s, c) = yaw.to_radians().sin_cos();
    Transform::from_av(position, [c, s, 0., -s, c, 0., 0., 0., 1.], scale)
}

fn clip_time(frame: f32, fps: f32, duration: f32) -> f32 {
    (frame / fps).min(duration)
}

struct Performer {
    character: Character,
    clip: Animation,
    position: [f32; 3],
    yaw: f32,
}

// Skyrim face and body shapes may omit vertex normals. The decoder then
// supplies the same placeholder for every vertex. Rebuild once in bind space,
// so the normal follows the same skinning transforms as the vertex.
fn restore_normals(mesh: &mut crate::character::SkinMesh) {
    let Some(first) = mesh.raw.first() else {
        return;
    };
    if mesh.raw.iter().any(|v| v.1 != first.1) {
        return;
    }
    let mut normals = vec![[0.0; 3]; mesh.raw.len()];
    for tri in mesh.indices.chunks_exact(3) {
        let ids = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if ids.iter().any(|&i| i >= mesh.raw.len()) {
            continue;
        }
        let [a, b, c] = ids.map(|i| mesh.raw[i].0);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        for i in ids {
            for (dst, value) in normals[i].iter_mut().zip(n) {
                *dst += value;
            }
        }
    }
    for (vertex, n) in mesh.raw.iter_mut().zip(normals) {
        let length = n[0].hypot(n[1]).hypot(n[2]);
        if length > 0.0 {
            vertex.1 = n.map(|x| x / length);
        }
    }
}

impl Performer {
    fn load(vfs: &Vfs, db: &Db, role: &Role) -> Result<Self, String> {
        let module = db
            .plugins
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&role.plugin))
            .ok_or_else(|| format!("Missing plugin: {}", role.plugin))?;
        let id =
            u32::from_str_radix(role.id.trim_start_matches("0x"), 16).map_err(|e| e.to_string())?;
        let key = FormKey {
            module: module as u16,
            id,
        };
        let look = db
            .npc_look(key)
            .ok_or_else(|| format!("Missing NPC: {}", db.label(key)))?;
        let choice = NpcChoice {
            look,
            weapon: None,
            left: None,
        };
        let mut character = build_npc(vfs, db, &choice)?;
        for mesh in &mut character.meshes {
            restore_normals(mesh);
        }
        if let Some(scale) = role.scale {
            character.scale = scale;
        }
        if character.meshes.is_empty() || character.scale <= 0.0 {
            return Err(format!("Invalid or empty character: {}", role.name));
        }
        let bytes = vfs
            .read(&role.clip)
            .map_err(|e| format!("{}: {e}", role.clip))?;
        let map = sds_hkx::parse(&bytes).map_err(|e| format!("{}: {e:?}", role.clip))?;
        let clip = animation_from_map(&map).map_err(|e| format!("{}: {e:?}", role.clip))?;
        if !clip.duration.is_finite()
            || clip.duration <= 0.0
            || clip.tracks == 0
            || !clip.paired().is_empty()
        {
            return Err(format!(
                "Expected one positive-duration single-actor clip for {}",
                role.name
            ));
        }
        eprintln!(
            "{}: {} meshes, scale {}, {}s, {} tracks",
            role.name,
            character.meshes.len(),
            character.scale,
            clip.duration,
            clip.tracks
        );
        for note in &character.notes {
            eprintln!("{}: {note}", role.name);
        }
        Ok(Self {
            character,
            clip,
            position: role.position,
            yaw: role.yaw,
        })
    }

    fn pose(&self, frame: f32, fps: f32, first_id: u64, out: &mut Vec<Skinned>) {
        let c = &self.character;
        let local = local_pose(
            &c.skeleton,
            &self.clip,
            clip_time(frame, fps, self.clip.duration),
        );
        let model: Vec<_> = model_pose(&c.skeleton, &local)
            .iter()
            .map(to_transform)
            .collect();
        let root = placement(self.position, self.yaw, c.scale);
        skin_character(c, &model, &root, first_id, false, out);
    }
}

type Edge = ([f32; 3], [f32; 3]);

#[derive(Deserialize)]
struct Interior {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    ambient: Option<Ambient>,
    #[serde(default)]
    lights: Vec<Light>,
    #[serde(alias = "models")]
    props: Vec<Prop>,
    #[serde(default)]
    collisions: HashMap<String, Vec<Edge>>,
}

#[derive(Deserialize)]
struct Prop {
    #[serde(default)]
    texture_sets: Vec<StageTextureSet>,
    #[serde(default)]
    reference: String,
    #[serde(alias = "path")]
    model: String,
    position: [f32; 3],
    rotation: [f32; 9],
    scale: f32,
}

/// Aether resolves TXST and its optional CS record configuration per
/// placement. Paths here are relative to the game's Textures directory.
#[derive(Deserialize)]
struct StageTextureSet {
    index: usize,
    name: String,
    slots: [String; 8],
    roughness_scale: f32,
    specular_level: f32,
    displacement_scale: f32,
}

impl StageTextureSet {
    fn apply(&self, texture: &mut String, lit: &mut aether_core::mesh::LightingMaterial) {
        if !lit.pbr {
            return;
        }
        let path = |slot: usize| {
            let name = aether_core::assets::normalize(&self.slots[slot]);
            if name.is_empty() || name.starts_with("textures/") {
                name
            } else {
                format!("textures/{name}")
            }
        };
        *texture = path(0);
        lit.normal_texture = path(1);
        lit.glow_texture = path(2);
        lit.env_mask_texture = path(5);
        lit.specular_strength = self.roughness_scale;
        lit.glossiness = self.specular_level;
        lit.lighting_effect2 = self.displacement_scale;
    }
}

#[derive(Deserialize)]
struct Ambient {
    #[serde(default)]
    fog_near: [f32; 4],
    #[serde(default)]
    fog_far: [f32; 4],
    #[serde(default)]
    fog_params: [f32; 4],
    #[serde(default)]
    image_tint: [f32; 4],
    #[serde(default)]
    image_adjust: [f32; 4],
    #[serde(default)]
    image_hdr: [f32; 4],
    cube: [[f32; 3]; 6],
    axes: [f32; 9],
    key: [f32; 3],
    color: [f32; 3],
}

#[derive(Deserialize)]
struct Bounds {
    center: [f32; 3],
    axes: [f32; 9],
    half_extents: [f32; 3],
}

#[derive(Deserialize)]
struct Light {
    #[serde(default)]
    rooms: Vec<Bounds>,
    position: [f32; 3],
    radius: f32,
    color: [f32; 3],
}

pub struct RoomLighting {
    pub ambient: [f32; 20],
    pub optics: [f32; 24],
    pub lights: Vec<aether_render::render::batch::GpuLight>,
}

pub struct Room {
    pub path: PathBuf,
    pub geometry: Vec<Skinned>,
    pub lighting: Option<RoomLighting>,
    lines: Vec<LineVertex>,
    effects: Vec<StageInstance>,
}

/// The immutable NIF is shared by all placements. Only animated effect
/// surfaces and billboards need a per-frame update in the stage geometry.
struct StageInstance {
    asset: std::sync::Arc<FxAsset>,
    placement: Transform,
    animated: Vec<(usize, usize, bool)>,
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

impl Room {
    pub fn load(vfs: &Vfs, path: &Path, selected: &[String]) -> Result<Self, String> {
        let data: Interior = read_json(path)?;
        let mut geometry = Vec::new();
        let mut lines = Vec::new();
        let mut models = HashMap::new();
        let mut effects = Vec::new();
        let lighting = data.ambient.map(|a| {
            use aether_core::illumination::{ambient_cube, light_color};
            use aether_render::render::batch::{GpuLight, LightBounds};
            let lights = data
                .lights
                .into_iter()
                .map(|l| GpuLight {
                    rooms: l
                        .rooms
                        .iter()
                        .map(|r| LightBounds::new(r.center, r.axes, r.half_extents))
                        .collect(),
                    position: l.position,
                    radius: l.radius,
                    color: if data.version >= 2 {
                        l.color
                    } else {
                        light_color(l.color, 1.)
                    },
                })
                .collect();
            let fade = if data.version >= 2 {
                a.fog_params[3]
            } else {
                1.
            };
            let ambient = aether_core::preview::stage_ambient(
                ambient_cube(a.cube, 1.),
                a.axes,
                a.key,
                light_color(a.color, fade),
            );
            let mut optics = [0.; 24];
            for (dst, src) in optics.chunks_exact_mut(4).zip([
                a.fog_near,
                a.fog_far,
                a.fog_params,
                a.image_tint,
                a.image_adjust,
                a.image_hdr,
            ]) {
                dst.copy_from_slice(&src);
            }
            RoomLighting {
                ambient,
                optics,
                lights,
            }
        });
        for mut prop in data.props {
            if lighting.is_some() {
                if prop.position.iter().map(|x| x * x).sum::<f32>() > 6000. * 6000. {
                    continue;
                }
                let p = sds_vfs::normalize(&prop.model);
                prop.model = if p.starts_with("meshes/") {
                    p
                } else {
                    format!("meshes/{p}")
                };
            }
            let at = Transform::from_av(prop.position, prop.rotation, prop.scale);
            if selected
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&prop.reference))
            {
                if let Some(edges) = data.collisions.get(&prop.model) {
                    for &(a, b) in edges {
                        for p in [a, b] {
                            lines.push(LineVertex {
                                pos: at.transform_point(p),
                                color: [0.02, 0.94, 0.77, 0.9],
                            });
                        }
                    }
                }
            }
            let model = models
                .entry(prop.model.clone())
                .or_insert_with(|| fx::stage_asset(vfs, &prop.model).map(std::sync::Arc::new));
            if lighting.is_some() && model.is_err() {
                eprintln!("STAGE skipped {} {:?}", prop.model, model.as_ref().err());
                continue;
            }
            let asset = model.as_ref().map_err(|e| format!("{}: {e}", prop.model))?;
            let scene = &asset.scene;
            let mut animated = Vec::new();
            let billboards = scene.has_billboards();
            for (index, mesh) in scene.meshes.iter().enumerate() {
                if mesh.hidden
                    || mesh.marker
                    || mesh
                        .name
                        .to_ascii_lowercase()
                        .starts_with("markercocheading")
                    || mesh.no_material
                    || mesh.refraction
                    || mesh.indices.is_empty()
                    || scene.hk_rest_hidden.contains(&mesh.name)
                {
                    continue;
                }
                let mut selected;
                let mesh = if let Some(set) = prop
                    .texture_sets
                    .iter()
                    .find(|set| set.index == index && set.name == mesh.name)
                {
                    selected = mesh.clone();
                    set.apply(&mut selected.texture, &mut selected.lighting);
                    &selected
                } else {
                    mesh
                };
                let world = at.compose(&Transform::from_column_major(&mesh.world));
                let billboard = billboards
                    && scene
                        .mesh_ancestors(index)
                        .iter()
                        .any(|&i| scene.nodes[i].billboard.is_some());
                if billboard
                    || (mesh.effect
                        && (!asset.clips.is_empty()
                            || !mesh.shader_anims.is_empty()
                            || !mesh.shader_color_anims.is_empty()))
                {
                    animated.push((geometry.len(), index, billboard));
                }
                let verts = mesh
                    .vertices
                    .iter()
                    .map(|v| MeshVertex {
                        pos: world.transform_point(v.position),
                        normal: world.rotate(v.normal),
                        uv: v.uv,
                        color: v.color,
                        rotation: world.rot,
                    })
                    .collect();
                geometry.push(Skinned {
                    surface: std::sync::Arc::new(mesh.into()),
                    id: geometry.len() as u64,
                    verts,
                    indices: mesh.indices.clone(),
                    texture: mesh.texture.clone(),
                    alpha_test: mesh.alpha_test.unwrap_or(0.0),
                    double_sided: mesh.double_sided,
                    blend: matches!(mesh.blend, BlendMode::Alpha | BlendMode::Additive),
                    skin: false,
                });
            }
            if !animated.is_empty() || !asset.systems.is_empty() || !asset.attachments.is_empty() {
                effects.push(StageInstance {
                    asset: asset.clone(),
                    placement: at,
                    animated,
                });
            }
        }
        if geometry.is_empty() {
            return Err("No room geometry".into());
        }
        eprintln!(
            "{} room meshes, {} collision segments",
            geometry.len(),
            lines.len() / 2
        );
        Ok(Self {
            geometry,
            lines,
            path: path.to_owned(),
            lighting,
            effects,
        })
    }

    pub(crate) fn update_effects(&mut self, time: f32, camera: &fx::Camera) {
        for instance in &self.effects {
            let asset = &instance.asset;
            let scene = &asset.scene;
            let clip = FxPlayer::clip_at(&asset.clips, time);
            let inv = instance.placement.inverse();
            let overrides = scene.billboard_overrides(
                inv.transform_point(camera.eye),
                inv.rotate(camera.right),
                inv.rotate(camera.up),
            );
            for &(id, index, billboard) in &instance.animated {
                let src = &scene.meshes[index];
                let draw = &mut self.geometry[id];
                if src.effect {
                    fx::stage_material(
                        src,
                        std::sync::Arc::make_mut(&mut draw.surface),
                        clip,
                        time,
                    );
                }
                if billboard {
                    let Some(node) = src.node else { continue };
                    let local = scene.node_world(node, &overrides).compose(&src.local);
                    let world = instance.placement.compose(&local);
                    for (dst, vertex) in draw.verts.iter_mut().zip(src.vertices.iter()) {
                        dst.pos = world.transform_point(vertex.position);
                        dst.normal = world.rotate(vertex.normal);
                        dst.rotation = world.rot;
                    }
                }
            }
        }
    }

    pub(crate) fn draw_particles(
        &self,
        vfs: &Vfs,
        player: &mut FxPlayer,
        time: f32,
        camera: &fx::Camera,
        out: &mut Vec<crate::render::FxBatch>,
    ) {
        for (i, instance) in self.effects.iter().enumerate() {
            if instance.asset.systems.is_empty() && instance.asset.attachments.is_empty() {
                continue;
            }
            let key = format!("room:{}:{i}", self.path.display());
            player.draw_full(
                vfs,
                &key,
                &instance.asset,
                &|_| instance.placement,
                time,
                camera,
                None,
                out,
            );
        }
    }
}

const SIZE: (u32, u32) = (1280, 720);
const ASPECT: f32 = SIZE.0 as f32 / SIZE.1 as f32;

struct Preview {
    spec: Scene,
    vfs: Vfs,
    actors: Vec<Performer>,
    room: Room,
    effects: FxPlayer,
    last: u32,
    camera: usize,
    collision: bool,
    clay: bool,
    frame: f32,
    playing: bool,
}

impl Preview {
    fn load(path: &Path) -> Result<Self, String> {
        let spec: Scene = read_json(path)?;
        if spec.actors.is_empty()
            || spec.cameras.is_empty()
            || !(spec.fps > 0.0 && spec.fps.is_finite())
        {
            return Err("A scene needs actors, cameras and positive fps".into());
        }
        for c in &spec.cameras {
            if !(c.horizontal_fov > 0.0
                && c.horizontal_fov < 180.0
                && c.near > 0.0
                && c.near < 50000.0)
                || c.eye[..2] == c.target[..2]
            {
                return Err(format!("Invalid camera: {}", c.name));
            }
        }
        let folder = path.parent().unwrap_or(Path::new("."));
        let src = Source::Mo2 {
            instance: folder.join(&spec.instance),
            profile: spec.profile.clone(),
        };
        let vfs = Vfs::build(&src, &Progress::default()).map_err(|e| e.to_string())?;
        let db = Db::build(&vfs, &game_language(vfs.profile_dir.as_deref()));
        let actors = spec
            .actors
            .iter()
            .map(|role| Performer::load(&vfs, &db, role))
            .collect::<Result<Vec<_>, _>>()?;
        let duration = actors.iter().map(|p| p.clip.duration).fold(0.0, f32::max);
        let last = (duration * spec.fps).ceil() as u32;
        let room = Room::load(&vfs, &folder.join(&spec.interior), &spec.collision_refs)?;
        let mut effects = FxPlayer::default();
        effects.addons = Some(std::sync::Arc::new(db.addon_models()));
        Ok(Self {
            spec,
            vfs,
            actors,
            room,
            effects,
            last,
            camera: 0,
            collision: false,
            clay: false,
            frame: 0.0,
            playing: false,
        })
    }

    fn with_frame<T>(&mut self, render: impl FnOnce(&Frame, &Vfs) -> T) -> T {
        let cam = self.spec.cameras[self.camera].effects();
        let time = self.frame / self.spec.fps;
        let mut fx = Vec::new();
        self.room.update_effects(time, &cam);
        self.effects.begin_frame();
        self.room
            .draw_particles(&self.vfs, &mut self.effects, time, &cam, &mut fx);
        self.effects.end_frame();
        let mut actors = Vec::new();
        let mut id = self.room.geometry.len() as u64;
        for actor in &self.actors {
            actor.pose(self.frame, self.spec.fps, id, &mut actors);
            id += actor.character.meshes.len() as u64;
        }
        let camera = &self.spec.cameras[self.camera];
        let frame = Frame {
            vfs: Some(&self.vfs),
            focus_distance: camera
                .eye
                .iter()
                .zip(camera.target)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
                .sqrt(),
            view_proj: self.spec.cameras[self.camera].matrix(),
            light: [-0.8, 0.4, 0.9],
            eye: self.spec.cameras[self.camera].eye,
            studio: Default::default(),
            room: self.room.lighting.as_ref(),
            meshes: self
                .room
                .geometry
                .iter()
                .chain(&actors)
                .map(|mesh| {
                    let mut draw = mesh.draw();
                    if self.clay {
                        draw.clay = true;
                        draw.tint = if mesh.id < self.room.geometry.len() as u64 {
                            [0.35, 0.38, 0.42, 1.0]
                        } else {
                            [0.62, 0.61, 0.59, 1.0]
                        };
                    }
                    draw
                })
                .collect(),
            lines: Vec::new(),
            overlay: if self.collision {
                self.room.lines.clone()
            } else {
                Vec::new()
            },
            fx,
            shells: Vec::new(),
            clear: [0.04, 0.04, 0.05],
            clear_alpha: 1.0,
            ambient: if self.clay { 0.12 } else { 0.64 },
        };
        render(&frame, &self.vfs)
    }

    fn export(&mut self, frames: &str, out: &Path) -> Result<(), String> {
        let frames = frame_numbers(frames, self.last)?;
        let instance = eframe::wgpu::Instance::default();
        let state = pollster::block_on(eframe::egui_wgpu::RenderState::create(
            &Default::default(),
            &instance,
            None,
            Default::default(),
        ))
        .map_err(|e| e.to_string())?;
        let mut gpu = Gpu::new(state);
        std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
        for index in frames {
            self.frame = index as f32;
            let file = out.join(format!("{index:04}.png"));
            let pixels =
                self.with_frame(|f, vfs| gpu.capture(SIZE, f, &mut |k| load_texture(vfs, k)));
            let png = aether_core::png::encode_rgba(SIZE.0, SIZE.1, &pixels)
                .ok_or("PNG encoding failed")?;
            std::fs::File::create_new(&file)
                .and_then(|mut f| f.write_all(&png))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
        Ok(())
    }
}

fn frame_numbers(input: &str, last: u32) -> Result<Vec<u32>, String> {
    let parse = |s: &str| {
        s.parse::<u32>()
            .ok()
            .filter(|x| *x <= last)
            .ok_or_else(|| format!("Frame '{s}' must be in 0..={last}"))
    };
    let mut frames = std::collections::BTreeSet::new();
    for span in input.split(',') {
        let (a, b) = span.split_once('-').unwrap_or((span, span));
        let (start, end) = (parse(a)?, parse(b)?);
        if start > end {
            return Err(format!("Reversed frame range: {span}"));
        }
        frames.extend(start..=end);
    }
    Ok(frames.into_iter().collect())
}

struct Viewer {
    preview: Preview,
    gpu: Gpu,
}

impl eframe::App for Viewer {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let p = &mut self.preview;
        let last = p.last as f32;
        if p.playing {
            p.frame = (p.frame + ui.input(|i| i.stable_dt) * p.spec.fps).min(last);
            p.playing = p.frame < last;
            ui.ctx().request_repaint();
        }
        ui.horizontal(|ui| {
            if ui
                .button(if p.playing { "Pause" } else { "Play" })
                .clicked()
            {
                if p.frame >= last {
                    p.frame = 0.0
                }
                p.playing = !p.playing;
            }
            if ui.button("−1").clicked() {
                p.playing = false;
                p.frame = (p.frame.round() - 1.0).max(0.0);
            }
            if ui.button("+1").clicked() {
                p.playing = false;
                p.frame = (p.frame.round() + 1.0).min(last);
            }
            ui.spacing_mut().slider_width = (ui.available_width() * 0.55).max(100.0);
            let mut cursor = p.frame.round();
            if ui
                .add(
                    egui::Slider::new(&mut cursor, 0.0..=last)
                        .integer()
                        .text("Frame"),
                )
                .changed()
            {
                p.playing = false;
                p.frame = cursor;
            }
            ui.label(format!("{:.3} s", p.frame / p.spec.fps));
            ui.checkbox(&mut p.collision, "Collision");
            if ui.checkbox(&mut p.clay, "Clay").changed() {
                self.gpu.clear_meshes();
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Camera");
            for (i, camera) in p.spec.cameras.iter().enumerate() {
                ui.selectable_value(&mut p.camera, i, &camera.name);
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (actor, role) in p.actors.iter_mut().zip(&p.spec.actors) {
                ui.strong(&role.name);
                for (axis, x) in ["X ", "Y ", "Z "].into_iter().zip(&mut actor.position) {
                    ui.add(
                        egui::DragValue::new(x)
                            .prefix(axis)
                            .speed(0.1)
                            .fixed_decimals(2),
                    );
                }
                ui.add(egui::DragValue::new(&mut actor.yaw).speed(0.1).suffix("°"));
                if ui.button("Reset").clicked() {
                    actor.position = role.position;
                    actor.yaw = role.yaw
                }
                ui.separator();
            }
        });
        let gpu = &mut self.gpu;
        let tex = p.with_frame(|f, vfs| gpu.render(SIZE, f, &mut |k| load_texture(vfs, k)));
        let width = ui
            .available_width()
            .min(ui.available_height() * ASPECT)
            .max(1.0);
        ui.vertical_centered(|ui| {
            ui.image((tex, egui::vec2(width, width / ASPECT)));
        });
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("Expected --scene <scene.json>")?;
    let mut camera = None;
    let mut collisions = false;
    let mut clay = false;
    let mut export = None;
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--camera" => camera = Some(rest.next().ok_or("Expected camera name")?),
            "--collision" => collisions = true,
            "--clay" => clay = true,
            "--frames" => {
                export = Some((
                    rest.next().ok_or("Expected frame numbers")?,
                    rest.next().ok_or("Expected output directory")?,
                ))
            }
            _ => return Err(format!("Unknown scene option: {flag}")),
        }
    }
    let mut preview = Preview::load(Path::new(path))?;
    preview.collision = collisions;
    preview.clay = clay;
    if let Some(name) = camera {
        preview.camera = preview
            .spec
            .cameras
            .iter()
            .position(|c| &c.name == name)
            .ok_or_else(|| format!("Unknown camera: {name}"))?;
    }
    if let Some((frames, out)) = export {
        return preview.export(frames, Path::new(out));
    }
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default().with_inner_size([1320.0, 855.0]),
        ..Default::default()
    };
    eframe::run_native(
        "SDS Anim Studio | Scene",
        options,
        Box::new(move |cc| {
            crate::theme::apply(&cc.egui_ctx);
            let state = cc.wgpu_render_state.clone().ok_or("wgpu required")?;
            Ok(Box::new(Viewer {
                preview,
                gpu: Gpu::new(state),
            }))
        }),
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stage_texture_sets_replace_only_the_selected_pbr_material() {
        let data: Interior = serde_json::from_str(r#"{
            "models":[
                {"path":"shared.nif","position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1],"scale":1},
                {"path":"shared.nif","position":[1,0,0],"rotation":[1,0,0,0,1,0,0,0,1],"scale":1,
                 "texture_sets":[{"index":0,"name":"Trim","editor_id":"Gold",
                    "slots":["pbr\\gold.dds","pbr\\gold_n.dds","","","","pbr\\gold_rmaos.dds","",""],
                    "roughness_scale":0.6,"specular_level":0.08,"displacement_scale":0.3}]}
            ]
        }"#).unwrap();
        assert!(data.props[0].texture_sets.is_empty());
        let set = &data.props[1].texture_sets[0];
        let mut texture = "ebony.dds".to_owned();
        let mut lit = aether_core::mesh::LightingMaterial::default();
        set.apply(&mut texture, &mut lit);
        assert_eq!(texture, "ebony.dds");
        lit.pbr = true;
        lit.glow_texture = "previous.dds".into();
        set.apply(&mut texture, &mut lit);
        assert_eq!(texture, "textures/pbr/gold.dds");
        assert_eq!(lit.normal_texture, "textures/pbr/gold_n.dds");
        assert_eq!(lit.env_mask_texture, "textures/pbr/gold_rmaos.dds");
        assert!(lit.glow_texture.is_empty());
        assert_eq!(
            (lit.specular_strength, lit.glossiness, lit.lighting_effect2),
            (0.6, 0.08, 0.3)
        );
    }

    fn triangle() -> crate::character::SkinMesh {
        use crate::character::{BoneRef, SkinMesh, Tint};
        let identity = Transform::IDENTITY;
        let bone = (
            BoneRef {
                havok: None,
                rel: identity,
            },
            identity,
        );
        let point = |pos| (pos, [-1.0; 3], [0, 1, 0, 0], [0.5, 0.49975586, 0.0, 0.0]);
        SkinMesh {
            surface: Default::default(),
            colors: Vec::new(),
            double_sided: false,
            piece: 0,
            base_texture: String::new(),
            tint: Tint::None,
            decal: false,
            shape: String::new(),
            texture: String::new(),
            alpha_test: 0.0,
            indices: std::sync::Arc::new(vec![0, 1, 2]),
            uvs: vec![[0.0; 2]; 3],
            raw: vec![
                point([0., 0., 0.]),
                point([1., 0., 0.]),
                point([0., 1., 0.]),
            ],
            bones: vec![bone, bone],
            bone_names: Vec::new(),
            rigid: None,
        }
    }

    #[test]
    fn quantized_weights_do_not_scale_world_translation() {
        let mesh = triangle();
        let delta = [1200.0, 2457.0, -256.0];
        let root = placement(delta, 0.0, 1.0);
        let points = crate::character::skin(&mesh, &[], &root, &HashMap::new());
        for (v, src) in points.iter().zip(&mesh.raw) {
            for i in 0..3 {
                assert!(
                    (v.pos[i] - delta[i] - src.0[i]).abs() < 0.001,
                    "{:?}",
                    v.pos
                );
            }
        }
        assert_eq!(points.len(), 3);
    }

    #[test]
    fn missing_normals_follow_the_bind_triangle_and_authored_normals_survive() {
        let mut mesh = triangle();
        restore_normals(&mut mesh);
        assert!(mesh.raw.iter().all(|v| v.1 == [0., 0., 1.]));
        mesh.raw[0].1 = [1., 0., 0.];
        restore_normals(&mut mesh);
        assert_eq!(mesh.raw[0].1, [1., 0., 0.]);
    }

    #[test]
    fn clockwise_yaw_rotates_forward_before_translation() {
        let pos = placement([3., 4., 5.], 90., 2.).transform_point([0., 1., 0.]);
        assert!((pos[0] - 5.).abs() < 1e-5 && (pos[1] - 4.).abs() < 1e-5 && pos[2] == 5.);
    }
    #[test]
    fn shorter_clip_holds_while_longer_one_plays() {
        assert_eq!(clip_time(690., 30., 18.), 18.);
        assert_eq!(clip_time(690., 30., 23.5), 23.);
    }
    #[test]
    fn frame_ranges_are_inclusive_without_duplicates() {
        assert_eq!(
            frame_numbers("0,699-701,701,705", 705).unwrap(),
            [0, 699, 700, 701, 705]
        );
        for bad in ["0,", "-1", "706", "5-4"] {
            assert!(frame_numbers(bad, 705).is_err())
        }
    }
}

impl crate::app::StudioApp {
    pub fn load_room(&mut self, path: &Path) {
        let Some(l) = &self.loaded else { return };
        match Room::load(&l.vfs, path, &[]) {
            Ok(mut room) => {
                for m in &mut room.geometry {
                    m.id |= 1 << 62;
                }
                self.log(format!(
                    "Stage {} — {} meshes",
                    path.display(),
                    room.geometry.len()
                ));
                self.room = Some(room);
                self.scene.show_grid = false;
                if let Some(gpu) = &mut self.gpu {
                    gpu.clear_meshes();
                }
            }
            Err(e) => self.log(format!("Stage load failed — {e}")),
        }
    }
}
