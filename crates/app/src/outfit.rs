//! Preview-only outfit assembly. VFS paths keep MO2 precedence and allow
//! unfinished meshes without adding ARMO/ARMA records to the game.
use crate::app::StudioApp;
use crate::character::{Character, Piece};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Outfit {
    pub paths: String,
    pub preset: String,
    pub preset_weight: bool,
    pub female: bool,
    pub weight: f32,
    pub keep_parts: bool,
}

impl Default for Outfit {
    fn default() -> Self {
        Self {
            preset: String::new(),
            preset_weight: true,
            paths: String::new(),
            female: true,
            weight: 100.,
            keep_parts: false,
        }
    }
}

fn model_path(line: &str) -> Result<String, String> {
    let path = line
        .trim()
        .trim_matches('"')
        .replace('\\', "/")
        .to_lowercase();
    let path = path.strip_prefix("data/").unwrap_or(&path);
    if !path.starts_with("meshes/")
        || !path.ends_with(".nif")
        || path.contains(':')
        || path.split('/').any(|p| matches!(p, "." | ".." | ""))
    {
        return Err(sds_i18n::tf!(
            "Нужен путь meshes/…/*.nif в Data, получен {line}",
            "Expected Data-relative meshes/…/*.nif, got {line}"
        ));
    }
    Ok(path.to_string())
}

impl Outfit {
    pub fn from_args() -> Option<Self> {
        let args = std::env::args().collect::<Vec<_>>();
        let mut result = Self::default();
        for pair in args.windows(2) {
            match pair[0].as_str() {
                "--preset" => result.preset = pair[1].clone(),
                "--outfit" => {
                    result.paths.push_str(&pair[1]);
                    result.paths.push('\n');
                }
                "--outfit-weight" => {
                    if let Ok(w) = pair[1].parse::<f32>() {
                        if w.is_finite() {
                            result.preset_weight = false;
                            result.weight = w.clamp(0., 100.);
                        }
                    }
                }
                _ => {}
            }
        }
        result.female = !args.iter().any(|a| a == "--outfit-male");
        result.keep_parts = args.iter().any(|a| a == "--outfit-add");
        (!result.paths.is_empty()).then_some(result)
    }

