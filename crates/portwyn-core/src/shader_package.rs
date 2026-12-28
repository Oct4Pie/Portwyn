//! Signed, uncompressed shader bundles. No archive extractor or host replay.
//! The only installable paths are recordings and content-addressed AIR cache
//! entries. Metal archives are omitted from portable packages.
use crate::title_key::{Store, TitleKey};
use crate::{RuntimeManifestSignature, decode_manifest_public_key};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io::{Read, Seek, SeekFrom},
};

pub const KEY_ID: &str = "portwyn-shaders-1";
pub const PUBLIC_KEY: &str = include_str!("../../../config/shader-signing.pub");
pub const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
pub const MAX_MANIFEST: usize = 1024 * 1024;
pub const MAX_FILES: usize = 65536;
/// One piece of a piece-addressed package (a recording or one AIR entry).
pub const MAX_OBJECT: u64 = 1024 * 1024 * 1024;
/// All pieces of one piece-addressed package; storage checks still apply.
pub const MAX_PIECED: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_CHUNKS: usize = 4096;
pub const CHUNK_MAGIC: &[u8; 8] = b"PWYSCHK1";
pub const MAGIC: &[u8; 8] = b"PWYSHDR1";

/// Schema of documents whose keys are all Steam titles in the v1
/// `steam_app_id` form. Older apps read only this.
pub const SCHEMA_STEAM: u32 = 1;
/// Schema of documents that may carry store keys (`store`, `store_app_id`).
pub const SCHEMA_STORES: u32 = 2;

/// Steam keeps the v1 `steam_app_id` form in every shader document, guest
/// handoff and local state name, so signed packages, indices and installed
/// state stay byte-identical. The one place that choice is made.
#[must_use]
pub fn legacy_app_id(title: &TitleKey) -> Option<u32> {
    title.steam_app_id()
}
/// A v1 map key (`"570"`) back to its title.
#[must_use]
pub fn legacy_title(app_id: &str) -> Option<TitleKey> {
    TitleKey::steam(app_id.parse().ok()?).filter(|t| t.store_app_id() == app_id)
}
/// Name for local per-title records: the bare app ID for Steam, otherwise
/// the canonical title ID.
#[must_use]
pub fn local_stem(title: &TitleKey) -> String {
    legacy_app_id(title).map_or_else(|| title.title_id(), |id| id.to_string())
}
/// File name stem for local per-title records: [`local_stem`] for Steam,
/// otherwise the case-stable [`TitleKey::file_name`].
#[must_use]
pub fn local_file_stem(title: &TitleKey) -> String {
    legacy_app_id(title).map_or_else(|| title.file_name(), |id| id.to_string())
}
/// Lowest schema that can carry every key; writers use this.
pub fn schema_version_for<'a>(keys: impl IntoIterator<Item = &'a PackageKey>) -> u32 {
    if keys.into_iter().all(|k| legacy_app_id(&k.title).is_some()) {
        SCHEMA_STEAM
    } else {
        SCHEMA_STORES
    }
}
fn schema_accepts(schema: u32, key: &PackageKey) -> bool {
    schema == SCHEMA_STORES || (schema == SCHEMA_STEAM && legacy_app_id(&key.title).is_some())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "KeyWire", into = "KeyWire")]
