//! The plugin catalogue: the `index.json` a download site publishes next to its packages (written by
//! `scripts/pack-plugins.nu`), and downloading a plugin from it.
//!
//! A download is checked against the size and SHA-256 the catalogue gives before it is installed
//! with [`plugins::install`], so a damaged or swapped file never reaches the plugins folder. Besides
//! `https://` and `http://` URLs, the catalogue may be a `file://` URL or a plain path, which helps
//! when testing a site's files before uploading them.

use std::cmp::Ordering;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use audio3ditor_types::valid_plugin_id;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::plugins::{self, Installed};

/// The catalogue format this version reads.
pub const CATALOG_FORMAT: u32 = 1;

/// Overrides the catalogue URL saved in the app.
pub const CATALOG_ENV: &str = "AUDIO3DITOR_PLUGIN_INDEX";

/// The catalogue a build points at when nothing else is set: `AUDIO3DITOR_PLUGIN_INDEX` at compile
/// time, so a release can be built for its download site.
pub const DEFAULT_CATALOG_URL: &str = match option_env!("AUDIO3DITOR_PLUGIN_INDEX") {
    Some(url) => url,
    None => "",
};

const MAX_INDEX: u64 = 4 << 20;
/// The same limit the installer puts on what a package unpacks to.
const MAX_PACKAGE: u64 = 1 << 30;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Catalog {
    pub format: u32,
    pub plugins: Vec<Entry>,
}

/// One plugin the site offers.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    /// `drums` or `guitar`.
    pub engine: String,
    pub file: String,
    /// Where to download the package: absolute, or relative to the catalogue.
    pub url: String,
    /// Bytes.
    pub size: u64,
    /// The package's SHA-256, in hex.
    pub sha256: String,
}

impl Entry {
    pub fn engine_label(&self) -> &str {
        match self.engine.as_str() {
            "drums" => "Drum kit",
            "guitar" => "Guitar",
            other => other,
        }
    }
}

/// How an entry compares with what is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    /// This version or a newer one is installed.
    Installed,
    UpdateAvailable,
}

pub fn status(entry: &Entry, installed: &[Installed]) -> Status {
    match installed.iter().find(|p| p.manifest.id == entry.id) {
        None => Status::NotInstalled,
        Some(p) if compare_versions(&entry.version, &p.manifest.version) == Ordering::Greater => {
            Status::UpdateAvailable
        }
        Some(_) => Status::Installed,
    }
}

/// Compares dotted versions part by part, numerically where both parts are numbers, so `1.10` is
/// newer than `1.9`.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| v.split(['.', '-', '+']).map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).map_or("0", String::as_str),
            b.get(i).map_or("0", String::as_str),
        );
        let order = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

/// Reads a catalogue and resolves its package URLs against `url`, where it was found.
pub fn parse(json: &[u8], url: &str) -> Result<Catalog> {
    let mut catalog: Catalog = serde_json::from_slice(json).context("the catalogue is not valid")?;
    ensure!(
        catalog.format <= CATALOG_FORMAT,
        "the catalogue needs a newer version of {}",
        crate::APP_NAME
    );
    for e in &mut catalog.plugins {
        ensure!(
            valid_plugin_id(&e.id),
            "the catalogue has an invalid plugin id {:?}",
            e.id
        );
        ensure!(
            e.sha256.len() == 64 && e.sha256.chars().all(|c| c.is_ascii_hexdigit()),
            "the catalogue has no valid SHA-256 for {}",
            e.id
        );
        e.sha256.make_ascii_lowercase();
        e.url = resolve(url, &e.url);
    }
    catalog.plugins.sort_by_key(|e| e.name.to_lowercase());
    Ok(catalog)
}

/// `href` made absolute against `base`, the catalogue's own address.
fn resolve(base: &str, href: &str) -> String {
    if href.contains("://") || href.starts_with('/') {
        return href.to_string();
    }
    match base.rfind('/') {
        Some(i) => format!("{}{href}", &base[..=i]),
        None => href.to_string(),
    }
}

