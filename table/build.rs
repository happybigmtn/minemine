//! Hashes the source of each game crate and of the engine, so the catalogue can publish "the hash
//! of its crate" (GDD 10.2): an agent that builds the same source gets the same hash.
use sha3::{Digest, Keccak256};
use std::{env, fs, path::Path};

fn hash_dir(dir: &Path) -> String {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|_| panic!("{} is readable", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .collect();
    files.sort();
    // A file added to or taken from the directory changes the hash too.
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut hasher = Keccak256::new();
    for file in files {
        println!("cargo:rerun-if-changed={}", file.display());
        let name = file.file_name().expect("a file has a name");
        hasher.update(name.to_string_lossy().as_bytes());
        hasher.update([0]);
        hasher.update(fs::read(&file).expect("a source file is readable"));
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let here = env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest directory");
    let chain = Path::new(&here).parent().expect("the crate sits in chain/");
    println!(
        "cargo:rustc-env=MINE_CORE_SOURCE_HASH={}",
        hash_dir(&chain.join("core/src"))
    );
    println!(
        "cargo:rustc-env=MINE_ROULETTE_SOURCE_HASH={}",
        hash_dir(&chain.join("roulette/src"))
    );
    println!(
        "cargo:rustc-env=MINE_HIGHLOW_SOURCE_HASH={}",
        hash_dir(&chain.join("highlow/src"))
    );
    println!(
        "cargo:rustc-env=MINE_CRAPS_SOURCE_HASH={}",
        hash_dir(&chain.join("craps/src"))
    );
    println!(
        "cargo:rustc-env=MINE_DRAGON_TIGER_SOURCE_HASH={}",
        hash_dir(&chain.join("dragon-tiger/src"))
    );
    println!(
        "cargo:rustc-env=MINE_DREAM_CATCHER_SOURCE_HASH={}",
        hash_dir(&chain.join("dream-catcher/src"))
    );
    println!(
        "cargo:rustc-env=MINE_SKILL_SOURCE_HASH={}",
        hash_dir(&chain.join("skill/src"))
    );
}
