//! The stamp of this build's compiler and interpreter (J5.7b): a hash of
//! every source file of the crate, which a compiled unit's bytes carry
//! and which a unit read back must match, so that bytes compiled by any
//! other SilverJS are refused rather than run (the lead's condition,
//! 2026-12-08). No dependency, no network: the files are read and hashed
//! here (FNV-1a, 64 bits, over each path and its contents in order).

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let src = root.join("src");
    println!("cargo:rerun-if-changed=src");
    let mut paths = Vec::new();
    files(&src, &mut paths);
    paths.sort();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for path in &paths {
        let name = path.strip_prefix(&src).unwrap_or(path).to_string_lossy();
        // The same on every system: `/` between a path's parts, and the
        // contents without carriage returns.
        feed(name.replace('\\', "/").as_bytes());
        feed(&[0]);
        let text = std::fs::read(path).unwrap_or_default();
        let text: Vec<u8> = text.into_iter().filter(|&b| b != b'\r').collect();
        feed(&text);
        feed(&[0]);
    }
    println!("cargo:rustc-env=SILVERJS_SOURCE_STAMP={hash:016x}");
}