pub struct PackageKey {
    /// Store, app ID and the build the package was prepared for.
    pub title: TitleKey,
    pub route: String,
    pub codegen_identity: String,
    pub converter_sha256: String,
    pub translator_revision: String,
    pub venus_revision: String,
    pub transport_revision: String,
    pub device_profile_sha256: String,
    /// Binds the entire guest component/patch bundle, in addition to revisions.
    pub runtime_sha256: String,
}
/// v1: `steam_app_id`, `build_id`, …; v2: `store`, `store_app_id`,
/// `build_id`, …. Field order keeps v1 output unchanged.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyWire {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steam_app_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store: Option<Store>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    store_app_id: Option<String>,
    build_id: String,
    route: String,
    codegen_identity: String,
    converter_sha256: String,
    translator_revision: String,
    venus_revision: String,
    transport_revision: String,
    device_profile_sha256: String,
    runtime_sha256: String,
}
impl TryFrom<KeyWire> for PackageKey {
    type Error = &'static str;
    fn try_from(w: KeyWire) -> Result<Self, Self::Error> {
        let title = match (w.steam_app_id, w.store, w.store_app_id) {
            (Some(id), None, None) => TitleKey::steam(id),
            (None, Some(store), Some(id)) => TitleKey::new(store, &id),
            _ => return Err("ambiguous shader title"),
        }
        .ok_or("invalid shader title")?
        .with_build(&w.build_id)
        .ok_or("invalid game build")?;
        Ok(Self {
            title,
            route: w.route,
            codegen_identity: w.codegen_identity,
            converter_sha256: w.converter_sha256,
            translator_revision: w.translator_revision,
            venus_revision: w.venus_revision,
            transport_revision: w.transport_revision,
            device_profile_sha256: w.device_profile_sha256,
            runtime_sha256: w.runtime_sha256,
        })
    }
}
impl From<PackageKey> for KeyWire {
    fn from(k: PackageKey) -> Self {
        let legacy = legacy_app_id(&k.title);
        Self {
            steam_app_id: legacy,
            store: legacy.is_none().then(|| k.title.store()),
            store_app_id: legacy.is_none().then(|| k.title.store_app_id().to_owned()),
            build_id: k.title.build().unwrap_or_default().to_owned(),
            route: k.route,
            codegen_identity: k.codegen_identity,
            converter_sha256: k.converter_sha256,
            translator_revision: k.translator_revision,
            venus_revision: k.venus_revision,
            transport_revision: k.transport_revision,
            device_profile_sha256: k.device_profile_sha256,
            runtime_sha256: k.runtime_sha256,
        }
    }
}
fn hex(value: &str, count: usize) -> bool {
    value.len() == count
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl PackageKey {
    /// The recorded game build.
    #[must_use]
    pub fn build_id(&self) -> &str {
        self.title.build().unwrap_or_default()
    }
    /// # Errors
    /// Rejects titles that stay on the Mac, keys without a build, routes
    /// outside the first supported production families and malformed
    /// component identities, rather than guessing a match.
    pub fn validate(&self) -> Result<()> {
        ensure!(self.title.shareable(), "invalid title");
        ensure!(self.title.build().is_some(), "invalid game build");
        ensure!(
            matches!(
                self.route.as_str(),
                "dxvk-kosmickrisp" | "vkd3d-proton-kosmickrisp" | "venus-kosmickrisp"
            ),
            "unsupported shader route"
        );
        ensure!(
            [
                &self.codegen_identity,
                &self.converter_sha256,
                &self.device_profile_sha256,
                &self.runtime_sha256
            ]
            .iter()
            .all(|s| hex(s, 64)),
            "invalid shader identity"
        );
        ensure!(
            [
                &self.translator_revision,
                &self.venus_revision,
                &self.transport_revision
            ]
            .iter()
            .all(|s| hex(s, 40)),
            "invalid component revision"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub schema_version: u32,
    pub document_type: String,
    pub key: PackageKey,
    pub pipeline_count: u32,
    pub files: Vec<PackageFile>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub key: PackageKey,
    pub size: u64,
    pub sha256: String,
    pub pipeline_count: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageIndex {
    pub schema_version: u32,
    pub document_type: String,
    pub packages: Vec<IndexEntry>,
}
/// A package published as separate content-addressed pieces. The manifest is
/// the same signed document a whole package carries in its header.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedEntry {
    pub key: PackageKey,
    /// SHA-256 of the signed manifest piece.
    pub manifest: String,
    pub size: u64,
    pub pipeline_count: u32,
    /// GPU family the curator prepared on, for example `apple10`.
    pub gpu_family: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChunkRef {
    pub sha256: String,
    pub size: u64,
    pub files: u32,
}
/// Signed list of pieces. Updates append chunks of new AIR entries, and the
/// recording grows by appending, so a player fetches only what is new.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedManifest {
    pub schema_version: u32,
    pub document_type: String,
    pub key: PackageKey,
    pub pipeline_count: u32,
    pub recording: Vec<PackageFile>,
    pub chunks: Vec<ChunkRef>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChunkHeader {
    files: Vec<PackageFile>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PiecedIndex {
    pub schema_version: u32,
    pub document_type: String,
    /// Repeats the envelope's key ID inside the signed bytes.
    pub key_id: String,
    /// UTC, `YYYY-MM-DDTHH:MM:SSZ`. An index past it is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    pub packages: Vec<PiecedEntry>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedDocument {
    pub schema_version: u32,
    pub key_id: String,
    pub payload: String,
    pub signature: String,
}

/// Verify exact payload bytes before parsing any key, size or file path.
/// # Errors
/// Rejects unsigned, malformed, oversized, foreign-key or mis-signed documents.
pub fn verify_document(bytes: &[u8], public_key: &str) -> Result<Vec<u8>> {
    ensure!(bytes.len() <= MAX_MANIFEST * 2, "signed document too large");
    let envelope: SignedDocument = serde_json::from_slice(bytes)?;
    ensure!(
        envelope.payload.len() <= MAX_MANIFEST * 4 / 3 + 4,
        "payload too large"
    );
    let payload = STANDARD.decode(envelope.payload)?;
    ensure!(payload.len() <= MAX_MANIFEST, "payload too large");
    RuntimeManifestSignature {
        schema_version: envelope.schema_version,
        key_id: envelope.key_id,
        signature: envelope.signature,
    }
    .verify(&payload, KEY_ID, &decode_manifest_public_key(public_key)?)?;
    Ok(payload)
}

/// # Errors
/// Rejects any invalid entry, excessive count, duplicate package or wrong document.
pub fn verify_index(bytes: &[u8], public_key: &str) -> Result<PackageIndex> {
    let index: PackageIndex = serde_json::from_slice(&verify_document(bytes, public_key)?)?;
    ensure!(
        (SCHEMA_STEAM..=SCHEMA_STORES).contains(&index.schema_version)
            && index.document_type == "shader-index",
        "wrong shader index"
    );
    ensure!(index.packages.len() <= 2000, "too many shader packages");
    let mut seen = BTreeSet::new();
    for p in &index.packages {
        ensure!(
            schema_accepts(index.schema_version, &p.key),
            "wrong shader index"
        );
        p.key.validate()?;
        ensure!(
            p.size > 12
                && p.size <= MAX_PACKAGE
                && hex(&p.sha256, 64)
                && seen.insert(p.sha256.clone()),
            "invalid shader entry"
        );
    }
    Ok(index)
}

/// # Errors
/// Rejects any invalid entry, excessive count, duplicate manifest, wrong
/// document or expired index.
pub fn verify_pieced_index(bytes: &[u8], public_key: &str) -> Result<PiecedIndex> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    verify_pieced_index_at(bytes, public_key, now)
}
fn verify_pieced_index_at(bytes: &[u8], public_key: &str, now: u64) -> Result<PiecedIndex> {
    let index: PiecedIndex = serde_json::from_slice(&verify_document(bytes, public_key)?)?;
    ensure!(
        (SCHEMA_STEAM..=SCHEMA_STORES).contains(&index.schema_version)
            && index.document_type == "shader-index-v2"
            && index.key_id == KEY_ID,
        "wrong shader index"
    );
    ensure!(
        index
            .expires
            .as_deref()
            .is_none_or(|e| utc_seconds(e).is_some_and(|t| t > now)),
        "shader index expired"
    );
    ensure!(index.packages.len() <= 2000, "too many shader packages");
    let mut seen = BTreeSet::new();
    for p in &index.packages {
        ensure!(
            schema_accepts(index.schema_version, &p.key),
            "wrong shader index"
        );
        p.key.validate()?;
        ensure!(
            p.size > 0
                && p.size <= MAX_PIECED
                && p.pipeline_count > 0
                && hex(&p.manifest, 64)
                && valid_gpu_family(&p.gpu_family)
                && seen.insert(p.manifest.clone()),
            "invalid shader entry"
        );
    }
    Ok(index)
}

/// Seconds since the Unix epoch for `YYYY-MM-DDTHH:MM:SSZ`.
#[must_use]
pub fn utc_seconds(text: &str) -> Option<u64> {
    let shape = text.len() == 20
        && text.bytes().enumerate().all(|(i, c)| match i {
            4 | 7 => c == b'-',
            10 => c == b'T',
            13 | 16 => c == b':',
            19 => c == b'Z',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    let field = |at: usize, len: usize| text[at..at + len].parse::<u64>().ok();
    let (year, month, day) = (field(0, 4)?, field(5, 2)?, field(8, 2)?);
    let (hour, minute, second) = (field(11, 2)?, field(14, 2)?, field(17, 2)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if year < 1970 || day == 0 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days from civil date (Hinnant).
    let shifted = if month <= 2 { year - 1 } else { year };
    let (era, of_era) = (shifted / 400, shifted % 400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

#[must_use]
pub fn valid_gpu_family(family: &str) -> bool {
    family
        .strip_prefix("apple")
        .is_some_and(|n| (1..=2).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

fn check_manifest(
    manifest: &PackageManifest,
    expected: &PackageKey,
    member_limit: u64,
) -> Result<()> {
    ensure!(
        schema_accepts(manifest.schema_version, &manifest.key)
            && manifest.document_type == "shader-package"
            && &manifest.key == expected,
        "shader key mismatch"
    );
    manifest.key.validate()?;
    ensure!(
        !manifest.files.is_empty() && manifest.files.len() <= MAX_FILES,
        "invalid member count"
    );
    let mut paths = BTreeSet::new();
    for file in &manifest.files {
        ensure!(
            valid_path(&file.path)
                && paths.insert(&file.path)
                && hex(&file.sha256, 64)
                && file.size > 0
                && file.size <= member_limit,
            "invalid member"
        );
    }
    Ok(())
}

/// Verify a signed piece-addressed manifest. Recording files and chunks are
/// verified against these hashes as they arrive.
/// # Errors
/// Rejects bad signatures, key mismatches, unsafe paths and oversized pieces.
pub fn verify_pieced_manifest(
    signed: &[u8],
    expected: &PackageKey,
    public_key: &str,
) -> Result<PiecedManifest> {
    let manifest: PiecedManifest = serde_json::from_slice(&verify_document(signed, public_key)?)?;
    ensure!(
        schema_accepts(manifest.schema_version, &manifest.key)
            && manifest.document_type == "shader-package-v2"
            && &manifest.key == expected
            && manifest.pipeline_count > 0,
        "shader key mismatch"
    );
    manifest.key.validate()?;
    let names: Vec<String> = ["profile.json", "complete.json", "recording.foz"]
        .iter()
        .map(|n| format!("recordings/{}/{n}", expected.device_profile_sha256))
        .collect();
    ensure!(
        manifest.recording.len() == 3
            && manifest.recording.iter().zip(&names).all(|(f, n)| {
                &f.path == n && hex(&f.sha256, 64) && f.size > 0 && f.size <= MAX_OBJECT
            }),
        "invalid recording pieces"
    );
    let mut seen = BTreeSet::new();
    ensure!(
        manifest.chunks.len() <= MAX_CHUNKS
            && manifest.chunks.iter().all(|c| {
                hex(&c.sha256, 64)
                    && c.size > 12
                    && c.size <= MAX_PACKAGE
                    && c.files > 0
                    && seen.insert(c.sha256.clone())
            }),
        "invalid shader chunks"
    );
    let total = manifest.recording.iter().map(|f| f.size).sum::<u64>()
        + manifest.chunks.iter().map(|c| c.size).sum::<u64>();
    ensure!(total <= MAX_PIECED, "shader package too large");
    Ok(manifest)
}

/// Read a verified chunk's header. The caller has already checked the whole
/// chunk's hash against the signed manifest; each file's hash is checked as
/// it is installed. Returns files with their data offsets.
/// # Errors
/// Rejects unknown formats, unsafe or duplicate paths and size mismatches.
pub fn chunk_files<R: Read + Seek>(reader: &mut R, files: u32) -> Result<Vec<(PackageFile, u64)>> {
    let length = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    let mut header = [0u8; 12];
    reader.read_exact(&mut header)?;
    ensure!(&header[..8] == CHUNK_MAGIC, "unknown chunk format");
    let size = u32::from_le_bytes(header[8..12].try_into()?) as usize;
    ensure!(size <= MAX_MANIFEST * 2, "chunk header too large");
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    let list: ChunkHeader = serde_json::from_slice(&bytes)?;
    ensure!(
        list.files.len() == files as usize
            && !list.files.is_empty()
            && list.files.len() <= MAX_FILES,
        "chunk file count mismatch"
    );
    let mut at = 12 + size as u64;
    let mut paths = BTreeSet::new();
    let mut out = Vec::with_capacity(list.files.len());
    for file in list.files {
        ensure!(
            file.path.starts_with("air/")
                && valid_path(&file.path)
                && paths.insert(file.path.clone())
                && hex(&file.sha256, 64)
                && file.size > 0,
            "invalid chunk file"
        );
        let end = at.checked_add(file.size).context("chunk too large")?;
        out.push((file, at));
        at = end;
    }
    ensure!(at == length, "chunk length mismatch");
    Ok(out)
}

/// A package never supplies absolute paths, links, executable files, caches
/// belonging to another store, or arbitrary directory names.
#[must_use]
pub fn valid_path(path: &str) -> bool {
    let parts: Vec<_> = path.split('/').collect();
    match parts.as_slice() {
        ["recordings", profile, name] => {
            hex(profile, 64) && matches!(*name, "profile.json" | "complete.json" | "recording.foz")
        }
        ["air", "mesa_shader_cache", prefix, key] => hex(prefix, 2) && hex(key, 62),
        _ => false,
    }
}

/// Verify every byte with bounded storage; returns data offsets for installation.
/// This format has no compression, links, sparse members or archive metadata.
/// # Errors
/// Rejects truncation, trailing bytes, duplicates, unsafe paths, key mismatches,
/// oversized members, bad signatures and altered content. No files are written.
pub fn verify_package<R: Read + Seek>(
    reader: &mut R,
    expected: &PackageKey,
    public_key: &str,
) -> Result<(PackageManifest, Vec<u64>)> {
    let length = reader.seek(SeekFrom::End(0))?;
    ensure!(
        length <= MAX_PACKAGE && length > 12,
        "invalid package length"
    );
    reader.rewind()?;
    let mut header = [0u8; 12];
    reader.read_exact(&mut header)?;
    ensure!(&header[..8] == MAGIC, "unknown package format");
    let size = u32::from_le_bytes(header[8..12].try_into()?) as usize;
    ensure!(size <= MAX_MANIFEST * 2, "manifest too large");
    let mut signed = vec![0; size];
    reader.read_exact(&mut signed)?;
    let manifest: PackageManifest = serde_json::from_slice(&verify_document(&signed, public_key)?)?;
    check_manifest(&manifest, expected, MAX_PACKAGE)?;
    let mut offsets = Vec::new();
    let mut buffer = vec![0u8; 65536];
    for file in &manifest.files {
        let at = reader.stream_position()?;
        ensure!(
            file.size > 0
                && file.size <= MAX_PACKAGE
                && at.checked_add(file.size).is_some_and(|end| end <= length),
            "member too large"
        );
        offsets.push(at);
        let mut hash = Sha256::new();
        let mut remaining = file.size;
        while remaining > 0 {
            let count = usize::try_from(remaining.min(buffer.len() as u64))?;
            reader.read_exact(&mut buffer[..count])?;
            hash.update(&buffer[..count]);
            remaining -= count as u64;
        }
        ensure!(
            format!("{:x}", hash.finalize()) == file.sha256,
            "member hash mismatch"
        );
    }
    ensure!(
        reader.stream_position()? == length,
        "trailing package bytes"
    );
    Ok((manifest, offsets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    fn signed(payload: &[u8]) -> (Vec<u8>, String) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let signature = RuntimeManifestSignature::sign(payload, KEY_ID, &key);
        let envelope = SignedDocument {
            schema_version: 1,
            key_id: KEY_ID.into(),
            payload: STANDARD.encode(payload),
            signature: signature.signature,
        };
        (
            serde_json::to_vec(&envelope).unwrap(),
            crate::encode_manifest_public_key(&key.verifying_key()),
        )
    }
    fn steam_key() -> PackageKey {
        PackageKey {
            title: TitleKey::steam(570).unwrap().with_build("123").unwrap(),
            route: "dxvk-kosmickrisp".into(),
            codegen_identity: "a".repeat(64),
            converter_sha256: "b".repeat(64),
            translator_revision: "c".repeat(40),
            venus_revision: "d".repeat(40),
            transport_revision: "e".repeat(40),
            device_profile_sha256: "f".repeat(64),
            runtime_sha256: "1".repeat(64),
        }
    }
    #[test]
    fn signatures_strict_documents_and_path_boundaries() {
        let (bytes, key) =
            signed(br#"{"schema_version":1,"document_type":"shader-index","packages":[]}"#);
        assert!(verify_index(&bytes, &key).unwrap().packages.is_empty());
        assert!(verify_index(&bytes, PUBLIC_KEY).is_err());
        let mut bad: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bad["payload"] = STANDARD.encode(b"wrong").into();
        assert!(verify_index(&serde_json::to_vec(&bad).unwrap(), &key).is_err());
        assert!(verify_index(&vec![0; MAX_MANIFEST * 2 + 1], &key).is_err());
        for p in [
            "../file",
            "/air/file",
            "air/../../file",
            "recordings/a/profile.json",
            "air/mesa_shader_cache/index",
            "air/mesa_shader_cache/aa/../b",
            "recordings/link",
        ] {
            assert!(!valid_path(p), "{p}");
        }
        assert!(valid_path(&format!(
            "air/mesa_shader_cache/aa/{}",
            "a".repeat(62)
        )));
    }

    #[test]
    fn package_stream_binds_key_paths_sizes_hashes_and_end() {
        let key = steam_key();
        let data = b"AIR bytes";
        let file = PackageFile {
            path: format!("air/mesa_shader_cache/aa/{}", "b".repeat(62)),
            size: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        };
        let mut manifest = PackageManifest {
            schema_version: 1,
            document_type: "shader-package".into(),
            key: key.clone(),
            pipeline_count: 1,
            files: vec![file],
        };
        let bundle = |manifest: &PackageManifest, tail: &[u8]| {
            let (signed, public) = signed(&serde_json::to_vec(manifest).unwrap());
            let mut bytes = MAGIC.to_vec();
            bytes.extend(u32::try_from(signed.len()).unwrap().to_le_bytes());
            bytes.extend(signed);
            bytes.extend(tail);
            (bytes, public)
        };
        let (bytes, public) = bundle(&manifest, data);
        let (read, offsets) =
            verify_package(&mut std::io::Cursor::new(&bytes), &key, &public).unwrap();
        assert_eq!(read.files.len(), 1);
        assert_eq!(&bytes[usize::try_from(offsets[0]).unwrap()..], data);
        let mut wrong = key.clone();
        wrong.title = wrong.title.with_build("456").unwrap();
        assert!(verify_package(&mut std::io::Cursor::new(&bytes), &wrong, &public).is_err());
        for tail in [
            b"AIR byte!".as_slice(),
            b"AIR bytes trailing".as_slice(),
            b"AIR".as_slice(),
        ] {
            let (bytes, public) = bundle(&manifest, tail);
            assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
        }
        manifest.files[0].path = "../outside".into();
        let (bytes, public) = bundle(&manifest, data);
        assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
        manifest.files[0].path = format!("air/mesa_shader_cache/aa/{}", "b".repeat(62));
        manifest.files.push(manifest.files[0].clone());
        let (bytes, public) = bundle(&manifest, &[data.as_slice(), data.as_slice()].concat());
        assert!(verify_package(&mut std::io::Cursor::new(bytes), &key, &public).is_err());
    }

    #[test]
    fn pieced_index_and_manifest_bind_keys_families_and_member_bounds() {
        let key = steam_key();
        let entry = |family: &str, manifest: &str| PiecedEntry {
            key: key.clone(),
            manifest: manifest.into(),
            size: 9,
            pipeline_count: 1,
            gpu_family: family.into(),
        };
        let index = |packages: Vec<PiecedEntry>| {
            signed(
                &serde_json::to_vec(&PiecedIndex {
                    schema_version: 1,
                    document_type: "shader-index-v2".into(),
                    key_id: KEY_ID.into(),
                    expires: None,
                    packages,
                })
                .unwrap(),
            )
        };
        let (bytes, public) = index(vec![entry("apple10", &"2".repeat(64))]);
        assert_eq!(
            verify_pieced_index(&bytes, &public).unwrap().packages.len(),
            1
        );
        for bad in [
            vec![entry("m5", &"2".repeat(64))],
            vec![entry("apple10", "short")],
            vec![
                entry("apple10", &"2".repeat(64)),
                entry("apple9", &"2".repeat(64)),
            ],
        ] {
            let (bytes, public) = index(bad);
            assert!(verify_pieced_index(&bytes, &public).is_err());
        }
        // The whole-package index is a different document and can't stand in.
        let (old, public) =
            signed(br#"{"schema_version":1,"document_type":"shader-index","packages":[]}"#);
        assert!(verify_pieced_index(&old, &public).is_err());
        let piece = |name: &str, size: u64| PackageFile {
            path: format!("recordings/{}/{name}", "f".repeat(64)),
            size,
            sha256: "3".repeat(64),
        };
        let mut manifest = PiecedManifest {
            schema_version: 1,
            document_type: "shader-package-v2".into(),
            key: key.clone(),
            pipeline_count: 1,
            recording: vec![
                piece("profile.json", 10),
                piece("complete.json", 10),
                piece("recording.foz", MAX_PACKAGE + 1),
            ],
            chunks: vec![ChunkRef {
                sha256: "4".repeat(64),
                size: 100,
                files: 1,
            }],
        };
        let sign = |m: &PiecedManifest| signed(&serde_json::to_vec(m).unwrap());
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_ok());
        let mut wrong = key.clone();
        wrong.route = "venus-kosmickrisp".into();
        assert!(verify_pieced_manifest(&bytes, &wrong, &public).is_err());
        manifest.recording[2].size = MAX_OBJECT + 1;
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
        manifest.recording[2].size = 10;
        manifest.recording.swap(0, 1);
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
        manifest.recording.swap(0, 1);
        manifest.chunks.push(manifest.chunks[0].clone());
        let (bytes, public) = sign(&manifest);
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
    }

    #[test]
    fn steam_keys_keep_the_v1_form_and_store_keys_need_schema_2() {
        // A v1 key as older apps and the curator write it.
        let v1 = serde_json::to_string(&serde_json::json!({
            "steam_app_id":570,"build_id":"123","route":"dxvk-kosmickrisp",
            "codegen_identity":"a".repeat(64),"converter_sha256":"b".repeat(64),
            "translator_revision":"c".repeat(40),"venus_revision":"d".repeat(40),
            "transport_revision":"e".repeat(40),"device_profile_sha256":"f".repeat(64),
            "runtime_sha256":"1".repeat(64)}))
        .unwrap();
        let key: PackageKey = serde_json::from_str(&v1).unwrap();
        assert_eq!(key, steam_key());
        assert_eq!(key.build_id(), "123");
        let written = serde_json::to_value(&key).unwrap();
        assert_eq!(
            written,
            serde_json::from_str::<serde_json::Value>(&v1).unwrap()
        );
        assert!(written.get("store").is_none());
        assert_eq!(local_stem(&key.title), "570");
        assert_eq!(local_file_stem(&key.title), "570");
        assert_eq!(schema_version_for([&key]), SCHEMA_STEAM);
        // The store form of the same Steam title reads as the same key.
        let mut store_form = written.clone();
        let object = store_form.as_object_mut().unwrap();
        object.remove("steam_app_id");
        object.insert("store".into(), "steam".into());
        object.insert("store_app_id".into(), "570".into());
        assert_eq!(
            serde_json::from_value::<PackageKey>(store_form).unwrap(),
            key
        );
        // Epic: store form, version builds, canonical title ID locally.
        let epic = epic_key();
        epic.validate().unwrap();
        let wire = serde_json::to_value(&epic).unwrap();
        assert_eq!(wire["store"], "epic");
        assert_eq!(wire["store_app_id"], "Sugar");
        assert_eq!(wire["build_id"], "1.0.3+CL-12");
        assert!(wire.get("steam_app_id").is_none());
        assert_eq!(
            serde_json::from_value::<PackageKey>(wire.clone()).unwrap(),
            epic
        );
        assert_eq!(local_stem(&epic.title), "epic-Sugar");
        assert_eq!(local_file_stem(&epic.title), "epic-+sugar");
        assert_eq!(schema_version_for([&key, &epic]), SCHEMA_STORES);
        // Both forms at once, neither, or an unsafe ID are refused.
        let mut both = wire.clone();
        both["steam_app_id"] = 570.into();
        let mut neither = wire.clone();
        neither.as_object_mut().unwrap().remove("store");
        let mut traversal = wire.clone();
        traversal["store_app_id"] = "../x".into();
        let mut local = wire.clone();
        local["store"] = "local".into();
        local["store_app_id"] = "a".repeat(64).into();
        for bad in [both, neither, traversal, local] {
            assert!(serde_json::from_value::<PackageKey>(bad).is_err());
        }
        // Spacewar parses (old documents) but is never valid.
        let mut spacewar = key.clone();
        spacewar.title = TitleKey::steam(480).unwrap().with_build("1").unwrap();
        assert!(spacewar.validate().is_err());
        let mut unbuilt = key.clone();
        unbuilt.title = TitleKey::steam(570).unwrap();
        assert!(unbuilt.validate().is_err());
    }
    fn epic_key() -> PackageKey {
        PackageKey {
            title: TitleKey::parse("epic-Sugar")
                .unwrap()
                .with_build("1.0.3+CL-12")
                .unwrap(),
            ..steam_key()
        }
    }
    #[test]
    fn schema_1_documents_carry_only_steam_keys() {
        let key = steam_key();
        let epic = epic_key();
        let mut spacewar = key.clone();
        spacewar.title = TitleKey::steam(480).unwrap().with_build("1").unwrap();
        let index = |schema: u32, key: &PackageKey| {
            signed(
                &serde_json::to_vec(&PiecedIndex {
                    schema_version: schema,
                    document_type: "shader-index-v2".into(),
                    key_id: KEY_ID.into(),
                    expires: None,
                    packages: vec![PiecedEntry {
                        key: key.clone(),
                        manifest: "2".repeat(64),
                        size: 9,
                        pipeline_count: 1,
                        gpu_family: "apple10".into(),
                    }],
                })
                .unwrap(),
            )
        };
        for (schema, title, ok) in [
            (1, &key, true),
            (2, &key, true),
            (1, &epic, false),
            (2, &epic, true),
            (3, &key, false),
        ] {
            let (bytes, public) = index(schema, title);
            assert_eq!(verify_pieced_index(&bytes, &public).is_ok(), ok, "{schema}");
        }
        let (bytes, public) = index(2, &spacewar);
        assert!(verify_pieced_index(&bytes, &public).is_err());
        let piece = |name: &str| PackageFile {
            path: format!("recordings/{}/{name}", "f".repeat(64)),
            size: 10,
            sha256: "3".repeat(64),
        };
        let manifest = |schema: u32| PiecedManifest {
            schema_version: schema,
            document_type: "shader-package-v2".into(),
            key: epic.clone(),
            pipeline_count: 1,
            recording: ["profile.json", "complete.json", "recording.foz"]
                .map(piece)
                .to_vec(),
            chunks: vec![],
        };
        let (bytes, public) = signed(&serde_json::to_vec(&manifest(2)).unwrap());
        assert!(verify_pieced_manifest(&bytes, &epic, &public).is_ok());
        assert!(verify_pieced_manifest(&bytes, &key, &public).is_err());
        let (bytes, public) = signed(&serde_json::to_vec(&manifest(1)).unwrap());
        assert!(verify_pieced_manifest(&bytes, &epic, &public).is_err());
        // Whole-package index: same rule.
        let whole = |schema: u32, key: &PackageKey| {
            signed(
                &serde_json::to_vec(&PackageIndex {
                    schema_version: schema,
                    document_type: "shader-index".into(),
                    packages: vec![IndexEntry {
                        key: key.clone(),
                        size: 100,
                        sha256: "2".repeat(64),
                        pipeline_count: 1,
                    }],
                })
                .unwrap(),
            )
        };
        let (bytes, public) = whole(1, &key);
        assert!(verify_index(&bytes, &public).is_ok());
        let (bytes, public) = whole(1, &epic);
        assert!(verify_index(&bytes, &public).is_err());
        let (bytes, public) = whole(2, &epic);
        assert!(verify_index(&bytes, &public).is_ok());
    }

    #[test]
    fn pieced_index_signs_its_key_id_and_expires() {
        let index = |extra: serde_json::Value| {
            let mut doc = serde_json::json!({"schema_version":1,"document_type":"shader-index-v2","key_id":KEY_ID,"packages":[]});
            for (k, v) in extra.as_object().unwrap() {
                doc[k] = v.clone();
            }
            if doc["key_id"].is_null() {
                doc.as_object_mut().unwrap().remove("key_id");
            }
            signed(&serde_json::to_vec(&doc).unwrap())
        };
        let now = utc_seconds("2026-12-16T12:00:00Z").unwrap();
        let check = |extra| {
            let (bytes, public) = index(extra);
            verify_pieced_index_at(&bytes, &public, now).is_ok()
        };
        assert!(check(serde_json::json!({})));
        assert!(check(serde_json::json!({"expires":"2027-01-15T12:00:00Z"})));
        for bad in [
            serde_json::json!({"expires":"2026-12-16T12:00:00Z"}),
            serde_json::json!({"expires":"2026-12-01T00:00:00Z"}),
            serde_json::json!({"expires":"2027-01-15"}),
            serde_json::json!({"expires":"2027-02-30T00:00:00Z"}),
            serde_json::json!({"key_id":"other-key"}),
            serde_json::json!({"key_id":null}),
        ] {
            assert!(!check(bad.clone()), "{bad}");
        }
        assert_eq!(utc_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(utc_seconds("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(utc_seconds("2024-02-29T23:59:59Z"), Some(1_709_251_199));
        assert_eq!(utc_seconds("2026-12-16T12:34:56Z"), Some(1_797_424_496));
        for bad in [
            "2023-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-12-16T24:00:00Z",
            "2026-12-16 12:34:56Z",
            "+026-12-16T12:34:56Z",
            "1969-12-31T23:59:59Z",
        ] {
            assert_eq!(utc_seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn chunk_files_bind_paths_counts_and_lengths() {
        // Chunks: a header, then each AIR file in order, nothing else.
        let chunk = |files: &[(&str, &[u8])], tail: &[u8]| {
            let list: Vec<_> = files
                .iter()
                .map(|(path, data)| serde_json::json!({"path":path,"size":data.len(),"sha256":format!("{:x}", Sha256::digest(data))}))
                .collect();
            let header = serde_json::to_vec(&serde_json::json!({ "files": list })).unwrap();
            let mut bytes = CHUNK_MAGIC.to_vec();
            bytes.extend(u32::try_from(header.len()).unwrap().to_le_bytes());
            bytes.extend(header);
            for (_, data) in files {
                bytes.extend(*data);
            }
            bytes.extend(tail);
            std::io::Cursor::new(bytes)
        };
        let air = format!("air/mesa_shader_cache/aa/{}", "b".repeat(62));
        let files = chunk_files(&mut chunk(&[(&air, b"AIR one")], b""), 1).unwrap();
        assert_eq!(files[0].0.size, 7);
        assert!(chunk_files(&mut chunk(&[(&air, b"AIR one")], b"x"), 1).is_err());
        assert!(chunk_files(&mut chunk(&[(&air, b"AIR one")], b""), 2).is_err());
        assert!(chunk_files(&mut chunk(&[(&air, b"a"), (&air, b"b")], b""), 2).is_err());
        let recording = format!("recordings/{}/recording.foz", "f".repeat(64));
        assert!(chunk_files(&mut chunk(&[(&recording, b"r")], b""), 1).is_err());
    }
}
