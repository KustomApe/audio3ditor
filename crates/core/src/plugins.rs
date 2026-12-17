//! Instrument plugins: installing downloaded packages, finding installed plugins and loading their
//! samples.
//!
//! A package (`.a3dplugin`) is a ZIP archive holding `plugin.json` (a `PluginManifest`) and any
//! samples it names, either at the top of the archive or in one folder. Installing unpacks it into
//! `<plugins dir>/<id>/`, replacing an older version. Plugins are data for the engines built into
//! Audio3ditor; nothing in a package is ever run.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use audio3ditor_types::{
    AudioData, DrumSound, PLUGIN_FORMAT, PluginEngine, PluginInstance, PluginManifest, Project,
    valid_plugin_id,
};

pub const PACKAGE_EXTENSION: &str = "a3dplugin";
pub const MANIFEST: &str = "plugin.json";

const MAX_ENTRIES: usize = 4096;
const MAX_UNPACKED: u64 = 1 << 30;

/// An installed plugin and the folder it lives in.
#[derive(Debug, Clone)]
pub struct Installed {
    pub manifest: PluginManifest,
    pub path: PathBuf,
}

/// Where plugins are installed: `AUDIO3DITOR_PLUGINS` if set, else
/// `~/Library/Application Support/Audio3ditor/Plugins`.
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AUDIO3DITOR_PLUGINS") {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library/Application Support")
            .join(crate::APP_NAME)
            .join("Plugins"),
    )
}

/// Whether `file` is a relative path that stays inside the plugin folder.
fn safe_relative(file: &str) -> bool {
    !file.is_empty()
        && !file.contains('\\')
        && Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// Checks what the engines and the installer rely on.
pub fn validate(m: &PluginManifest) -> Result<()> {
    ensure!(
        m.format >= 1 && m.format <= PLUGIN_FORMAT,
        "the plugin needs a newer Audio3ditor (format {})",
        m.format
    );
    ensure!(valid_plugin_id(&m.id), "invalid plugin id {:?}", m.id);
    ensure!(!m.name.trim().is_empty(), "the plugin has no name");
    ensure!(!m.version.trim().is_empty(), "the plugin has no version");
    match &m.engine {
        PluginEngine::Drums(kit) => {
            ensure!(!kit.pads.is_empty(), "the drum kit has no pads");
            let mut seen = [false; 128];
            for pad in &kit.pads {
                ensure!(pad.note < 128, "pad {:?} has note {} (0–127)", pad.name, pad.note);
                ensure!(
                    !std::mem::replace(&mut seen[pad.note as usize], true),
                    "two pads use note {}",
                    pad.note
                );
                if let DrumSound::Sample(s) = &pad.sound {
                    ensure!(
                        safe_relative(&s.file),
                        "pad {:?} names an unsafe file {:?}",
                        pad.name,
                        s.file
                    );
                }
            }
        }
        PluginEngine::Guitar(g) => {
            let values = [
                g.pick_position,
                g.sustain,
                g.damping,
                g.mute,
                g.release,
                g.drive,
                g.cabinet_hz,
                g.mid_db,
                g.gain_db,
            ];
            ensure!(
                values.iter().all(|v| v.is_finite()),
                "the guitar has an invalid setting"
            );
        }
    }
    Ok(())
}

fn parse_manifest(json: &str) -> Result<PluginManifest> {
    let manifest: PluginManifest = serde_json::from_str(json).context("plugin.json is not valid")?;
    validate(&manifest)?;
    Ok(manifest)
}

/// Reads the plugin installed in `dir`.
pub fn read_installed(dir: &Path) -> Result<Installed> {
    let file = dir.join(MANIFEST);
    let json = fs::read_to_string(&file).with_context(|| format!("couldn't read {}", file.display()))?;
    Ok(Installed {
        manifest: parse_manifest(&json)?,
        path: dir.to_path_buf(),
    })
}

/// The plugins installed in `root`, by name. Folders that don't hold a valid plugin are skipped.
pub fn scan(root: &Path) -> Vec<Installed> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Installed> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| read_installed(&e.path()).ok())
        .collect();
    found.sort_by_key(|p| p.manifest.name.to_lowercase());
    found
}