    fn build(&self, app: &StudioApp) -> Result<Character, String> {
        let loaded = app
            .loaded
            .as_ref()
            .ok_or_else(|| sds_i18n::t!("Загрузите сборку", "Load a build first").to_string())?;
        let vfs = &loaded.vfs;
        let mut paths = Vec::new();
        for line in self.paths.lines().filter(|s| !s.trim().is_empty()) {
            let path = model_path(line)?;
            if !vfs.exists(&path) {
                return Err(sds_i18n::tf!(
                    "Файл не найден в сборке — {path}",
                    "Missing from the build — {path}"
                ));
            }
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        if paths.is_empty() {
            return Err(sds_i18n::t!("Укажите хотя бы один NIF", "Enter at least one NIF").into());
        }
        let mut pieces = Vec::new();
        let skeleton = if self.female {
            "meshes/actors/character/character assets female/skeleton_female"
        } else {
            "meshes/actors/character/character assets/skeleton"
        };
        let mut hkx = format!("{skeleton}.hkx");
        let mut nif = format!("{skeleton}.nif");
        let mut scale = 1.;
        let mut tone = None;
        let mut weight = self.weight.clamp(0., 100.);
        let player = if !self.preset.trim().is_empty() {
            if app.npc.is_some() {
                return Err("Clear the NPC before loading a player preset".into());
            }
            let p = crate::player::Player::load(
                vfs,
                &loaded.db,
                &self.preset,
                self.female,
                &mut pieces,
            )?;
            if self.preset_weight {
                weight = p.weight;
            }
            Some(p)
        } else {
            None
        };
        if let Some(npc) = &app.npc {
            let look = &npc.look;
            hkx = look.skeleton_hkx.clone();
            nif = look.skeleton_nif.clone();
            scale = look.scale;
            tone = look.skin_tone;
            weight = look.weight;
            if self.keep_parts {
                pieces = crate::app::npc_pieces(vfs, npc, 0).0;
            } else {
                let mut slots = 0;
                for path in &paths {
                    let file = crate::character::load_nif(vfs, path)?;
                    slots |= aether_core::preview::biped_slots(&file);
                }
                let base = loaded
                    .db
                    .look_with_slots(look.key, Some(slots))
                    .ok_or_else(|| format!("{} — missing race skin", look.edid))?;
                let choice = crate::app::NpcChoice {
                    look: base,
                    weapon: npc.weapon,
                    left: npc.left,
                };
                pieces = crate::app::npc_pieces(vfs, &choice, slots).0;
                if std::env::var_os("SDS_SHAPES").is_some() {
                    eprintln!("OUTFIT slots={slots:#010x}");
                }
            }
        }
        pieces.retain(|p| !paths.contains(&p.path.replace('\\', "/").to_lowercase()));
        let start = pieces.len();
        for path in paths {
            pieces.push(Piece {
                label: path.clone(),
                path,
                texture_sets: Vec::new(),
                attach: None,
                hide_shapes: Vec::new(),
                scabbard: None,
                visible: true,
            });
        }
        let mut c = Character::build(
            vfs,
            "folder:character",
            &hkx,
            Some(&nif),
            pieces,
            scale,
            weight / 100.,
        )?;
        if let Some(p) = player {
            p.apply(&mut c, vfs, weight)?
        } else {
            c.apply_tints(tone);
        }
        for (i, p) in c.pieces.iter().enumerate().skip(start) {
            if !c.meshes.iter().any(|m| m.piece == i) {
                return Err(format!("{} — {}", p.path, c.notes.join(" / ")));
            }
            c.notes.push(format!(
                "{} — {}",
                p.path,
                vfs.origin(&p.path).unwrap_or_default()
            ));
        }
        Ok(c)
    }
}

impl StudioApp {
    /// Swap only after every requested NIF has produced usable geometry.
    pub fn apply_outfit(&mut self, outfit: Outfit) {
        match outfit.build(self) {
            Ok(character) => {
                for note in &character.notes {
                    self.log(note);
                }
                self.character = Some(character);
                self.character_gen += 1;
                self.outfit_draft = outfit.clone();
                self.outfit = Some(outfit);
                if let Some(gpu) = &mut self.gpu {
                    gpu.reload_assets();
                }
            }
            Err(reason) => self.log(sds_i18n::tf!(
                "Комплект не загружен — {reason}",
                "Outfit not loaded — {reason}"
            )),
        }
    }
}

pub fn panel(app: &mut StudioApp, ui: &mut egui::Ui) {
    egui::CollapsingHeader::new(sds_i18n::t!("Примерка NIF", "Outfit preview"))
        .default_open(app.outfit.is_some())
        .show(ui, |ui| {
            ui.small(sds_i18n::t!(
                "Пути в Data, по одному на строку. Активный профиль определяет источник.",
                "One Data-relative path per line. The active profile resolves the winner."
            ));
            let draft = &mut app.outfit_draft;
            ui.add(
                egui::TextEdit::multiline(&mut draft.paths)
                    .hint_text("meshes/armor/…/cuirass_1.nif")
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            if app.npc.is_some() {
                ui.checkbox(
                    &mut draft.keep_parts,
                    sds_i18n::t!("Оставить исходные части NPC", "Keep original NPC parts"),
                );
                ui.small(sds_i18n::t!(
                    "Скелет и вес берутся у NPC",
                    "Uses the NPC skeleton and weight"
                ));
            } else {
                ui.checkbox(
                    &mut draft.female,
                    sds_i18n::t!("Женский скелет", "Female skeleton"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut draft.preset)
                        .hint_text("CharGen preset (.jslot)"),
                );
                if !draft.preset.is_empty() {
                    ui.checkbox(&mut draft.preset_weight, sds_i18n::t!("Вес из пресета", "Use preset weight"));
                }
                if draft.preset.is_empty() || !draft.preset_weight {
                    ui.add(
                        egui::Slider::new(&mut draft.weight, 0.0..=100.0)
                            .text(sds_i18n::t!("Вес", "Weight")),
                    );
                }
            }
            if ui
                .button(sds_i18n::t!(
                    "Применить / перечитать NIF и DDS",
                    "Apply / reload NIF and DDS"
                ))
                .clicked()
            {
                app.apply_outfit(app.outfit_draft.clone());
            }
            if app.outfit.is_some()
                && ui
                    .button(sds_i18n::t!("Снять комплект", "Remove preview outfit"))
                    .clicked()
            {
                app.outfit = None;
                if app.npc.is_some() {
                    app.rebuild_npc();
                } else {
                    app.clear_npc();
                }
            }
            if ui
                .button(sds_i18n::t!("Проверить стык шеи", "Measure neck seam"))
                .clicked()
            {
                app.log(
                    crate::player::neck_report(app)
                        .unwrap_or_else(|| "No visible head/body pair".into()),
                );
            }
            if let (Some(c), Some(l)) = (&app.character, &app.loaded) {
                ui.collapsing(
                    sds_i18n::t!("Материалы и источники", "Materials and sources"),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("outfit_sources")
                            .max_height(240.)
                            .show(ui, |ui| {
                                for mesh in &c.meshes {
                                    let light = &mesh.surface.lighting;
                                    let kind = if light.pbr {
                                        "PBR"
                                    } else if !light.env_mask_texture.is_empty() {
                                        "ENV / CM"
                                    } else {
                                        "BSLighting"
                                    };
                                    ui.label(format!("{} · {kind}", mesh.shape));
                                    for (slot, path) in [
                                        (0, &mesh.base_texture),
                                        (1, &light.normal_texture),
                                        (2, &light.glow_texture),
                                        (5, &light.env_mask_texture),
                                        (7, &light.specular_texture),
                                    ] {
                                        if !path.is_empty() || (light.pbr && slot == 5) {
                                            let origin = l.vfs.origin(path).or_else(|| {
                                                l.vfs.origin(&format!("textures/{path}"))
                                            });
                                            let text = format!("[{slot}] {path}");
                                            if let Some(src) = origin {
                                                ui.small(text).on_hover_text(src);
                                            } else {
                                                ui.colored_label(
                                                    egui::Color32::LIGHT_RED,
                                                    format!("{text} ×"),
                                                );
                                            }
                                        }
                                    }
                                }
                            });
                    },
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_are_vfs_relative() {
        assert_eq!(
            model_path(r"Data\Meshes\Armor\A_1.nif").unwrap(),
            "meshes/armor/a_1.nif"
        );
        for bad in [
            "meshes/../test.nif",
            "meshes/test.dds",
            "c:/test.nif",
            "/meshes/test.nif",
        ] {
            assert!(model_path(bad).is_err());
        }
    }
}
