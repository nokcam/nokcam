//! Updatable RAM data manager (spec, section 4.7).
//! Signed manifest + independent packages with current → previous → baseline tiers,
//! Ed25519/SHA-256 verification before activation, path traversal protection, and version revocation.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum total unpacked package size — protection against disk exhaustion.
const MAX_UNPACKED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RamError {
    BadSignature,
    InvalidManifest(String),
    IncompatibleCore { required: String, current: String },
    Revoked { package: String, version: u64 },
    HashMismatch { package: String },
    SizeLimitExceeded,
    UnsafePath(String),
    Io(String),
}

impl std::fmt::Display for RamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadSignature => f.write_str("неверная подпись манифеста"),
            Self::InvalidManifest(m) => write!(f, "некорректный манифест: {m}"),
            Self::IncompatibleCore { required, current } => {
                write!(f, "пакет требует ядро >= {required}, текущее {current}")
            }
            Self::Revoked { package, version } => write!(f, "пакет {package}@{version} отозван"),
            Self::HashMismatch { package } => write!(f, "хеш пакета {package} не совпал"),
            Self::SizeLimitExceeded => f.write_str("превышен лимит размера пакета"),
            Self::UnsafePath(p) => write!(f, "небезопасный путь в архиве: {p}"),
            Self::Io(e) => write!(f, "ошибка ввода-вывода: {e}"),
        }
    }
}

impl From<io::Error> for RamError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

/// Description of a single data package in the manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageSpec {
    pub version: u64,
    pub min_core_version: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// Relative path of the .tar.gz archive in the data source.
    pub path: String,
}

/// Signed data manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RamManifest {
    pub schema_version: u32,
    pub generated_at: String,
    #[serde(default)]
    pub revoked: Vec<String>,
    pub packages: BTreeMap<String, PackageSpec>,
}

impl RamManifest {
    pub fn is_revoked(&self, name: &str, version: u64) -> bool {
        let tag = format!("{name}@{version}");
        self.revoked.iter().any(|r| r == &tag)
    }
}

