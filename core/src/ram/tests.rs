use std::fs;

use ed25519_dalek::{Signer, SigningKey};
use flate2::Compression;
use flate2::write::GzEncoder;
use tempfile::TempDir;

use super::{ActiveSource, Baseline, PackageSpec, RamError, RamManifest, RamStore};

const SEED: [u8; 32] = [7u8; 32];

fn test_key() -> SigningKey {
    SigningKey::from_bytes(&SEED)
}

fn make_tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        for (path, content) in files {
            let mut header = tar::Header::new_gnu();
            header.set_path(path).unwrap();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, *content).unwrap();
        }
        builder.finish().unwrap();
    }
    encoder.finish().unwrap()
}

fn make_signed_manifest(
    key: &SigningKey,
    version: u64,
    min_core: &str,
    archive: &[u8],
    revoked: Vec<String>,
) -> (Vec<u8>, Vec<u8>) {
    let mut packages = std::collections::BTreeMap::new();
    packages.insert(
        "profiles".to_string(),
        PackageSpec {
            version,
            min_core_version: min_core.to_string(),
            sha256: {
                use sha2::{Digest, Sha256};
                Sha256::digest(archive)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect()
            },
            size_bytes: archive.len() as u64,
            path: "profiles.tar.gz".to_string(),
        },
    );
    let manifest = RamManifest {
        schema_version: 1,
        generated_at: "2026-12-10T12:00:00Z".to_string(),
        revoked,
        packages,
    };
    let json = serde_json::to_vec(&manifest).unwrap();
    let sig = key.sign(&json);
    (json, sig.to_bytes().to_vec())
}

fn store(dir: &TempDir) -> RamStore {
    RamStore::new(dir.path(), test_key().verifying_key(), "0.1.0").unwrap()
}

#[test]
fn valid_package_activates_and_previous_is_kept() {
    let dir = TempDir::new().unwrap();
    let store = store(&dir);
    let key = test_key();

    let v1 = make_tar_gz(&[("profiles/asus.json", b"{\"model\":\"P00L\"}")]);
    let (m1, s1) = make_signed_manifest(&key, 1, "0.1.0", &v1, vec![]);
    assert!(store.apply_package(&m1, &s1, "profiles", &v1).unwrap());
    assert_eq!(
        store.active_source("profiles", &Baseline::default()),
        ActiveSource::Current
    );
    let active = store.active_dir("profiles").unwrap();
    assert!(active.join("profiles/asus.json").exists());

    let v2 = make_tar_gz(&[("profiles/asus.json", b"{\"model\":\"P00L-v2\"}")]);
    let (m2, s2) = make_signed_manifest(&key, 2, "0.1.0", &v2, vec![]);
    assert!(store.apply_package(&m2, &s2, "profiles", &v2).unwrap());

    // Revoke v2 — automatic rollback to v1.
    let (m_rev, s_rev) =
        make_signed_manifest(&key, 2, "0.1.0", &v2, vec!["profiles@2".to_string()]);
    store.reconcile(&m_rev, &s_rev).unwrap();
    let content = fs::read_to_string(
        store
            .active_dir("profiles")
            .unwrap()
            .join("profiles/asus.json"),
    )
    .unwrap();
    assert!(content.contains("P00L\""));
}

#[test]
fn tampered_archive_and_wrong_key_are_rejected() {
    let dir = TempDir::new().unwrap();
    let store = store(&dir);
    let archive = make_tar_gz(&[("a.json", b"{}")]);
    let (manifest, sig) = make_signed_manifest(&test_key(), 1, "0.1.0", &archive, vec![]);

    let mut bad = archive.clone();
    bad[0] ^= 0xff;
    assert!(matches!(
        store.apply_package(&manifest, &sig, "profiles", &bad),
        Err(RamError::HashMismatch { .. })
    ));

    let wrong_key = SigningKey::from_bytes(&[9u8; 32]);
    let (m2, s2) = make_signed_manifest(&wrong_key, 1, "0.1.0", &archive, vec![]);
    assert_eq!(
        store.apply_package(&m2, &s2, "profiles", &archive),
        Err(RamError::BadSignature)
    );
    assert_eq!(
        store.active_source("profiles", &Baseline::default()),
        ActiveSource::Baseline
    );
}

#[test]
fn incompatible_core_version_is_rejected() {
    let dir = TempDir::new().unwrap();
    let store = store(&dir);
    let archive = make_tar_gz(&[("a.json", b"{}")]);
    let (m, s) = make_signed_manifest(&test_key(), 1, "0.3.0", &archive, vec![]);
    assert!(matches!(
        store.apply_package(&m, &s, "profiles", &archive),
        Err(RamError::IncompatibleCore { .. })
    ));
}

#[test]
fn path_traversal_entry_is_blocked() {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        let mut header = tar::Header::new_gnu();
        // Bypass set_path validation by writing a raw name with ../ directly into the header.
        header.as_mut_bytes()[..11].copy_from_slice(b"../evil.txt");
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, &b"evil"[..]).unwrap();
        builder.finish().unwrap();
    }
    let archive = encoder.finish().unwrap();
    let dir = TempDir::new().unwrap();
    let store = store(&dir);
    let (m, s) = make_signed_manifest(&test_key(), 1, "0.1.0", &archive, vec![]);
    assert!(matches!(
        store.apply_package(&m, &s, "profiles", &archive),
        Err(RamError::UnsafePath(_))
    ));
}

#[test]
fn manual_rollback_swaps_current_and_previous() {
    let dir = TempDir::new().unwrap();
    let store = store(&dir);
    let key = test_key();
    for v in [1u64, 2] {
        let archive = make_tar_gz(&[("v.txt", format!("{v}").as_bytes())]);
        let (m, s) = make_signed_manifest(&key, v, "0.1.0", &archive, vec![]);
        store.apply_package(&m, &s, "profiles", &archive).unwrap();
    }
    store.rollback("profiles").unwrap();
    let text = fs::read_to_string(store.active_dir("profiles").unwrap().join("v.txt")).unwrap();
    assert_eq!(text, "1");
    // A second rollback restores v2 (swapped back).
    store.rollback("profiles").unwrap();
    let text2 = fs::read_to_string(store.active_dir("profiles").unwrap().join("v.txt")).unwrap();
    assert_eq!(text2, "2");
}
