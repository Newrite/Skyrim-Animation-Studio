#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio;
mod body_fx;
mod character;
mod body_morph;
mod outfit;
mod player;
mod strain;
mod combo;
mod combo_panel;
mod doc;
mod export;
mod fx;
mod library;
mod npc_panel;
mod oar;
mod oar_panel;
mod paired;
mod panels;
mod pie;
mod precision_view;
mod project;
mod projectile;
mod render;
mod root_motion;
mod scar_panel;
mod sds_path;
mod settings;
mod scene;
mod smp;
mod sound;
mod theme;
mod timeline;
mod viewport3d;

fn main() -> eframe::Result {
    aether_core::load_trace::mark("main");
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--scene") {
        if let Err(message) = scene::run(&args[2..]) {
            eprintln!("Scene preview: {message}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("--sound-test") {
        sound_test(&args[2..]);
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("--clip-info") {
        clip_info(&args[2..]);
        return Ok(());
    }
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let open_on_start = args.get(1).map(std::path::PathBuf::from).filter(|p| p.is_file());
    let shot = arg("--screenshot").map(|p| app::Shot {
        variants: arg("--light-series")
            .map(|file| {
                let data = std::fs::read_to_string(&file).expect("Cannot read --light-series");
                let options: Vec<String> =
                    serde_json::from_str(data.trim_start_matches('\u{feff}'))
                        .expect("Expected JSON array of lighting options");
                options
                    .into_iter()
                    .enumerate()
                    .map(|(i, line)| {
                        let args: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
                        let path = std::path::Path::new(&p)
                            .with_extension(format!("light-{:02}.png", i + 1));
                        (path, aether_core::preview::Studio::from_args(&args))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        path: p.into(),
        open: arg("--open"),
        time: arg("--time").and_then(|t| t.parse().ok()),
        select: arg("--select").and_then(|t| t.parse().ok()),
        frames: 8,
        opened: false,
        save: false,
        npc: arg("--npc"),
        select_text: arg("--select-text"),
        save_project: None,
    });

    let angle = |s: &str| arg(s).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
    let cam_pitch = angle("--pitch");
    let cam_fov = angle("--vfov");
    let cam_height = angle("--height");
    let no_grid = std::env::args().any(|a| a == "--no-grid");
    let cam_dist = arg("--dist").and_then(|v| v.parse::<f32>().ok());
    let cam_yaw = arg("--yaw").and_then(|v| v.parse::<f32>().ok());
    let show_skeleton = args.iter().any(|a| a == "--skeleton");
    let oar_mode = args.iter().any(|a| a == "--oar");
    let focus_tab = if args.iter().any(|a| a == "--npc-tab") { Some("npc".to_string()) } else { arg("--tab") };
    let target = (arg("--target-dist").and_then(|v| v.parse::<f32>().ok()), arg("--target-angle").and_then(|v| v.parse::<f32>().ok()));
    let open_project = arg("--project").map(std::path::PathBuf::from);
    let save_project = arg("--save-project").map(std::path::PathBuf::from);
    let save_after_open = args.iter().any(|a| a == "--save");
    let lang = arg("--lang");
    let combo_sim = arg("--combo-sim").and_then(|v| v.parse::<u32>().ok());

    let native_options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: aether_render::uploads::configuration(),
        viewport: egui::ViewportBuilder::default()
            .with_title("SDS Anim Studio")
            .with_inner_size(if args.iter().any(|a|a=="--wide"){[1720.0,795.0]}else{[1600.0,950.0]})
            .with_min_inner_size([1024.0, 600.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    // Overlap profile discovery with device and window initialization.
    let mut app = app::StudioApp::new();
    eframe::run_native(
        "sds-anim-studio",
        native_options,
        Box::new(move |cc| {
            aether_core::load_trace::mark("window");
            theme::apply(&cc.egui_ctx);
            app.gpu = cc.wgpu_render_state.clone().map(render::Gpu::new);
            if let Some(p) = open_on_start {
                app.open_disk_file(p);
            }
            app.lib_mode_oar = oar_mode;
            if let Some(l) = &lang {
                app.settings.language = l.clone();
                app.settings.apply_language();
            }
            if let Some(d) = cam_dist {
                app.camera.dist = d;
            }
            if let Some(y) = cam_yaw {
                app.camera.yaw = y.to_radians();
            }
            if let Some(fov) = cam_fov { app.camera.fov = fov.clamp(15., 100.); }
            if let Some(p) = cam_pitch { app.camera.pitch = p.to_radians().clamp(-1.4,1.4); }
            if let Some(z) = cam_height { app.camera.target[2] = z; app.scene.follow = false; }
            if no_grid { app.scene.show_grid = false; }
            app.scene.show_skeleton = show_skeleton;
            let tab = match focus_tab.as_deref() {
                Some("npc") => Some(app::Tab::Npc),
                Some("scene") => Some(app::Tab::Scene),
                Some("anno") => Some(app::Tab::Annotations),
                Some("inspector") => Some(app::Tab::Inspector),
                Some("oar") => Some(app::Tab::Oar),
                Some("combo") => Some(app::Tab::Combo),
                Some("scar") => Some(app::Tab::Scar),
                _ => None,
            };
            if let Some(at) = tab.and_then(|t| app.dock.find_tab(&t)) {
                let _ = app.dock.set_active_tab(at);
            }
            if let Some(d) = target.0 {
                app.scene.target_dist = d;
            }
            if let Some(a) = target.1 {
                app.scene.target_angle = a;
            }
            if let Some(p) = &open_project {
                app.open_project(p);
            }
            app.shot = shot;
            if let (Some(list), Some(dir)) = (arg("--export-batch"), arg("--export-dir")) {
                match export::Batch::from_file(std::path::Path::new(&list), dir.into()) {
                    Ok(mut b) => {
                        // An explicit player preset or a project already supplies an actor.
                        let use_default = open_project.is_none() && arg("--preset").is_none();
                        b.npc = arg("--npc").or_else(|| use_default.then(|| app.settings.export.npc.clone()));
                        app.batch = Some(b);
                    }
                    Err(e) => eprintln!("BATCH {list}: {e}"),
                }
                if let Some(v) = arg("--gif-size").and_then(|v| v.parse().ok()) {
                    app.settings.export.gif_size = v;
                }
                if let Some(v) = arg("--png-size").and_then(|v| v.parse().ok()) {
                    app.settings.export.png_size = v;
                }
            }
            if std::env::args().any(|a| a == "--custom-open") {
                app.custom_open = true;
            }
            if std::env::args().any(|a| a == "--favs-open") {
                app.favs_open = true;
            }
            if std::env::args().any(|a| a == "--next-open") {
                app.next_open = true;
            }
            if std::env::args().any(|a| a == "--rm-open") {
                app.rm.open = true;
            }
            if let Some(q) = arg("--lib-oar") {
                app.lib_mode_oar = true;
                app.lib_filter = q;
            }
            if std::env::args().any(|a| a == "--combo-next") {
                app.combo.only_next = true;
            }
            if let Some(n) = combo_sim {
                app.combo.auto_steps = n;
                if let Some(s) = &mut app.shot {
                    s.frames += n * 8;
                }
            }
            if let Some(s) = &mut app.shot {
                s.save_project = save_project;
                s.save = save_after_open;
            }
            Ok(Box::new(app))
        }),
    )
}

/// `--clip-info <vfs path>...`: tracks, skeleton and binding of each clip.
fn clip_info(paths: &[String]) {
    let s = settings::Settings::load();
    let vfs = match sds_vfs::Vfs::build(&sds_vfs::Source::Mo2 { instance: s.mo2_dir.clone().into(), profile: s.profile.clone() }, &Default::default()) {
        Ok(v) => v,
        Err(e) => return println!("vfs: {e}"),
    };
    for p in paths {
        let Ok(b) = vfs.read(p) else {
            println!("{p}: not found");
            continue;
        };
        match sds_hkx::read_clip(&b) {
            Ok(c) => println!("{p}: dur {} tracks {} skel {:?} motion {} names {:?}", c.duration, c.transform_tracks, c.skeleton_name, c.has_extracted_motion, c.track_names),
            Err(e) => println!("{p}: {e}"),
        }
        if let Ok(a) = sds_hkx::anim::read_animation(&b) {
            println!("  binding {:?}", &a.track_to_bone);
            let pose = a.sample(0.0);
            for (i, x) in pose.iter().enumerate().take(3) {
                println!("  track {i} t {:?} r {:?}", x.t, x.r);
            }
            // SDS_TRACK=<i>: that track through the clip, 10 samples.
            if let Some(i) = std::env::var("SDS_TRACK").ok().and_then(|v| v.parse::<usize>().ok()) {
                for k in 0..=10 {
                    let t = a.duration * k as f32 / 10.0;
                    if let Some(x) = a.sample(t).get(i) {
                        println!("  track {i} @{t:.3} t {:?} r {:?} s {:?}", x.t, x.r, x.s);
                    }
                }
            }
            if pose.len() > 100 {
                for i in [99usize, 100, 101] {
                    if let Some(x) = pose.get(i) {
                        println!("  track {i} t {:?} r {:?}", x.t, x.r);
                    }
                }
            }
        }
    }
}

/// `--sound-test <vfs path>...`: parse each sound of the configured build and
/// check XAudio2 accepts it (silent: nothing is played).
fn sound_test(paths: &[String]) {
    let s = settings::Settings::load();
    let vfs = match sds_vfs::Vfs::build(&sds_vfs::Source::Mo2 { instance: s.mo2_dir.clone().into(), profile: s.profile.clone() }, &Default::default()) {
        Ok(v) => v,
        Err(e) => return println!("vfs: {e}"),
    };
    let audio = match audio::Audio::start(0.0) {
        Ok(a) => a,
        Err(e) => return println!("audio: {e}"),
    };
    for p in paths {
        let r = vfs.read(p).map_err(|e| e.to_string()).and_then(|b| audio::parse(&b)).and_then(|c| {
            let info = format!("{} {:.2} s", c.format, c.seconds);
            audio.probe(std::sync::Arc::new(c)).map(|_| info)
        });
        println!("{p}: {r:?}");
    }
}
