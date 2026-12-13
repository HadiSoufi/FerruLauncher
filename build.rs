// Copies the Everything SDK3 DLL next to the built executable, where
// `everything::EverythingClient` loads it from at runtime.

use std::{env, fs, path::PathBuf};

fn main() {
    let dll_name = "Everything3_x64.dll";
    let source = PathBuf::from("vendor/everything-sdk3").join(dll_name);
    println!("cargo:rerun-if-changed={}", source.display());

    // OUT_DIR is somewhere under target/<profile>/build/; the exe lives in target/<profile>.
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let profile_dir = out_dir
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(|build_dir| build_dir.parent())
        .expect("OUT_DIR is not under a build folder");
    fs::copy(&source, profile_dir.join(dll_name)).expect("copy Everything SDK3 DLL");
}
