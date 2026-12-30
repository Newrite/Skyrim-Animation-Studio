use sds_vfs::{Loc, Progress, Source, Vfs};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("sds-vfs-rebuild-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One uncompressed v104 file, textures/shared.dds. The folder and
/// file-name lengths include their trailing NULs, but not the length byte.
fn archive(value: u8) -> Vec<u8> {
    let folder = b"textures\0";
    let name = b"shared.dds\0";
    let offset = 36 + 16 + 1 + folder.len() + 16 + name.len();
    let mut bytes = b"BSA\0".to_vec();
    for field in [
        104u32,
        36,
        3,
        1,
        1,
        folder.len() as u32,
        name.len() as u32,
        2,
    ] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend([0; 8]); // folder hash
    bytes.extend(1u32.to_le_bytes());
    bytes.extend((52 + name.len() as u32).to_le_bytes());
    bytes.push(folder.len() as u8);
    bytes.extend(folder);
    bytes.extend([0; 8]); // file hash
    bytes.extend(1u32.to_le_bytes());
    bytes.extend((offset as u32).to_le_bytes());
    bytes.extend(name);
    bytes.push(value);
    bytes
}

#[test]
fn rebuild_tracks_priority_file_changes_and_archive_order() {
    let fixture = Fixture::new();
    fixture.put("ModOrganizer.ini", "gamePath=game\n");
    fixture.put("profiles/Test/modlist.txt", "+High\n+Low\n");
    fixture.put("profiles/Test/plugins.txt", "*Pack.esp\n");
    fixture.put(
        "profiles/Test/Skyrim.ini",
        "[Archive]\nsResourceArchiveList=Base.bsa\n",
    );
    fixture.put("game/Data/Base.bsa", archive(1));
    fixture.put("mods/High/Pack.esp", []);
    fixture.put("mods/High/Pack.bsa", archive(2));
    fixture.put("mods/High/meta.ini", []);
    fixture.put("mods/Low/textures/shared.dds", [3]);
    fixture.put("mods/High/textures/shared.dds", [4]);
    fixture.put("overwrite/textures/shared.dds", [5]);
    let source = Source::Mo2 {
        instance: fixture.0.clone(),
        profile: "Test".into(),
    };
    let build = || {
        let progress = Progress::default();
        let vfs = Vfs::build(&source, &progress).unwrap();
        assert_eq!(progress.roots_done.load(Ordering::Relaxed), 4);
        assert_eq!(progress.roots_total.load(Ordering::Relaxed), 4);
        assert!(vfs.warnings.is_empty());
        assert!(!vfs.exists("meta.ini"));
        (vfs, progress.files.load(Ordering::Relaxed))
    };
    let path = "Textures\\Shared.dds";
    let (first, loose) = build();
    assert_eq!(loose, 6);
    assert_eq!(first.read(path).unwrap(), [5]);
    assert_eq!(first.origin(path).unwrap(), "Overwrite");
    assert_eq!(
        first
            .archives
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["Base.bsa", "Pack.bsa"]
    );
    drop(first);

    fs::remove_file(fixture.0.join("overwrite/textures/shared.dds")).unwrap();
    assert_eq!(build().0.read(path).unwrap(), [4]);
    fixture.put("profiles/Test/modlist.txt", "+Low\n+High\n");
    assert_eq!(build().0.read(path).unwrap(), [3]);
    fixture.put("mods/Low/textures/shared.dds", [6]);
    assert_eq!(build().0.read(path).unwrap(), [6]);
    fs::remove_file(fixture.0.join("mods/Low/textures/shared.dds")).unwrap();
    fs::remove_file(fixture.0.join("mods/High/textures/shared.dds")).unwrap();
    let (packed, loose) = build();
    assert_eq!(loose, 3);
    assert_eq!(packed.locate(path), Some(Loc::Archive(1)));
    assert_eq!(packed.read(path).unwrap(), [2]);
    drop(packed);

    fixture.put("mods/High/Pack.bsa", archive(7));
    assert_eq!(build().0.read(path).unwrap(), [7]);
    fixture.put("profiles/Test/plugins.txt", "Pack.esp\n");
    let (base, _) = build();
    assert_eq!(base.read(path).unwrap(), [1]);
    assert_eq!(base.origin(path).unwrap(), "Base.bsa (BSA)");
}
