//! Fetch verified model weights at build time and embed them in the final binary.
//! No runtime downloads or external OCR packages are used.
use sha2::{Digest, Sha256};
use std::{env, fs, io, path::{Path, PathBuf}, process::Command};

struct Asset { name: &'static str, digest: &'static str }
const ASSETS: [Asset;2] = [
    Asset { name: "text-detection.rten", digest: "f15cfb56bd02c4bf478a20343986504a1f01e1665c2b3a0ad66340f054b1b5ca" },
    Asset { name: "text-recognition.rten", digest: "e484866d4cce403175bd8d00b128feb08ab42e208de30e42cd9889d8f1735a6e" },
];

fn checksum_ok(path: &Path, wanted: &str) -> io::Result<bool> {
    // Hashed here because macOS and Windows have no `sha256sum` program.
    let digest = Sha256::digest(fs::read(path)?);
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>() == wanted)
}
fn fetch_file(url: &str, destination: &Path) -> bool {
    Command::new("curl").args(["--fail", "--location", "--silent", "--show-error", "--retry", "2", "--connect-timeout", "15", "--max-time", "180", "--output"])
        .arg(destination).arg(url).status().is_ok_and(|status| status.success())
}
fn acquire(asset: &Asset, directory: &Path, out: &Path) -> io::Result<()> {
    let destination = out.join(asset.name);
    if destination.exists() && checksum_ok(&destination, asset.digest)? { return Ok(()); }
    let source = directory.join(asset.name);
    if source.exists() {
        if !checksum_ok(&source, asset.digest)? { return Err(io::Error::other(format!("Incorrect SHA256 for {}", source.display()))); }
        fs::copy(source, &destination)?;
        return Ok(());
    }
    // The fetch is only for building from source. No network needed to RUN Jushot.
    // Preseed ocr-models/ for offline and Nix/sandboxed builds.
    let mirrors = [
        // The original S3 bucket started returning 403 in late 2026; the Hugging Face
        // copy is byte-identical (same SHA256), and every mirror is checksum-verified.
        format!("https://huggingface.co/lukesutor/ocrs/resolve/main/{}", asset.name),
        format!("https://github.com/baras-app/ocr-models/raw/refs/heads/main/{}", asset.name),
        format!("https://ocrs-models.s3-accelerate.amazonaws.com/{}", asset.name),
    ];
    let temporary = out.join(format!("{}.part",asset.name));
    for url in mirrors {
        let _ = fs::remove_file(&temporary);
        if fetch_file(&url, &temporary) && checksum_ok(&temporary, asset.digest).unwrap_or(false) {
            fs::rename(&temporary, &destination)?;
            return Ok(());
        }
    }
    let _ = fs::remove_file(temporary);
    Err(io::Error::other(format!(
        "Cannot download the built-in OCR model {}. Connect to the internet for the first build, or download the two verified .rten files into {} for offline builds.",
        asset.name, directory.display()
    )))
}
fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=ocr-models");
    println!("cargo:rerun-if-env-changed=JUSHOT_OCR_MODEL_DIR");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR is required"));
    fs::create_dir_all(&out)?;
    let directory = env::var_os("JUSHOT_OCR_MODEL_DIR").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ocr-models"));
    for asset in &ASSETS { acquire(asset, &directory, &out)?; }
    Ok(())
}
