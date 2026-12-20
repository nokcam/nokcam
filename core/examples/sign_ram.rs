//! Utility for packing and signing RAM data packages (spec, section 4.7).
//! Example: cargo run -p nokcam_core --example sign_ram -- <data_dir> <out_dir> <seed_hex>

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signer, SigningKey};
use flate2::Compression;
use flate2::write::GzEncoder;
use nokcam_core::ram::{PackageSpec, RamManifest};
use sha2::{Digest, Sha256};

fn collect_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_files(&path, base, out)?;
        } else {
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn pack_tar_gz(src_dir: &Path) -> io::Result<Vec<u8>> {
    let mut files = Vec::new();
    collect_files(src_dir, src_dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        for (rel, full) in files {
            let content = fs::read(&full)?;
            let mut header = tar::Header::new_gnu();
            header.set_path(&rel)?;
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, &content[..])?;
        }
        builder.finish()?;
    }
    encoder.finish()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        eprintln!("Использование: sign_ram <data_dir> <out_dir> <seed_hex_64>");
        std::process::exit(2);
    }
    let data_dir = Path::new(&args[1]);
    let out_dir = Path::new(&args[2]);
    let seed_bytes = hex::decode(&args[3])?;
    let seed: [u8; 32] = seed_bytes
        .try_into()
        .map_err(|_| "seed должен быть 32 байта")?;
    let key = SigningKey::from_bytes(&seed);

    fs::create_dir_all(out_dir)?;
    let mut packages = BTreeMap::new();

    // Each subdirectory under data/ becomes an independent package.
    for entry in fs::read_dir(data_dir)? {
        let path = entry?.path();
        if !path.is_dir() {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let archive = pack_tar_gz(&path)?;
        let archive_name = format!("{name}.tar.gz");
        fs::write(out_dir.join(&archive_name), &archive)?;
        packages.insert(
            name,
            PackageSpec {
                version: 1,
                min_core_version: "0.1.0".to_string(),
                sha256: format!("{:x}", Sha256::digest(&archive)),
                size_bytes: archive.len() as u64,
                path: archive_name,
            },
        );
    }

    let manifest = RamManifest {
        schema_version: 1,
        generated_at: "2026-12-10T00:00:00Z".to_string(),
        revoked: Vec::new(),
        packages,
    };
    let manifest_json = serde_json::to_vec_pretty(&manifest)?;
    let canonical = serde_json::to_vec(&manifest)?;
    let signature = key.sign(&canonical);

    let mut out_file = fs::File::create(out_dir.join("manifest.json"))?;
    out_file.write_all(&manifest_json)?;
    fs::write(out_dir.join("manifest.sig"), signature.to_bytes())?;
    fs::write(
        out_dir.join("public_key.hex"),
        hex::encode(&key.verifying_key().to_bytes()),
    )?;

    println!("Упаковано пакетов: {}", manifest.packages.len());
    println!(
        "Публичный ключ (hex): {}",
        hex::encode(&key.verifying_key().to_bytes())
    );
    Ok(())
}

mod hex {
    pub fn decode(s: &str) -> Result<Vec<u8>, String> {
        if s.len() % 2 != 0 {
            return Err("нечётная длина hex".to_string());
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
            .collect()
    }

    pub fn encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
