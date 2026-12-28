//! Piece-addressed prepared shaders: fetch only what is new.
//!
//! A signed manifest lists the recording files and chunks of AIR files.
//! Updates append chunks and grow the recording by appending, so an update
//! downloads the recording's new tail and the chunks this Mac lacks. The
//! installed layout and the guest job are the same as for a whole package.
use crate::prepared_device::DeviceSupport;
use crate::prepared_shaders::{
    Builds, Codegen, InstalledAir, Retries, RuntimeIdentity, State, air_record_path, air_root,
    application_name, cache, guest_job, input, installed, matches, remove_recordings, save_ready,
    state, state_path, supersede, waits_for_play,
};
use anyhow::{Context, Result, ensure};
use portwyn_core::shader_package::{
    self, PackageFile, PackageKey, PiecedEntry, PiecedIndex, local_file_stem,
};
use portwyn_core::title_key::TitleKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// GPU family of this Mac from its CPU brand ("Apple M5 Max" is `apple10`).
/// Unknown chips prefer nothing and take the most complete package.
#[must_use]
pub fn gpu_family_for(brand: &str) -> Option<&'static str> {
    let rest = brand.trim().strip_prefix("Apple M")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<u32>().ok()? {
        1 => Some("apple7"),
        2 => Some("apple8"),
        3 | 4 => Some("apple9"),
        5 => Some("apple10"),
        _ => None,
    }
}
fn local_gpu_family() -> Option<&'static str> {
    static FAMILY: std::sync::OnceLock<Option<&str>> = std::sync::OnceLock::new();
    *FAMILY.get_or_init(read_gpu_family)
}
fn read_gpu_family() -> Option<&'static str> {
    let output = portwyn_host_tools::env::command("/usr/sbin/sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
    gpu_family_for(&String::from_utf8_lossy(&output.stdout))
}