/// Factory data bundle bundled in the APK (baseline).
#[derive(Debug, Clone, Default)]
pub struct Baseline {
    pub versions: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSource {
    Current,
    Previous,
    Baseline,
}

/// Manager for storing packages inside the app's private directory.
pub struct RamStore {
    root: PathBuf,
    public_key: VerifyingKey,
    core_version: String,
}

impl RamStore {
    pub fn new(
        root: impl Into<PathBuf>,
        public_key: VerifyingKey,
        core_version: impl Into<String>,
    ) -> Result<Self, RamError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            public_key,
            core_version: core_version.into(),
        })
    }

    /// Verify the signature and apply the manifest with a new package.
    /// Returns true if the active package version changed.
    pub fn apply_package(
        &self,
        manifest_json: &[u8],
        signature_bytes: &[u8],
        package_name: &str,
        archive_gz: &[u8],
    ) -> Result<bool, RamError> {
        let manifest = self.verify_manifest(manifest_json, signature_bytes)?;
        let spec = manifest
            .packages
            .get(package_name)
            .ok_or_else(|| RamError::InvalidManifest(format!("нет пакета {package_name}")))?;
        self.check_compatibility(spec)?;
        if manifest.is_revoked(package_name, spec.version) {
            return Err(RamError::Revoked {
                package: package_name.to_string(),
                version: spec.version,
            });
        }
        if archive_gz.len() as u64 != spec.size_bytes || sha256_hex(archive_gz) != spec.sha256 {
            return Err(RamError::HashMismatch {
                package: package_name.to_string(),
            });
        }

        let active_before = self.active_version(package_name);
        let staging = self
            .root
            .join(package_name)
            .join(format!(".staging-{}", spec.version));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;
        if let Err(e) = unpack_tar_gz(archive_gz, &staging) {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }

        let pkg_dir = self.root.join(package_name);
        let current = pkg_dir.join("current");
        let previous = pkg_dir.join("previous");
        if previous.exists() {
            fs::remove_dir_all(&previous)?;
        }
        if current.exists() {
            let old_version = self.read_marker(package_name, "current");
            fs::rename(&current, &previous)?;
            if let Some(v) = old_version {
                self.write_marker(package_name, "previous", v)?;
            }
        }
        if let Err(e) = fs::rename(&staging, &current) {
            if previous.exists() {
                let _ = fs::rename(&previous, &current);
            }
            return Err(e.into());
        }
        self.write_marker(package_name, "current", spec.version)?;
        Ok(active_before != Some(spec.version))
    }

    /// Verify the manifest: automatically roll back if the active version has been revoked.
    pub fn reconcile(&self, manifest_json: &[u8], signature_bytes: &[u8]) -> Result<(), RamError> {
        let manifest = self.verify_manifest(manifest_json, signature_bytes)?;
        for (name, spec) in &manifest.packages {
            if self.active_version(name) == Some(spec.version)
                && manifest.is_revoked(name, spec.version)
            {
                self.rollback(name)?;
            }
        }
        Ok(())
    }

    /// Rollback: swap current ↔ previous; if previous does not exist, baseline becomes active.
    pub fn rollback(&self, package_name: &str) -> Result<(), RamError> {
        let pkg_dir = self.root.join(package_name);
        let current = pkg_dir.join("current");
        let previous = pkg_dir.join("previous");
        if previous.exists() {
            let prev_version = self.read_marker(package_name, "previous");
            let curr_version = self.read_marker(package_name, "current");
            let backup = pkg_dir.join(".swap");
            if current.exists() {
                fs::rename(&current, &backup)?;
            }
            fs::rename(&previous, &current)?;
            if backup.exists() {
                fs::rename(&backup, &previous)?;
            }
            if let Some(v) = prev_version {
                self.write_marker(package_name, "current", v)?;
            }
            if let Some(v) = curr_version {
                self.write_marker(package_name, "previous", v)?;
            }
        } else {
            if current.exists() {
                fs::remove_dir_all(&current)?;
            }
            let marker = pkg_dir.join("current.version");
            if marker.exists() {
                fs::remove_file(marker)?;
            }
        }
        Ok(())
    }

    /// Which data source the core is currently using.
    pub fn active_source(&self, package_name: &str, _baseline: &Baseline) -> ActiveSource {
        if self.package_dir_if_valid(package_name, "current").is_some() {
            ActiveSource::Current
        } else if self
            .package_dir_if_valid(package_name, "previous")
            .is_some()
        {
            ActiveSource::Previous
        } else {
            ActiveSource::Baseline
        }
    }

    /// Path to the active package data directory (for reading by the core).
    pub fn active_dir(&self, package_name: &str) -> Option<PathBuf> {
        for slot in ["current", "previous"] {
            if let Some(dir) = self.package_dir_if_valid(package_name, slot) {
                return Some(dir);
            }
        }
        None
    }

    fn package_dir_if_valid(&self, package_name: &str, slot: &str) -> Option<PathBuf> {
        let dir = self.root.join(package_name).join(slot);
        if !dir.is_dir() {
            return None;
        }
        let version = self.read_marker(package_name, slot)?;
        if version > 0 { Some(dir) } else { None }
    }

    fn active_version(&self, package_name: &str) -> Option<u64> {
        self.package_dir_if_valid(package_name, "current")
            .and_then(|_| self.read_marker(package_name, "current"))
    }

    fn marker_path(&self, package_name: &str, slot: &str) -> PathBuf {
        self.root.join(package_name).join(format!("{slot}.version"))
    }

    fn write_marker(&self, package_name: &str, slot: &str, version: u64) -> Result<(), RamError> {
        let path = self.marker_path(package_name, slot);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, version.to_string())?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    fn read_marker(&self, package_name: &str, slot: &str) -> Option<u64> {
        let text = fs::read_to_string(self.marker_path(package_name, slot)).ok()?;
        text.trim().parse().ok()
    }

    fn verify_manifest(
        &self,
        json_bytes: &[u8],
        signature_bytes: &[u8],
    ) -> Result<RamManifest, RamError> {
        let sig_array: &[u8; 64] = signature_bytes
            .try_into()
            .map_err(|_| RamError::BadSignature)?;
        let signature = Signature::from_bytes(sig_array);
        self.public_key
            .verify(json_bytes, &signature)
            .map_err(|_| RamError::BadSignature)?;
        let manifest: RamManifest = serde_json::from_slice(json_bytes)
            .map_err(|e| RamError::InvalidManifest(e.to_string()))?;
        if manifest.schema_version != 1 {
            return Err(RamError::InvalidManifest("schema_version != 1".to_string()));
        }
        for (name, spec) in &manifest.packages {
            if name.contains("..") || name.contains('/') || name.contains('\\') {
                return Err(RamError::InvalidManifest(format!(
                    "опасное имя пакета {name}"
                )));
            }
            if spec.size_bytes > MAX_UNPACKED_BYTES {
                return Err(RamError::SizeLimitExceeded);
            }
        }
        Ok(manifest)
    }

    fn check_compatibility(&self, spec: &PackageSpec) -> Result<(), RamError> {
        if version_less(&self.core_version, &spec.min_core_version) {
            return Err(RamError::IncompatibleCore {
                required: spec.min_core_version.clone(),
                current: self.core_version.clone(),
            });
        }
        Ok(())
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn version_less(current: &str, required: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let a = parse(current);
    let b = parse(required);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x < y;
        }
    }
    false
}

/// Unpacks .tar.gz with protection against directory traversal, symlinks, and disk exhaustion.
fn unpack_tar_gz(archive_gz: &[u8], dest: &Path) -> Result<(), RamError> {
    let decoder = GzDecoder::new(archive_gz);
    let mut archive = tar::Archive::new(decoder);
    let mut total_bytes = 0u64;
    let mut entries = 0usize;

    for entry in archive.entries()? {
        let entry = entry?;
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err(RamError::SizeLimitExceeded);
        }
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && !entry_type.is_dir() {
            return Err(RamError::UnsafePath(
                "ссылки и спецфайлы запрещены".to_string(),
            ));
        }
        let path = entry.path()?.into_owned();
        if !is_safe_relative(&path) {
            return Err(RamError::UnsafePath(path.display().to_string()));
        }
        total_bytes += entry.header().size()?;
        if total_bytes > MAX_UNPACKED_BYTES {
            return Err(RamError::SizeLimitExceeded);
        }
        // Read the stream with a hard limit: the archive header may have lied about the size.
        let mut limited = entry.take(MAX_UNPACKED_BYTES + 1);
        let mut buf = Vec::new();
        limited.read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_UNPACKED_BYTES {
            return Err(RamError::SizeLimitExceeded);
        }
        let out_path = dest.join(&path);
        if entry_type.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(out_path, &buf)?;
        }
    }
    Ok(())
}

fn is_safe_relative(path: &Path) -> bool {
    !path.is_absolute()
        && !path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}
