//! The sources of some crates are copies, and nobody changes them here.
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path};

/// So begins the manifest of such a crate. The list with the digests comes next.
const COPIED: &str = "# The sources are copies, with their digests in ";

/// Each copy has the digest in the list that its crate names, no crate has a source beside
/// them, and no list has one that is not there.
#[test]
fn the_copies_have_the_bytes_that_they_came_with() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (mut listed, mut found) = (BTreeSet::new(), BTreeSet::new());
    let mut folders = Vec::new();
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            let manifest = fs::read_to_string(path.join("Cargo.toml")).unwrap();
            if let Some(rest) = manifest.strip_prefix(COPIED) {
                let (list, _) = rest.split_once(". ").unwrap();
                folders.push((list.to_owned(), path.join("src")));
            }
        } else if path.extension().is_some_and(|it| it == "sha256") {
            let list = format!("crates/{}", path.file_name().unwrap().to_str().unwrap());
            let lines = fs::read_to_string(path).unwrap();
            for line in lines.lines().filter(|line| !line.starts_with('#')) {
                listed.insert(format!("{list}: {line}"));
            }
        }
    }
    while let Some((list, folder)) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push((list.clone(), path));
                continue;
            }
            let digest = Sha256::digest(fs::read(&path).unwrap());
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let name = name.replace('\\', "/");
            found.insert(format!("{list}: {digest:x}  {name}"));
        }
    }
    assert_eq!(found, listed);
}