/// Downloads and reads the catalogue at `url`.
pub fn fetch(url: &str) -> Result<Catalog> {
    let url = url.trim();
    ensure!(!url.is_empty(), "no catalogue URL is set");
    let mut bytes = Vec::new();
    read_url(url, MAX_INDEX, |chunk| {
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    parse(&bytes, url)
}

/// Downloads `entry`, checks it against the catalogue and installs it into `root`, reporting
/// progress from 0 to 1.
pub fn download(entry: &Entry, root: &Path, mut progress: impl FnMut(f32)) -> Result<Installed> {
    ensure!(entry.size <= MAX_PACKAGE, "{} is larger than 1 GB", entry.name);
    fs::create_dir_all(root).with_context(|| format!("couldn't create {}", root.display()))?;
    let temp = root.join(format!(".download-{}-{}.a3dplugin", entry.id, std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        let mut hash = Sha256::new();
        let mut got = 0u64;
        read_url(&entry.url, entry.size, |chunk| {
            got += chunk.len() as u64;
            hash.update(chunk);
            file.write_all(chunk)?;
            progress((got as f64 / entry.size.max(1) as f64).min(1.0) as f32);
            Ok(())
        })?;
        file.flush()?;
        drop(file);
        ensure!(
            got == entry.size,
            "the download is {got} bytes, but the catalogue says {}",
            entry.size
        );
        let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        ensure!(
            digest == entry.sha256,
            "the download doesn't match the catalogue's SHA-256; it may be damaged or replaced"
        );
        let installed = plugins::install(&temp, root)?;
        if installed.manifest.id != entry.id {
            let _ = plugins::uninstall(root, &installed.manifest.id);
            bail!(
                "the package holds {}, not {} as the catalogue says",
                installed.manifest.id,
                entry.id
            );
        }
        Ok(installed)
    })();
    let _ = fs::remove_file(&temp);
    result.with_context(|| format!("couldn't install {} {}", entry.name, entry.version))
}

/// Reads `url` in chunks, at most `limit` bytes.
pub(crate) fn read_url(url: &str, limit: u64, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut reader: Box<dyn Read> = match local_path(url) {
        Some(path) => {
            Box::new(fs::File::open(&path).with_context(|| format!("couldn't open {}", path.display()))?)
        }
        None => {
            ensure!(
                url.starts_with("https://") || url.starts_with("http://"),
                "unsupported URL {url}"
            );
            let response = agent()
                .get(url)
                .call()
                .with_context(|| format!("couldn't download {url}"))?;
            Box::new(
                response
                    .into_body()
                    .into_with_config()
                    .limit(limit.saturating_add(1))
                    .reader(),
            )
        }
    };
    let mut buf = vec![0u8; 64 << 10];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .with_context(|| format!("couldn't download {url}"))?;
        if n == 0 {
            return Ok(());
        }
        total += n as u64;
        ensure!(total <= limit, "{url} is larger than expected");
        sink(&buf[..n])?;
    }
}

/// The file a `file://` URL or a plain path names.
fn local_path(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        return Some(PathBuf::from(percent_decode(rest)));
    }
    (!url.contains("://")).then(|| PathBuf::from(url))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_body(Some(Duration::from_secs(60)))
            .user_agent(format!("{}/{}", crate::APP_NAME, env!("CARGO_PKG_VERSION")))
            .build(),
    )
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use std::net::TcpListener;

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("audio3ditor-catalog-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Packs the bundled analog kit into `dir` and writes a catalogue for it, as the pack script
    /// does. Returns the catalogue's path and the package bytes.
    fn site(dir: &Path, url: &str) -> (PathBuf, Vec<u8>) {
        let package = dir.join("kit.a3dplugin");
        let m = plugins::pack(Path::new("../../plugins/analog-kit"), &package).unwrap();
        let bytes = fs::read(&package).unwrap();
        let index = serde_json::json!({
            "format": 1,
            "plugins": [{
                "id": m.id, "name": m.name, "version": m.version, "author": m.author,
                "description": m.description, "engine": "drums", "file": "kit.a3dplugin",
                "url": url, "size": bytes.len(), "sha256": sha256(&bytes).to_uppercase(),
            }],
        });
        let path = dir.join("index.json");
        fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
        (path, bytes)
    }

    #[test]
    fn compares_versions() {
        assert_eq!(compare_versions("1.10.0", "1.9.3"), Ordering::Greater);
        assert_eq!(compare_versions("1.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("2.0.0-beta", "2.0.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.9", "1.0"), Ordering::Less);
    }

    #[test]
    fn resolves_package_urls() {
        let base = "https://example.com/plugins/index.json";
        assert_eq!(
            resolve(base, "kit.a3dplugin"),
            "https://example.com/plugins/kit.a3dplugin"
        );
        assert_eq!(
            resolve(base, "https://cdn.example.com/k.a3dplugin"),
            "https://cdn.example.com/k.a3dplugin"
        );
        assert_eq!(
            resolve("/srv/site/index.json", "kit.a3dplugin"),
            "/srv/site/kit.a3dplugin"
        );
        assert_eq!(
            local_path("file:///My%20Site/index.json"),
            Some(PathBuf::from("/My Site/index.json"))
        );
        assert_eq!(local_path("https://example.com/index.json"), None);
    }

    #[test]
    fn rejects_bad_catalogues() {
        let entry = |id: &str, sha: &str| {
            format!(
                r#"{{"format":1,"plugins":[{{"id":"{id}","name":"K","version":"1","engine":"drums","file":"k","url":"k","size":1,"sha256":"{sha}"}}]}}"#
            )
        };
        let good = "a".repeat(64);
        assert!(parse(entry("com.example.kit", &good).as_bytes(), "x/index.json").is_ok());
        assert!(parse(entry("../evil", &good).as_bytes(), "x/index.json").is_err());
        assert!(parse(entry("com.example.kit", "abc").as_bytes(), "x/index.json").is_err());
        assert!(parse(br#"{"format":2,"plugins":[]}"#, "index.json").is_err());
        assert!(parse(b"not json", "index.json").is_err());
    }

    #[test]
    fn installs_from_a_local_catalogue_and_sees_updates() {
        let dir = temp_dir("local");
        let (index, _) = site(&dir, "kit.a3dplugin");
        let catalog = fetch(&format!("file://{}", index.display())).unwrap();
        let entry = &catalog.plugins[0];
        assert_eq!(
            entry.url,
            format!("file://{}", dir.join("kit.a3dplugin").display())
        );
        let root = dir.join("Plugins");
        assert_eq!(status(entry, &plugins::scan(&root)), Status::NotInstalled);
        let mut last = 0.0;
        let installed = download(entry, &root, |f| last = f).unwrap();
        assert_eq!(last, 1.0);
        assert_eq!(installed.manifest.id, entry.id);
        let found = plugins::scan(&root);
        assert_eq!(status(entry, &found), Status::Installed);
        // No download leftovers.
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);

        let newer = Entry {
            version: "99.0.0".into(),
            ..entry.clone()
        };
        assert_eq!(status(&newer, &found), Status::UpdateAvailable);
    }

    #[test]
    fn refuses_a_download_that_does_not_match() {
        let dir = temp_dir("mismatch");
        let (index, _) = site(&dir, "kit.a3dplugin");
        let mut entry = fetch(index.to_str().unwrap()).unwrap().plugins.remove(0);
        let root = dir.join("Plugins");
        entry.sha256 = "0".repeat(64);
        let err = download(&entry, &root, |_| {}).unwrap_err();
        assert!(format!("{err:#}").contains("SHA-256"), "{err:#}");
        entry.size -= 1;
        assert!(download(&entry, &root, |_| {}).is_err());
        assert!(plugins::scan(&root).is_empty());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn downloads_over_http() {
        let dir = temp_dir("http");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (index, package) = site(&dir, "kit.a3dplugin");
        let index = fs::read(index).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                reader.read_line(&mut line).unwrap();
                while reader.read_line(&mut String::new()).unwrap() > 2 {}
                let body = if line.contains("index.json") {
                    &index
                } else {
                    &package
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let catalog = fetch(&format!("{base}/plugins/index.json")).unwrap();
        let entry = &catalog.plugins[0];
        assert_eq!(entry.url, format!("{base}/plugins/kit.a3dplugin"));
        let installed = download(entry, &dir.join("Plugins"), |_| {}).unwrap();
        assert_eq!(installed.manifest.version, entry.version);
    }
}
