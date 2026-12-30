use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=COLLISION_TOOL_DIR");
    if env::var_os("CARGO_FEATURE_COLLISION_TOOL").is_none() {
        return;
    }

    // Only the wireframe reader is needed. The full simulator uses a separate Aether checkout.
    let src = env::var_os("COLLISION_TOOL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../../../CollisionTool"))
        .join("Cargo/crates/collide/src");
    let mut modules = String::new();
    for name in ["hull", "cms", "draw"] {
        let path = src.join(format!("{name}.rs"));
        let path = path.canonicalize().unwrap_or_else(|err| {
            panic!(
                "Cannot read {} ({err}). Set COLLISION_TOOL_DIR to the CollisionTool root.",
                path.display()
            )
        });
        modules.push_str(&format!(
            "#[allow(dead_code)] #[path = {path:?}] mod {name};\n"
        ));
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("collision.rs"), modules).unwrap();
}