/// Installs the package at `package` into `root`, replacing any installed version of the plugin.
pub fn install(package: &Path, root: &Path) -> Result<Installed> {
    let file = fs::File::open(package).with_context(|| format!("couldn't open {}", package.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("the plugin package is not a ZIP archive")?;
    ensure!(zip.len() <= MAX_ENTRIES, "the plugin package has too many files");

    // The manifest is at the top or inside a single folder; everything is unpacked relative to it.
    let names: Vec<PathBuf> = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().and_then(|f| f.enclosed_name()))
        .collect();
    let manifest_path = names
        .iter()
        .filter(|n| n.file_name().is_some_and(|f| f == MANIFEST))
        .min_by_key(|n| n.components().count())
        .ok_or_else(|| anyhow!("the package has no {MANIFEST}"))?
        .clone();
    ensure!(
        manifest_path.components().count() <= 2,
        "{MANIFEST} must be at the top of the package or in one folder"
    );
    let prefix = manifest_path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut json = String::new();
    zip.by_name(&manifest_path.to_string_lossy())?
        .take(1 << 20)
        .read_to_string(&mut json)
        .context("couldn't read plugin.json")?;
    let manifest = parse_manifest(&json)?;

    fs::create_dir_all(root).with_context(|| format!("couldn't create {}", root.display()))?;
    let staging = root.join(format!(".installing-{}-{}", manifest.id, std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    let unpacked = unpack(&mut zip, &prefix, &staging);
    if let Err(e) = unpacked.and_then(|()| check_samples(&manifest, &staging)) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }

    let dest = root.join(&manifest.id);
    let old = root.join(format!(".old-{}-{}", manifest.id, std::process::id()));
    if dest.exists() {
        fs::rename(&dest, &old).with_context(|| format!("couldn't replace {}", dest.display()))?;
    }
    if let Err(e) = fs::rename(&staging, &dest) {
        let _ = fs::rename(&old, &dest);
        let _ = fs::remove_dir_all(&staging);
        return Err(e).with_context(|| format!("couldn't install into {}", dest.display()));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(Installed { manifest, path: dest })
}

fn unpack(zip: &mut zip::ZipArchive<fs::File>, prefix: &Path, dest: &Path) -> Result<()> {
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(name) = entry.enclosed_name() else {
            bail!("the package has an unsafe path {:?}", entry.name());
        };
        let Ok(relative) = name.strip_prefix(prefix) else {
            continue;
        };
        if relative.as_os_str().is_empty() || entry.is_dir() {
            continue;
        }
        if entry.is_symlink() {
            bail!("the package has a link {:?}", entry.name());
        }
        let size = entry.size();
        total += size;
        ensure!(total <= MAX_UNPACKED, "the plugin is larger than 1 GB");
        let out = dest.join(relative);
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = fs::File::create(&out)?;
        // `size` comes from the archive; cap the read in case it lies.
        let copied = std::io::copy(&mut (&mut entry).take(size + 1), &mut file)?;
        ensure!(copied <= size, "the package is damaged");
        file.flush()?;
    }
    Ok(())
}

fn check_samples(manifest: &PluginManifest, dir: &Path) -> Result<()> {
    let mut engine = manifest.engine.clone();
    for sample in engine.samples_mut() {
        ensure!(
            dir.join(&sample.file).is_file(),
            "the package is missing the sample {}",
            sample.file
        );
    }
    Ok(())
}

/// Removes the installed plugin `id`.
pub fn uninstall(root: &Path, id: &str) -> Result<()> {
    ensure!(valid_plugin_id(id), "invalid plugin id {id:?}");
    let dir = root.join(id);
    fs::remove_dir_all(&dir).with_context(|| format!("couldn't remove {}", dir.display()))
}

/// Loads the samples `engine` plays from the plugin folder `dir`, reusing ones already in `cache`.
fn load_samples(
    engine: &mut PluginEngine,
    dir: &Path,
    cache: &mut HashMap<PathBuf, Arc<AudioData>>,
) -> Result<()> {
    for sample in engine.samples_mut() {
        ensure!(
            safe_relative(&sample.file),
            "unsafe sample path {:?}",
            sample.file
        );
        let path = dir.join(&sample.file);
        let data = match cache.get(&path) {
            Some(d) => d.clone(),
            None => {
                let d = Arc::new(
                    crate::io::decode_audio(&path)
                        .with_context(|| format!("couldn't load sample {}", sample.file))?,
                );
                cache.insert(path, d.clone());
                d
            }
        };
        sample.data = data;
    }
    Ok(())
}

/// The plugin ready to put on a track, with its samples loaded.
pub fn instantiate(installed: &Installed) -> Result<PluginInstance> {
    let mut instance = installed.manifest.instance();
    load_samples(&mut instance.engine, &installed.path, &mut HashMap::new())?;
    Ok(instance)
}

/// Loads the samples of the plugins a project's tracks use from the plugins installed in `root`.
/// Returns a message for each plugin whose samples couldn't be loaded; those pads stay silent.
pub fn load_project_samples(project: &mut Project, root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut cache = HashMap::new();
    for track in &mut project.tracks {
        let Some(plugin) = &mut track.plugin else { continue };
        if plugin.engine.samples_mut().next().is_none() {
            continue;
        }
        let result = if valid_plugin_id(&plugin.id) {
            load_samples(&mut plugin.engine, &root.join(&plugin.id), &mut cache)
        } else {
            Err(anyhow!("invalid plugin id"))
        };
        if let Err(e) = result {
            problems.push(format!("{} ({}): {e:#}", plugin.name, track.name));
        }
    }
    problems
}

/// Writes a package for the plugin folder `dir` (its manifest and every file it holds) to `out`.
pub fn pack(dir: &Path, out: &Path) -> Result<PluginManifest> {
    let manifest = read_installed(dir)?.manifest;
    check_samples(&manifest, dir)?;
    let mut zip = zip::ZipWriter::new(fs::File::create(out)?);
    let options = zip::write::SimpleFileOptions::default();
    let mut stack = vec![dir.to_path_buf()];
    let mut files = Vec::new();
    while let Some(d) = stack.pop() {
        for entry in fs::read_dir(&d)?.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    for path in files {
        let name = path
            .strip_prefix(dir)?
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        zip.start_file(name, options)?;
        zip.write_all(&fs::read(&path)?)?;
    }
    zip.finish()?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use audio3ditor_types::{DrumKit, DrumPad, SampleRef, TrackKind};

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("audio3ditor-plugin-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest(version: &str) -> PluginManifest {
        let pad = |note, name: &str, sound| DrumPad {
            note,
            name: name.into(),
            gain_db: 0.0,
            pan: 0.0,
            choke: 0,
            sound,
        };
        PluginManifest {
            format: 1,
            id: "com.example.kit".into(),
            name: "Example Kit".into(),
            version: version.into(),
            author: String::new(),
            description: String::new(),
            engine: PluginEngine::Drums(DrumKit {
                gain_db: 0.0,
                room: 0.0,
                pads: vec![
                    pad(36, "Kick", DrumSound::Tom { hz: 60.0, decay: 0.3 }),
                    pad(
                        38,
                        "Snare",
                        DrumSound::Sample(SampleRef {
                            file: "samples/snare.wav".into(),
                            data: Default::default(),
                        }),
                    ),
                ],
            }),
        }
    }

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn wav() -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for i in 0..800 {
            w.write_sample(((i as f32 * 0.3).sin() * 10000.0) as i16).unwrap();
        }
        w.finalize().unwrap();
        bytes.into_inner()
    }

    #[test]
    fn installs_upgrades_and_loads_samples() {
        let dir = temp_dir("install");
        let root = dir.join("Plugins");
        let package = dir.join("kit.a3dplugin");
        let json = serde_json::to_string(&manifest("1.0")).unwrap();
        let wav = wav();
        write_zip(
            &package,
            &[
                ("Kit/plugin.json", json.as_bytes()),
                ("Kit/samples/snare.wav", &wav),
                ("other.txt", b"ignored"),
            ],
        );
        let installed = install(&package, &root).unwrap();
        assert_eq!(installed.path, root.join("com.example.kit"));
        assert!(installed.path.join("samples/snare.wav").is_file());
        assert!(
            !installed.path.join("other.txt").exists(),
            "files outside the folder stay out"
        );

        let json = serde_json::to_string(&manifest("2.0")).unwrap();
        write_zip(
            &package,
            &[("plugin.json", json.as_bytes()), ("samples/snare.wav", &wav)],
        );
        install(&package, &root).unwrap();
        let all = scan(&root);
        assert_eq!(all.len(), 1, "an upgrade replaces the old version");
        assert_eq!(all[0].manifest.version, "2.0");

        let instance = instantiate(&all[0]).unwrap();
        let PluginEngine::Drums(kit) = &instance.engine else {
            panic!()
        };
        let DrumSound::Sample(s) = &kit.pad(38).unwrap().sound else {
            panic!()
        };
        assert_eq!(s.data.frames(), 800);

        // A saved project keeps the settings but not the samples; loading finds them again.
        let mut project = Project::default();
        let t = project.add_track(TrackKind::Instrument);
        project.track_mut(t).unwrap().plugin = Some(instance);
        let json = serde_json::to_string(&project).unwrap();
        let mut loaded: Project = serde_json::from_str(&json).unwrap();
        assert!(load_project_samples(&mut loaded, &root).is_empty());
        let Some(PluginEngine::Drums(kit)) = loaded.tracks[0].plugin.as_ref().map(|p| &p.engine) else {
            panic!()
        };
        let DrumSound::Sample(s) = &kit.pad(38).unwrap().sound else {
            panic!()
        };
        assert_eq!(s.data.frames(), 800);

        uninstall(&root, "com.example.kit").unwrap();
        assert!(scan(&root).is_empty());
        let problems = load_project_samples(&mut serde_json::from_str(&json).unwrap(), &root);
        assert_eq!(problems.len(), 1, "a missing plugin is reported");
    }

    #[test]
    fn rejects_bad_packages() {
        let dir = temp_dir("reject");
        let root = dir.join("Plugins");
        let package = dir.join("bad.a3dplugin");
        let json = serde_json::to_string(&manifest("1.0")).unwrap();

        write_zip(&package, &[("plugin.json", json.as_bytes())]);
        let e = install(&package, &root).unwrap_err();
        assert!(format!("{e:#}").contains("missing the sample"), "{e:#}");

        let mut evil = manifest("1.0");
        if let PluginEngine::Drums(kit) = &mut evil.engine {
            kit.pads[1].sound = DrumSound::Sample(SampleRef {
                file: "../../escape.wav".into(),
                data: Default::default(),
            });
        }
        let json = serde_json::to_string(&evil).unwrap();
        write_zip(&package, &[("plugin.json", json.as_bytes())]);
        assert!(install(&package, &root).is_err());

        let mut bad_id = manifest("1.0");
        bad_id.id = "../x".into();
        let json = serde_json::to_string(&bad_id).unwrap();
        write_zip(&package, &[("plugin.json", json.as_bytes())]);
        assert!(install(&package, &root).is_err());

        write_zip(&package, &[("readme.txt", b"no manifest")]);
        assert!(install(&package, &root).is_err());
        fs::write(&package, b"not a zip").unwrap();
        assert!(install(&package, &root).is_err());

        assert!(scan(&root).is_empty(), "nothing was installed");
        assert!(!dir.join("escape.wav").exists());
    }

    #[test]
    fn packs_a_folder() {
        let dir = temp_dir("pack");
        let src = dir.join("src");
        fs::create_dir_all(src.join("samples")).unwrap();
        fs::write(
            src.join("plugin.json"),
            serde_json::to_string(&manifest("1.0")).unwrap(),
        )
        .unwrap();
        fs::write(src.join("samples/snare.wav"), wav()).unwrap();
        let package = dir.join("kit.a3dplugin");
        pack(&src, &package).unwrap();
        let installed = install(&package, &dir.join("Plugins")).unwrap();
        assert!(installed.path.join("samples/snare.wav").is_file());
    }

    #[test]
    fn bundled_plugins_are_valid() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let dirs: Vec<_> = fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).collect();
        assert!(!dirs.is_empty());
        for dir in dirs {
            let installed = read_installed(&dir).unwrap_or_else(|e| panic!("{}: {e:#}", dir.display()));
            check_samples(&installed.manifest, &dir).unwrap();
            assert_eq!(
                dir.file_name().unwrap().to_string_lossy(),
                installed.manifest.id.rsplit('.').next().unwrap(),
                "the folder is named after the id"
            );
        }
    }

    #[test]
    fn validates_manifests() {
        assert!(validate(&manifest("1")).is_ok());
        let mut m = manifest("1");
        m.format = PLUGIN_FORMAT + 1;
        assert!(validate(&m).is_err());
        let mut m = manifest("1");
        if let PluginEngine::Drums(kit) = &mut m.engine {
            kit.pads[1].note = 36;
        }
        assert!(validate(&m).is_err(), "duplicate notes");
        assert!(safe_relative("a/b.wav"));
        for bad in ["", "/abs.wav", "../a.wav", "a/../b.wav", "a\\b.wav", "./a.wav"] {
            assert!(!safe_relative(bad), "{bad}");
        }
    }
}
