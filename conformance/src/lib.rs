//! Loads the vectors generated from the TypeScript engine (see gen/ and README.md).
#![forbid(unsafe_code)]

pub mod high_card;

use mine_core::Json;
use std::path::PathBuf;

/// The committed vectors, or the directory MINE_VECTORS names when trying a fresh generation.
pub fn vectors_dir() -> PathBuf {
    std::env::var_os("MINE_VECTORS").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors"),
        PathBuf::from,
    )
}

pub fn read(name: &str) -> String {
    let path = vectors_dir().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn read_json(name: &str) -> Json {
    Json::parse(&read(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// A vector's field that must be there.
pub fn field<'a>(v: &'a Json, key: &str) -> &'a Json {
    v.get(key)
        .unwrap_or_else(|| panic!("the vector has no {key}"))
}

pub fn int(v: &Json) -> i64 {
    v.as_int()
        .unwrap_or_else(|| panic!("not a whole number: {}", v.canonical()))
}

pub fn text(v: &Json) -> &str {
    v.as_str()
        .unwrap_or_else(|| panic!("not a string: {}", v.canonical()))
}

pub fn list(v: &Json) -> &[Json] {
    v.as_arr()
        .unwrap_or_else(|| panic!("not a list: {}", v.canonical()))
}

pub fn ints(v: &Json) -> Vec<i64> {
    list(v).iter().map(int).collect()
}
