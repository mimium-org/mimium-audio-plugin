//! Fetches the mimium standard library, which the plugin embeds (src/stdlib.rs).
//!
//! The crates.io package of mimium-lang does not contain it, so it comes from the mimium-rs tag of the
//! mimium-lang version in Cargo.lock. Set MIMIUM_LIB_DIR to a local `lib` folder to build offline.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const REPOSITORY: &str = "https://github.com/mimium-org/mimium-rs.git";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=MIMIUM_LIB_DIR");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    let destination = out_dir.join("mimium-lib");

    if let Some(local) = env::var_os("MIMIUM_LIB_DIR").filter(|value| !value.is_empty()) {
        let local = PathBuf::from(local);
        println!("cargo:rerun-if-changed={}", local.display());
        replace_library(&local, &destination);
        return;
    }

    let lock_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock_file.display());
    let tag = format!("v{}", locked_version(&lock_file, "mimium-lang"));

    // Cargo.lock changes for other reasons too: fetch only when the tag is another one.
    let stamp = out_dir.join("mimium-lib.tag");
    if destination.join("core.mmm").is_file()
        && fs::read_to_string(&stamp).is_ok_and(|fetched| fetched == tag)
    {
        return;
    }

    let checkout = out_dir.join("mimium-rs");
    remove_dir(&checkout);
    let status = Command::new("git")
        .args([
            "-c",
            "advice.detachedHead=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args([
            "clone", "--quiet", "--depth", "1", "--branch", &tag, REPOSITORY,
        ])
        .arg(&checkout)
        .status()
        .unwrap_or_else(|error| panic!("failed to run git: {error}"));
    assert!(
        status.success(),
        "failed to fetch the mimium standard library ({tag} of {REPOSITORY}). \
         Set MIMIUM_LIB_DIR to a local copy of its lib folder to build offline."
    );

    replace_library(&checkout.join("lib"), &destination);
    remove_dir(&checkout);
    fs::write(&stamp, tag).expect("failed to write the tag of the fetched library");
}

fn locked_version(lock_file: &Path, package: &str) -> String {
    let lock = fs::read_to_string(lock_file)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", lock_file.display()));
    let name_line = format!("name = \"{package}\"");
    let mut lines = lock.lines();
    lines
        .find(|line| *line == name_line)
        .and_then(|_| lines.next())
        .and_then(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .unwrap_or_else(|| panic!("{package} is not in {}", lock_file.display()))
        .to_string()
}

fn replace_library(source: &Path, destination: &Path) {
    assert!(
        source.join("core.mmm").is_file(),
        "{} is not the mimium standard library (it has no core.mmm)",
        source.display()
    );
    remove_dir(destination);
    copy_dir(source, destination);
}

fn copy_dir(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("failed to create the library folder");
    for entry in fs::read_dir(source).expect("failed to read the library folder") {
        let entry = entry.expect("failed to read the library folder");
        let target = destination.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("failed to copy a library file");
        }
    }
}

fn remove_dir(dir: &Path) {
    if dir.exists() {
        fs::remove_dir_all(dir)
            .unwrap_or_else(|error| panic!("failed to remove {}: {error}", dir.display()));
    }
}
