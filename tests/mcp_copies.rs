//! The sources of the crates for MCP are copies, and nobody changes them here.
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const COPIES: &str = include_str!("../crates/mcp-copies.sha256");

/// Each copy has the digest in that list, and no crate has a source beside them.
#[test]
fn the_copies_have_the_bytes_that_they_came_with() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed: BTreeMap<_, _> = (COPIES.lines())
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split_once("  ").unwrap())
        .map(|(digest, path)| (path.to_owned(), digest.to_owned()))
        .collect();
    let mut folders: BTreeSet<_> = (listed.keys())
        .map(|path| root.join(path.split_inclusive('/').take(3).collect::<String>()))
        .collect();
    assert_eq!(folders.len(), 5);
    let mut found = BTreeMap::new();
    while let Some(folder) = folders.pop_first() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.insert(path);
                continue;
            }
            let digest = format!("{:x}", Sha256::digest(fs::read(&path).unwrap()));
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            found.insert(name.replace('\\', "/"), digest);
        }
    }
    assert_eq!(found, listed);
}
