//! Measure a complete read-only VFS build and compare the effective index.
//! Usage: cargo run --release -p sds-vfs --example profile -- <MO2> <profile> [runs]
use sds_vfs::{Loc, Progress, Source, Vfs};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::Ordering;
use std::time::Instant;

fn fingerprint(vfs: &Vfs) -> u64 {
    let mut hash = DefaultHasher::new();
    vfs.profile_dir.hash(&mut hash);
    for root in &vfs.roots {
        root.name.hash(&mut hash);
        root.path.hash(&mut hash);
    }
    vfs.plugins.hash(&mut hash);
    vfs.warnings.hash(&mut hash);
    for archive in &vfs.archives {
        archive.name.hash(&mut hash);
        archive.bsa.names().hash(&mut hash);
    }
    let mut paths = vfs.paths(|_| true);
    paths.sort_unstable();
    for path in paths {
        path.hash(&mut hash);
        match vfs.locate(&path).unwrap() {
            Loc::Loose(index) => (0u8, index).hash(&mut hash),
            Loc::Archive(index) => (1u8, index).hash(&mut hash),
        }
    }
    hash.finish()
}

fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        eprintln!("Usage: profile <MO2 instance> <profile> [runs]");
        std::process::exit(2);
    }
    let runs = args
        .get(2)
        .map_or(1, |s| s.parse().expect("Invalid run count"));
    let source = Source::Mo2 {
        instance: args[0].clone().into(),
        profile: args[1].clone(),
    };
    for run in 1..=runs {
        let progress = Progress::default();
        let start = Instant::now();
        let vfs = Vfs::build(&source, &progress)?;
        let elapsed = start.elapsed();
        let done = progress.roots_done.load(Ordering::Relaxed);
        assert_eq!(done, progress.roots_total.load(Ordering::Relaxed));
        let loose = progress.files.load(Ordering::Relaxed);
        let fingerprint = fingerprint(&vfs);
        println!(
            "run={run} build_ms={:.1} roots={done} loose={loose} archives={} plugins={} files={} warnings={} index={fingerprint:016x}",
            elapsed.as_secs_f64() * 1000.,
            vfs.archives.len(),
            vfs.plugins.len(),
            vfs.file_count(),
            vfs.warnings.len(),
        );
    }
    Ok(())
}
