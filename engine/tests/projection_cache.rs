//! The warm server's projection cache (engine/src/python/projection_cache.py)
//! over a bare system python3 and a stand-in shape class: the cache logic
//! itself, no build123d needed.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn projection_cache_hits_misses_and_prunes() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cache_dir = std::env::temp_dir().join(format!("cad-proj-{}", uuid::Uuid::new_v4()));
    let out = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(manifest.join("../fixtures/projection-cache/check_cache.py"))
        .arg(manifest.join("src/python/projection_cache.py"))
        .arg(&cache_dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&cache_dir);
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "OK",
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
