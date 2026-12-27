//! Writes the list of built web files for `src/assets.rs`. Without `web/dist` the list is empty,
//! so the service builds without Node.

use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let web = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("web");
    let dist = web.join("dist");
    let mut files = Vec::new();
    collect(&dist, &mut files);
    files.sort();
    let mut list = String::from("static ASSETS: &[(&str, &[u8])] = &[\n");
    for file in files {
        let name = file.strip_prefix(&dist).unwrap().to_str().unwrap();
        let name = name.replace('\\', "/");
        list += &format!("    ({name:?}, include_bytes!({file:?})),\n");
    }
    list += "];\n";
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("assets.rs"),
        list,
    )
    .unwrap();
    println!("cargo::rerun-if-changed=build.rs");
    // A missing path would run this on every build, so the folder above stands in for it.
    let watched = [&dist, &web].into_iter().find(|path| path.exists());
    if let Some(watched) = watched {
        println!("cargo::rerun-if-changed={}", watched.display());
    }
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}