/// Candidates per title ID and route, best first: the player's GPU family, then
/// the most pipelines, then a stable tie-break.
pub(crate) fn ranked<'a>(
    index: &'a PiecedIndex,
    family: Option<&str>,
    applicable: &dyn Fn(&PackageKey) -> bool,
) -> BTreeMap<(String, &'a str), Vec<&'a PiecedEntry>> {
    let mut slots: BTreeMap<(String, &str), Vec<&PiecedEntry>> = BTreeMap::new();
    for entry in index.packages.iter().filter(|e| applicable(&e.key)) {
        slots
            .entry((entry.key.title.title_id(), entry.key.route.as_str()))
            .or_default()
            .push(entry);
    }
    for candidates in slots.values_mut() {
        candidates.sort_by_key(|e| {
            std::cmp::Reverse((
                Some(e.gpu_family.as_str()) == family,
                e.pipeline_count,
                &e.manifest,
            ))
        });
    }
    slots
}

/// The best candidate per game and route, without a device check.
#[cfg(test)]
pub(crate) fn select<'a>(
    index: &'a PiecedIndex,
    family: Option<&str>,
    applicable: &dyn Fn(&PackageKey) -> bool,
) -> BTreeMap<(String, &'a str), &'a PiecedEntry> {
    ranked(index, family, applicable)
        .into_iter()
        .map(|(slot, candidates)| (slot, candidates[0]))
        .collect()
}

#[allow(clippy::too_many_arguments)] // The worker's state, passed once.
pub(crate) fn run(
    root: &Path,
    directory: &Path,
    index: &PiecedIndex,
    builds: &Builds,
    runtime: &RuntimeIdentity,
    identity: &Codegen,
    allowed: &dyn Fn() -> bool,
    retries: &mut Retries,
) -> Result<()> {
    let family = local_gpu_family();
    let support = DeviceSupport::current(root);
    let slots = ranked(index, family, &|key| {
        matches(root, key, builds, runtime, identity)
    });
    let mut first_error = Ok(());
    // One game's bad package must not hold back the next game.
    for ((title, route), candidates) in &slots {
        let result = retries.attempt(&format!("{title} {route}"), allowed, || {
            prepare(
                root,
                directory,
                candidates,
                family,
                support.as_ref(),
                allowed,
            )
        });
        first_error = first_error.and(result);
    }
    first_error
}

fn prepare(
    root: &Path,
    directory: &Path,
    candidates: &[&PiecedEntry],
    family: Option<&str>,
    support: Option<&DeviceSupport>,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    if candidates
        .first()
        .is_some_and(|e| waits_for_play(root, &e.key.title, &e.key.route))
    {
        return Ok(());
    }
    let Some(entry) = choose(root, directory, candidates, family, support, allowed)? else {
        return Ok(());
    };
    if installed(root, &entry.key.title, &entry.key.route, &entry.manifest) {
        return Ok(());
    }
    crate::storage_capacity::require_available_bytes(
        root,
        entry
            .size
            .saturating_mul(2)
            .saturating_add(512 * 1024 * 1024),
        "prepare shaders",
    )?;
    install(root, directory, entry, shader_package::PUBLIC_KEY, allowed)
}

/// The most complete candidate this Mac's guest device can replay. Only its
/// signed manifest and captured device profile are fetched to decide; a
/// refused package is remembered. Without a device report (no session yet)
/// only a package from this Mac's GPU family is used; others wait.
fn choose<'a>(
    root: &Path,
    directory: &Path,
    candidates: &[&'a PiecedEntry],
    family: Option<&str>,
    support: Option<&DeviceSupport>,
    allowed: &dyn Fn() -> bool,
) -> Result<Option<&'a PiecedEntry>> {
    let Some(support) = support else {
        return Ok(candidates
            .iter()
            .copied()
            .find(|e| family == Some(e.gpu_family.as_str())));
    };
    let refused_path = cache(root).join("unsupported-devices.json");
    let mut refused: BTreeSet<String> = fs::read(&refused_path)
        .ok()
        .filter(|b| b.len() <= 1024 * 1024)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    for entry in candidates {
        if refused.contains(&entry.manifest) {
            continue;
        }
        // An installed package was checked when it was chosen.
        if state(root, &entry.key.title, &entry.key.route)
            .is_some_and(|s| s.package == entry.manifest)
        {
            return Ok(Some(entry));
        }
        if support.supports(&fetch_profile(root, directory, entry, allowed)?) {
            return Ok(Some(entry));
        }
        eprintln!(
            "Prepared shaders: game {} {} package {} needs device features this Mac lacks",
            entry.key.title,
            entry.key.route,
            &entry.manifest[..12]
        );
        let _ = fs::remove_dir_all(input(root).join("packages").join(&entry.manifest));
        if refused.len() < 4096 {
            refused.insert(entry.manifest.clone());
            crate::telemetry_store::atomic_json(&refused_path, &refused)?;
        }
    }
    Ok(None)
}

/// The package's captured device profile, verified against its signed
/// manifest and placed where `install` finds it.
fn fetch_profile(
    root: &Path,
    directory: &Path,
    entry: &PiecedEntry,
    allowed: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let signed = crate::service_download::fetch(
        directory,
        &object(&entry.manifest),
        (shader_package::MAX_MANIFEST * 2) as u64,
        allowed,
    )?;
    let bytes = fs::read(signed.path())?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == entry.manifest,
        "shader manifest hash mismatch"
    );
    let manifest =
        shader_package::verify_pieced_manifest(&bytes, &entry.key, shader_package::PUBLIC_KEY)?;
    let name = format!(
        "recordings/{}/profile.json",
        entry.key.device_profile_sha256
    );
    let file = manifest
        .recording
        .iter()
        .find(|f| f.path == name && f.size <= 1024 * 1024)
        .context("missing device profile")?;
    let target = input(root)
        .join("packages")
        .join(&entry.manifest)
        .join(&file.path);
    if !(target.is_file() && sha256_file(&target)? == file.sha256) {
        let piece =
            crate::service_download::fetch(directory, &object(&file.sha256), file.size, allowed)?;
        let parent = target
            .parent()
            .context("invalid shader piece")?
            .to_path_buf();
        place(
            &parent,
            &target,
            &mut piece.reopen()?,
            file.size,
            &file.sha256,
        )?;
    }
    let profile = fs::read(&target)?;
    ensure!(
        format!("{:x}", Sha256::digest(&profile)) == entry.key.device_profile_sha256,
        "device profile mismatch"
    );
    Ok(profile)
}

/// Chunks already installed for one key, so an update skips them.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    key: Option<PackageKey>,
    chunks: BTreeSet<String>,
}
pub(crate) fn installed_path(root: &Path, title: &TitleKey, route: &str) -> PathBuf {
    cache(root).join(format!("{}-{route}.chunks.json", local_file_stem(title)))
}
fn object(sha: &str) -> String {
    format!("/v1/shaders/objects/{sha}")
}
fn sha256_file(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
/// Write verified bytes to `target`, replacing any older file there.
fn place(parent: &Path, target: &Path, source: &mut dyn Read, size: u64, sha: &str) -> Result<()> {
    crate::private_storage::private_dir(parent)?;
    crate::storage_retention::real_path(target)?;
    let mut out = tempfile::NamedTempFile::new_in(parent)?;
    let mut hash = Sha256::new();
    let mut remaining = size;
    let mut buffer = vec![0u8; 65536];
    while remaining > 0 {
        let count = usize::try_from(remaining.min(buffer.len() as u64))?;
        source.read_exact(&mut buffer[..count])?;
        hash.update(&buffer[..count]);
        out.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    ensure!(
        format!("{:x}", hash.finalize()) == sha,
        "shader piece hash mismatch"
    );
    out.persist(target)?;
    Ok(())
}

/// Downloads one recording to `target`. A recording grows by appending, so
/// this reuses the `old` one's bytes and gets only the new tail when it can.
fn fetch_recording(
    directory: &Path,
    file: &PackageFile,
    old: Option<&Path>,
    target: &Path,
    game: &str,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    let parent = target.parent().context("invalid shader piece")?;
    let object = object(&file.sha256);
    if let Some(old) = old.filter(|p| p.is_file()) {
        let length = old.metadata()?.len();
        if length < file.size {
            let size = file.size - length;
            let tail =
                crate::service_download::fetch_tail(directory, &object, length, size, allowed)?;
            if let Some(tail) = tail
                && tail.as_file().metadata()?.len() == size
            {
                let mut joined = fs::File::open(old)?.chain(tail.reopen()?);
                if place(parent, target, &mut joined, file.size, &file.sha256).is_ok() {
                    eprintln!(
                        "Prepared shaders: game {game} recording tail {size} of {} bytes",
                        file.size
                    );
                    return Ok(());
                }
            }
        }
    }
    let whole = crate::service_download::fetch(directory, &object, file.size, allowed)?;
    ensure!(
        whole.as_file().metadata()?.len() == file.size,
        "shader piece size mismatch"
    );
    place(
        parent,
        target,
        &mut whole.reopen()?,
        file.size,
        &file.sha256,
    )?;
    eprintln!(
        "Prepared shaders: game {game} {} whole, {} bytes",
        file.path.rsplit('/').next().unwrap_or(""),
        file.size
    );
    Ok(())
}

#[allow(clippy::too_many_lines)] // Manifest, recording tail, chunks, then the guest job.
pub(crate) fn install(
    root: &Path,
    directory: &Path,
    entry: &PiecedEntry,
    public_key: &str,
    allowed: &dyn Fn() -> bool,
) -> Result<()> {
    let title = &entry.key.title;
    let game = title.title_id();
    let route = entry.key.route.as_str();
    let previous = state(root, title, route);
    let id = &entry.manifest;
    let mut progress = State {
        package: id.clone(),
        key: entry.key.clone(),
        progress: 0,
        ready: false,
    };
    crate::telemetry_store::atomic_json(&state_path(root, title, route), &progress)?;
    let signed = crate::service_download::fetch(
        directory,
        &object(id),
        (shader_package::MAX_MANIFEST * 2) as u64,
        allowed,
    )?;
    let bytes = fs::read(signed.path())?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == *id,
        "shader manifest hash mismatch"
    );
    let manifest = shader_package::verify_pieced_manifest(&bytes, &entry.key, public_key)?;
    ensure!(
        manifest.pipeline_count == entry.pipeline_count,
        "prepared shader pipeline count mismatch"
    );
    let package = input(root).join("packages").join(id);
    let old_package = previous
        .as_ref()
        .filter(|p| p.key == entry.key && p.package != *id)
        .map(|p| input(root).join("packages").join(&p.package));
    for file in &manifest.recording {
        ensure!(allowed(), "prepared shader operation cancelled");
        let target = package.join(&file.path);
        if target.is_file() && sha256_file(&target)? == file.sha256 {
            continue;
        }
        let old = old_package.as_ref().map(|p| p.join(&file.path));
        fetch_recording(directory, file, old.as_deref(), &target, &game, allowed)?;
    }
    let profile = fs::read(package.join(&manifest.recording[0].path))?;
    let air = air_root(root, &application_name(&profile)?)?;
    let record = installed_path(root, title, route);
    // Older apps kept one record per game; the key filter keeps
    // it only for this route's package.
    let mut installed: Installed = fs::read(&record)
        .or_else(|_| fs::read(cache(root).join(format!("{}.chunks.json", local_file_stem(title)))))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|i: &Installed| i.key.as_ref() == Some(&entry.key))
        .unwrap_or_default();
    let air_record = air_record_path(root, title, route);
    let previous_air = InstalledAir::read(&air_record);
    // An update of the same key keeps the entries its skipped chunks hold.
    let mut owned = if installed.key.is_some() {
        previous_air.clone()
    } else {
        InstalledAir::default()
    };
    installed.key = Some(entry.key.clone());
    let total = manifest.chunks.len().max(1);
    for (done, chunk) in manifest.chunks.iter().enumerate() {
        if installed.chunks.contains(&chunk.sha256) {
            continue;
        }
        ensure!(allowed(), "prepared shader operation cancelled");
        let file =
            crate::service_download::fetch(directory, &object(&chunk.sha256), chunk.size, allowed)?;
        ensure!(
            file.as_file().metadata()?.len() == chunk.size,
            "shader chunk size mismatch"
        );
        ensure!(
            sha256_file(file.path())? == chunk.sha256,
            "shader chunk hash mismatch"
        );
        let mut reader = file.reopen()?;
        let members = shader_package::chunk_files(&mut reader, chunk.files)?;
        let targets = members
            .iter()
            .map(|(member, _)| {
                member
                    .path
                    .strip_prefix("air/")
                    .map(|relative| air.join(relative))
                    .context("invalid chunk file")
            })
            .collect::<Result<Vec<_>>>()?;
        owned.claim(root, targets.iter(), &previous_air);
        previous_air.with(&owned).save(&air_record)?;
        for ((member, offset), target) in members.iter().zip(&targets) {
            let parent = target.parent().context("invalid chunk file")?.to_path_buf();
            reader.seek(SeekFrom::Start(*offset))?;
            place(&parent, target, &mut reader, member.size, &member.sha256)?;
        }
        eprintln!(
            "Prepared shaders: game {game} chunk {} of {} bytes, {} files",
            &chunk.sha256[..12],
            chunk.size,
            chunk.files
        );
        installed.chunks.insert(chunk.sha256.clone());
        crate::telemetry_store::atomic_json(&record, &installed)?;
        progress.progress = u8::try_from(10 + 80 * (done + 1) / total).unwrap_or(90);
        crate::telemetry_store::atomic_json(&state_path(root, title, route), &progress)?;
    }
    // Same guest job as a whole package; recordings stay in this private queue.
    crate::telemetry_store::atomic_json(
        &input(root).join("jobs").join(format!("{id}.json")),
        &guest_job(id, &entry.key),
    )?;
    supersede(root, &entry.key, id, &previous_air, &owned)?;
    if let Some(old) = previous.filter(|p| p.package != *id) {
        remove_recordings(root, &old.package);
    }
    save_ready(root, progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use portwyn_core::shader_package::PiecedEntry;

    fn entry(title: &str, family: &str, pipelines: u32, manifest: char) -> PiecedEntry {
        PiecedEntry {
            key: PackageKey {
                title: TitleKey::parse(title).unwrap().with_build("1").unwrap(),
                route: "dxvk-kosmickrisp".into(),
                codegen_identity: "a".repeat(64),
                converter_sha256: "b".repeat(64),
                translator_revision: "c".repeat(40),
                venus_revision: "d".repeat(40),
                transport_revision: "e".repeat(40),
                device_profile_sha256: "f".repeat(64),
                runtime_sha256: "1".repeat(64),
            },
            manifest: manifest.to_string().repeat(64),
            size: 1,
            pipeline_count: pipelines,
            gpu_family: family.into(),
        }
    }

    #[test]
    fn a_recording_downloads_whole_when_the_server_refuses_its_tail() {
        use crate::service_download::tests::{serve, unanswered};
        let new = b"old recording, then more".to_vec();
        let file = PackageFile {
            path: "recordings/x.foz".into(),
            size: new.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&new)),
        };
        let fetch = |answers: Vec<(u16, Vec<u8>)>, allowed: &dyn Fn() -> bool| {
            let root = tempfile::tempdir().unwrap();
            let work = fs::canonicalize(root.path()).unwrap();
            let old = work.join("old.foz");
            fs::write(&old, &new[..13]).unwrap();
            let target = work.join("package/x.foz");
            let server = serve(answers);
            let result = fetch_recording(
                &work.join("work"),
                &file,
                Some(&old),
                &target,
                "steam-480",
                allowed,
            );
            assert_eq!(result.is_ok(), target.exists());
            if result.is_ok() {
                assert_eq!(fs::read(&target).unwrap(), new);
            }
            (result, server)
        };
        let tail = Some("bytes=13-".to_owned());
        let (result, server) = fetch(vec![(206, new[13..].to_vec())], &|| true);
        result.unwrap();
        assert_eq!(server.join().unwrap(), std::slice::from_ref(&tail));
        // A whole answer over the tail's limit, one within it, and no range.
        for refusal in [
            (200, new.clone()),
            (200, b"short".to_vec()),
            (416, Vec::new()),
        ] {
            let (result, server) = fetch(vec![refusal, (200, new.clone())], &|| true);
            result.unwrap();
            assert_eq!(server.join().unwrap(), [tail.clone(), None]);
        }
        // Real errors and a cancelled download don't ask again.
        for error in [404, 500, 0] {
            let (result, server) = fetch(vec![(error, Vec::new())], &|| true);
            assert!(result.is_err(), "{error}");
            assert_eq!(server.join().unwrap(), std::slice::from_ref(&tail));
        }
        let (result, server) = fetch(vec![(416, Vec::new())], &|| unanswered() > 0);
        assert!(result.is_err());
        assert_eq!(server.join().unwrap(), [tail]);
    }

    #[test]
    fn families_from_cpu_brands() {
        assert_eq!(gpu_family_for("Apple M5 Max\n"), Some("apple10"));
        assert_eq!(gpu_family_for("Apple M4 Pro"), Some("apple9"));
        assert_eq!(gpu_family_for("Apple M1"), Some("apple7"));
        assert_eq!(gpu_family_for("Apple M9"), None);
        assert_eq!(gpu_family_for("Intel(R) Core(TM)"), None);
    }

    #[test]
    fn own_family_wins_then_coverage() {
        let index = PiecedIndex {
            schema_version: 1,
            document_type: "shader-index-v2".into(),
            key_id: shader_package::KEY_ID.into(),
            expires: None,
            packages: vec![
                entry("steam-570", "apple10", 900, '1'),
                entry("steam-570", "apple8", 300, '2'),
                entry("steam-440", "apple10", 50, '3'),
                entry("steam-730", "apple9", 10, '4'),
            ],
        };
        let all = |_: &PackageKey| true;
        let m2 = select(&index, Some("apple8"), &all);
        let slot = |id: &str| (id.to_owned(), "dxvk-kosmickrisp");
        assert_eq!(m2[&slot("steam-570")].gpu_family, "apple8");
        // No package for this family: the most complete one is still used.
        assert_eq!(m2[&slot("steam-440")].gpu_family, "apple10");
        let unknown = select(&index, None, &all);
        assert_eq!(unknown[&slot("steam-570")].pipeline_count, 900);
        let only_installed = select(&index, Some("apple10"), &|k: &PackageKey| {
            k.title.title_id() == "steam-730"
        });
        assert_eq!(only_installed.len(), 1);
    }

    #[test]
    fn without_a_device_report_only_this_family_is_used() {
        let root = tempfile::tempdir().unwrap();
        let m5 = entry("steam-570", "apple10", 900, '1');
        let m2 = entry("steam-570", "apple8", 300, '2');
        let candidates = [&m5, &m2];
        let pick = |family| {
            choose(root.path(), root.path(), &candidates, family, None, &|| {
                true
            })
            .unwrap()
            .map(|e| e.gpu_family.clone())
        };
        assert_eq!(pick(Some("apple8")).as_deref(), Some("apple8"));
        assert_eq!(pick(Some("apple10")).as_deref(), Some("apple10"));
        // M3: nothing yet; wait for the device report.
        assert_eq!(pick(Some("apple9")), None);
        assert_eq!(pick(None), None);
    }

    #[test]
    fn each_route_of_a_game_gets_its_package() {
        let mut dx12 = entry("steam-230410", "apple10", 2400, '5');
        dx12.key.route = "vkd3d-proton-kosmickrisp".into();
        let index = PiecedIndex {
            schema_version: 1,
            document_type: "shader-index-v2".into(),
            key_id: shader_package::KEY_ID.into(),
            expires: None,
            packages: vec![entry("steam-230410", "apple10", 200, '6'), dx12],
        };
        let chosen = select(&index, Some("apple10"), &|_: &PackageKey| true);
        assert_eq!(chosen.len(), 2);
        let slot = |route: &'static str| ("steam-230410".to_owned(), route);
        assert_eq!(chosen[&slot("dxvk-kosmickrisp")].pipeline_count, 200);
        assert_eq!(
            chosen[&slot("vkd3d-proton-kosmickrisp")].pipeline_count,
            2400
        );
    }

    #[test]
    fn route_state_reads_the_older_per_game_record() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(cache(root.path())).unwrap();
        let game = TitleKey::steam(230_410).unwrap();
        let old = entry("steam-230410", "apple10", 1, '7');
        let record = State {
            package: "p".into(),
            key: old.key.clone(),
            progress: 90,
            ready: true,
        };
        fs::write(
            cache(root.path()).join("230410.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert!(state(root.path(), &game, "dxvk-kosmickrisp").is_some());
        assert!(state(root.path(), &game, "vkd3d-proton-kosmickrisp").is_none());
        crate::telemetry_store::atomic_json(
            &state_path(root.path(), &game, "vkd3d-proton-kosmickrisp"),
            &State {
                package: "q".into(),
                key: PackageKey {
                    route: "vkd3d-proton-kosmickrisp".into(),
                    ..old.key
                },
                progress: 10,
                ready: false,
            },
        )
        .unwrap();
        assert_eq!(
            state(root.path(), &game, "vkd3d-proton-kosmickrisp")
                .unwrap()
                .package,
            "q"
        );
        assert_eq!(
            state(root.path(), &game, "dxvk-kosmickrisp")
                .unwrap()
                .package,
            "p"
        );
    }
}
