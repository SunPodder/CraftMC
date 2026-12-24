use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

mod progress;
use progress::InstallProgress;

const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

fn help_styles() -> clap::builder::styling::Styles {
    use clap::builder::styling::{AnsiColor, Effects, Styles};

    Styles::styled()
        .header(AnsiColor::BrightCyan.on_default() | Effects::BOLD)
        .usage(AnsiColor::BrightMagenta.on_default() | Effects::BOLD)
        .literal(AnsiColor::BrightGreen.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::BrightYellow.on_default())
        .error(AnsiColor::BrightRed.on_default() | Effects::BOLD)
        .valid(AnsiColor::BrightGreen.on_default() | Effects::BOLD)
        .invalid(AnsiColor::BrightRed.on_default() | Effects::BOLD)
}

#[derive(Parser)]
#[command(
    name = "icraftmc",
    version,
    color = clap::ColorChoice::Always,
    styles = help_styles()
)]
struct Cli {
    #[command(subcommand)]
    command: Top,
}
#[derive(clap::ValueEnum, Clone, Copy, Default)]
enum VersionSort {
    #[default]
    Newest,
    Oldest,
    Id,
}
#[derive(Subcommand)]
enum Top {
    #[command(about = "List installed Minecraft versions")]
    Versions,
    #[command(about = "List versions from Mojang's manifest")]
    List {
        #[arg(
            value_name = "QUERY",
            help = "Case-insensitive substring of a version ID"
        )]
        query: Option<String>,
        #[arg(
            long,
            help = "Show releases only; otherwise include snapshots and other types"
        )]
        release_only: bool,
        #[arg(long, value_enum, default_value_t = VersionSort::Newest, help = "Sort by release date or version ID")]
        sort: VersionSort,
        #[arg(
            long,
            value_name = "COUNT",
            help = "Show at most this many matching versions"
        )]
        limit: Option<usize>,
    },
    #[command(
        about = "Install one Minecraft version and its shared required artifacts",
        long_about = "Install one Minecraft version and its shared required artifacts. Set ICRAFTMC_DOWNLOAD_CONCURRENCY to a value from 1 to 128 to change the number of concurrent downloads (default: 16)."
    )]
    Install {
        #[arg(value_name = "VERSION_ID", help = "Exact version ID from `list`")]
        id: String,
    },
    #[command(about = "Uninstall an installed Minecraft version (shared artifacts may remain)")]
    Uninstall {
        #[arg(value_name = "VERSION_ID")]
        id: String,
    },
    #[command(about = "Create and manage isolated game profiles")]
    Profile {
        #[command(subcommand)]
        command: Profile,
    },
    #[command(about = "Launch a profile using its offline username")]
    Launch {
        #[arg(value_name = "PROFILE", help = "Name of an existing profile")]
        name: String,
        #[arg(
            long,
            value_name = "USERNAME",
            help = "Override the profile offline username for this launch"
        )]
        username: Option<String>,
    },
}
#[derive(Subcommand)]
enum Profile {
    #[command(about = "Create an isolated profile for an installed Minecraft version")]
    Create {
        #[arg(
            value_name = "NAME",
            help = "Unique profile name (letters, digits, _ or -)"
        )]
        name: String,
        #[arg(
            long,
            value_name = "VERSION_ID",
            help = "Already-installed Minecraft version"
        )]
        version: String,
        #[arg(long, value_name = "USERNAME", help = "Offline in-game username")]
        username: String,
    },
    #[command(about = "List profile names")]
    List,
    #[command(about = "Show a profile's version, username, and enabled components")]
    Show {
        #[arg(value_name = "NAME")]
        name: String,
    },
    #[command(about = "Change a profile to another installed version")]
    SetVersion {
        #[arg(value_name = "NAME")]
        name: String,
        #[arg(value_name = "VERSION_ID")]
        version: String,
    },
    #[command(about = "Delete a profile and its private game directory (not shared files)")]
    Delete {
        #[arg(value_name = "NAME")]
        name: String,
    },
    #[command(about = "Enable or disable the stable Fabric loader for a profile")]
    Fabric {
        #[arg(value_name = "NAME")]
        name: String,
        #[arg(help = "enable selects/caches a compatible stable loader; disable selects vanilla")]
        action: Toggle,
    },
    #[command(about = "Enable or disable Iris in a profile's mods directory (requires Fabric)")]
    Iris {
        #[arg(value_name = "NAME")]
        name: String,
        #[arg(help = "enable also enables Fabric; disable removes only the managed Iris JAR")]
        action: Toggle,
    },
}
#[derive(clap::ValueEnum, Clone)]
enum Toggle {
    Enable,
    Disable,
}
#[derive(Clone, Serialize, Deserialize)]
struct ProfileData {
    version: String,
    username: String,
    #[serde(default)]
    fabric: bool,
    #[serde(default)]
    iris: bool,
    #[serde(default)]
    managed_iris: Option<String>,
}
#[derive(Deserialize, Serialize, Clone)]
struct Ver {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "releaseTime", default)]
    release_time: Option<String>,
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
}
#[derive(Deserialize)]
struct Manifest {
    versions: Vec<Ver>,
}
#[derive(Clone)]
struct Client {
    http: reqwest::blocking::Client,
    base: Option<String>,
}
impl Client {
    fn new() -> Self {
        Self {
            http: reqwest::blocking::Client::new(),
            base: None,
        }
    }
    #[cfg(test)]
    fn test(base: String) -> Self {
        Self {
            http: reqwest::blocking::Client::new(),
            base: Some(base),
        }
    }
    fn response(&self, url: &str) -> Result<reqwest::blocking::Response> {
        let u = if let Some(b) = &self.base {
            url.replacen("https://piston-meta.mojang.com", b, 1)
                .replacen("https://resources.download.minecraft.net", b, 1)
                .replacen("https://meta.fabricmc.net", b, 1)
                .replacen("https://maven.fabricmc.net", b, 1)
                .replacen("https://api.modrinth.com", b, 1)
        } else {
            url.into()
        };
        Ok(self.http.get(u).send()?.error_for_status()?)
    }
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        Ok(self.response(url)?.bytes()?.to_vec())
    }
    fn json(&self, url: &str) -> Result<Value> {
        Ok(serde_json::from_slice(&self.get(url)?)?)
    }
}
fn root() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .context("cannot resolve home directory")?
        .join(".icraftmc"))
}
fn profile_path(name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    Ok(root()?.join("profiles").join(name))
}
fn validate_name(n: &str) -> Result<()> {
    if n.is_empty()
        || n == "."
        || n == ".."
        || !n
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        bail!("invalid name: use letters, digits, _ or -")
    }
    Ok(())
}
fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(tmp, path)?;
    Ok(())
}
fn digest(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha1::new();
    let mut b = [0; 65536];
    loop {
        let n = f.read(&mut b)?;
        if n == 0 {
            break;
        }
        h.update(&b[..n]);
    }
    Ok(hex::encode(h.finalize()))
}
fn verified(path: &Path, sha: Option<&str>, size: Option<u64>) -> bool {
    path.is_file()
        && size.map_or(true, |s| {
            fs::metadata(path).map(|m| m.len() == s).unwrap_or(false)
        })
        && sha.map_or(true, |s| {
            digest(path)
                .map(|d| d.eq_ignore_ascii_case(s))
                .unwrap_or(false)
        })
}
fn download(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
) -> Result<()> {
    download_with_progress(c, url, path, sha, size, "", None)
}
fn download_with_progress(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
    label: &str,
    progress: Option<&InstallProgress>,
) -> Result<()> {
    let mut progress = progress.map(|progress| progress.begin(label, url, size));
    if verified(path, sha, size) {
        if let Some(progress) = progress.as_mut() {
            progress.cached(fs::metadata(path)?.len());
        }
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-{}-{sequence}", std::process::id()));
    let result = (|| -> Result<()> {
        let mut response = c.response(url)?;
        if let Some(progress) = progress.as_mut() {
            progress.response_size(size.or_else(|| response.content_length()));
        }
        let mut file = fs::File::create(&tmp)?;
        let mut hash = Sha1::new();
        let mut downloaded = 0_u64;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let n = response.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            file.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
            downloaded += n as u64;
            if let Some(progress) = progress.as_mut() {
                progress.advance(n as u64);
            }
        }
        file.sync_all()?;
        if size.is_some_and(|expected| expected != downloaded)
            || sha.is_some_and(|expected| {
                !hex::encode(hash.finalize()).eq_ignore_ascii_case(expected)
            })
        {
            bail!("artifact verification failed: {url}")
        }
        fs::rename(&tmp, path)?;
        if let Some(progress) = progress.as_mut() {
            progress.completed();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
fn manifest(c: &Client) -> Result<Manifest> {
    let cache = root()?.join("store/version_manifest_v2.json");
    match c.get(MANIFEST).and_then(|b| {
        let m: Manifest = serde_json::from_slice(&b)?;
        Ok((b, m))
    }) {
        Ok((b, m)) => {
            atomic(&cache, &b)?;
            Ok(m)
        }
        Err(e) => {
            if cache.exists() {
                let m: Manifest = serde_json::from_slice(&fs::read(cache)?)
                    .context("cached manifest is invalid")?;
                Ok(m)
            } else {
                Err(e.context("manifest refresh failed and no valid cache exists"))
            }
        }
    }
}
fn installed(id: &str) -> Result<bool> {
    let d = root()?.join("store/versions").join(id);
    if !d.join(format!("{id}.jar")).is_file() {
        return Ok(false);
    }
    let v: Value = serde_json::from_slice(
        &fs::read(d.join(format!("{id}.json"))).context("missing version metadata")?,
    )?;
    Ok(artifacts_present(&v)?)
}
fn artifacts_present(v: &Value) -> Result<bool> {
    let base = root()?.join("store");
    let jar = v
        .pointer("/downloads/client")
        .and_then(|x| x.get("sha1"))
        .and_then(Value::as_str);
    let jpath = base
        .join("versions")
        .join(v["id"].as_str().unwrap_or(""))
        .join(format!("{}.jar", v["id"].as_str().unwrap_or("")));
    if !verified(
        &jpath,
        jar,
        v.pointer("/downloads/client/size").and_then(Value::as_u64),
    ) {
        return Ok(false);
    }
    for l in v["libraries"].as_array().into_iter().flatten() {
        if let Some(a) = l.pointer("/downloads/artifact") {
            let p = base
                .join("libraries")
                .join(a["path"].as_str().unwrap_or(""));
            if !verified(&p, a["sha1"].as_str(), a["size"].as_u64()) {
                return Ok(false);
            }
        }
        if let Some(template) = l.pointer("/natives").and_then(|n| n[os_name()].as_str()) {
            let classifier = template.replace("${arch}", native_arch());
            if let Some(a) = l
                .pointer("/downloads/classifiers")
                .and_then(|d| d.get(&classifier))
            {
                let p = base
                    .join("libraries")
                    .join(a["path"].as_str().unwrap_or(""));
                if !verified(&p, a["sha1"].as_str(), a["size"].as_u64()) {
                    return Ok(false);
                }
            }
        }
    }
    if let Some(ai) = v.get("assetIndex") {
        let p = base
            .join("assets/indexes")
            .join(format!("{}.json", ai["id"].as_str().unwrap_or("")));
        if !verified(&p, ai["sha1"].as_str(), ai["size"].as_u64()) {
            return Ok(false);
        }
        let ix: Value = serde_json::from_slice(&fs::read(p)?)?;
        for obj in ix["objects"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, v)| v)
        {
            let h = obj["hash"].as_str().unwrap_or("");
            let p = base
                .join("assets/objects")
                .join(&h[..h.len().min(2)])
                .join(h);
            if !verified(&p, Some(h), obj["size"].as_u64()) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
struct PlannedArtifact<'a> {
    label: &'a str,
    url: std::borrow::Cow<'a, str>,
    path: PathBuf,
    sha: Option<&'a str>,
    size: Option<u64>,
}

const DEFAULT_DOWNLOAD_CONCURRENCY: usize = 16;
const MAX_DOWNLOAD_CONCURRENCY: usize = 128;

fn download_concurrency(value: Option<&std::ffi::OsStr>) -> Result<usize> {
    let Some(value) = value else {
        return Ok(DEFAULT_DOWNLOAD_CONCURRENCY);
    };
    let count = value
        .to_str()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| (1..=MAX_DOWNLOAD_CONCURRENCY).contains(&n))
        .context("ICRAFTMC_DOWNLOAD_CONCURRENCY must be an integer between 1 and 128")?;
    Ok(count)
}

fn install(c: &Client, id: &str) -> Result<()> {
    let concurrency =
        download_concurrency(std::env::var_os("ICRAFTMC_DOWNLOAD_CONCURRENCY").as_deref())?;
    let mut progress = InstallProgress::new(id)?;
    progress.resolving("Fetching version manifest", Some(MANIFEST));
    let m = manifest(c)?;
    let ver = m
        .versions
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| anyhow!("unknown Minecraft version {id}"))?;
    progress.resolving("Fetching version metadata", Some(&ver.url));
    let bytes = c.get(&ver.url)?;
    if ver
        .sha1
        .as_ref()
        .is_some_and(|s| !hex::encode(Sha1::digest(&bytes)).eq_ignore_ascii_case(s))
        || ver.size.is_some_and(|s| s != bytes.len() as u64)
    {
        bail!("version metadata verification failed")
    }
    let v: Value = serde_json::from_slice(&bytes)?;
    let store = root()?.join("store");
    let vd = store.join("versions").join(id);
    atomic(&vd.join(format!("{id}.json")), &bytes)?;
    let index: Option<Value> = if let Some(ai) = v.get("assetIndex") {
        let url = ai["url"].as_str().context("asset index URL missing")?;
        let path = store
            .join("assets/indexes")
            .join(format!("{}.json", ai["id"].as_str().unwrap_or("")));
        progress.resolving("Discovering asset index", Some(url));
        download(c, url, &path, ai["sha1"].as_str(), ai["size"].as_u64())?;
        Some(serde_json::from_slice(&fs::read(path)?)?)
    } else {
        None
    };
    let mut queue = Vec::new();
    for l in v["libraries"].as_array().into_iter().flatten() {
        if let Some(a) = l.pointer("/downloads/artifact") {
            let path = a["path"]
                .as_str()
                .context("library artifact missing path")?;
            queue.push(PlannedArtifact {
                label: l["name"].as_str().unwrap_or(path),
                url: a["url"].as_str().context("library URL missing")?.into(),
                path: store.join("libraries").join(path),
                sha: a["sha1"].as_str(),
                size: a["size"].as_u64(),
            });
        }
        if let Some(template) = l.pointer("/natives").and_then(|n| n[os_name()].as_str()) {
            let classifier = template.replace("${arch}", native_arch());
            if let Some(a) = l
                .pointer("/downloads/classifiers")
                .and_then(|d| d.get(&classifier))
            {
                let path = a["path"].as_str().context("native path missing")?;
                queue.push(PlannedArtifact {
                    label: path,
                    url: a["url"].as_str().context("native URL missing")?.into(),
                    path: store.join("libraries").join(path),
                    sha: a["sha1"].as_str(),
                    size: a["size"].as_u64(),
                });
            }
        }
    }
    if let Some(index) = &index {
        for (name, object) in index["objects"].as_object().into_iter().flatten() {
            let hash = object["hash"].as_str().context("asset hash missing")?;
            let prefix = &hash[..hash.len().min(2)];
            queue.push(PlannedArtifact {
                label: name,
                url: format!("https://resources.download.minecraft.net/{prefix}/{hash}").into(),
                path: store.join("assets/objects").join(prefix).join(hash),
                sha: Some(hash),
                size: object["size"].as_u64(),
            });
        }
    }
    let client = v
        .pointer("/downloads/client")
        .context("version has no client download")?;
    queue.push(PlannedArtifact {
        label: "Minecraft client",
        url: client["url"].as_str().context("client URL missing")?.into(),
        path: vd.join(format!("{id}.jar")),
        sha: client["sha1"].as_str(),
        size: client["size"].as_u64(),
    });
    // Move each unique path into the plan without cloning paths or metadata bytes.
    let mut paths = std::collections::HashMap::new();
    for artifact in queue {
        paths.entry(artifact.path).or_insert((
            artifact.label,
            artifact.url,
            artifact.sha,
            artifact.size,
        ));
    }
    let mut queue: Vec<_> = paths.into_iter().collect();
    queue.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    progress.plan(queue.iter().map(|(_, (_, _, _, size))| *size));
    let workers = concurrency.min(queue.len());
    progress.set_concurrency(workers);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let error = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let progress = &progress;
            let queue = &queue;
            let next = &next;
            let error = &error;
            scope.spawn(move || {
                loop {
                    if error.lock().unwrap().is_some() {
                        break;
                    }
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((path, (label, url, sha, size))) = queue.get(index) else {
                        break;
                    };
                    if let Err(err) =
                        download_with_progress(c, url, path, *sha, *size, label, Some(progress))
                    {
                        let mut first = error.lock().unwrap();
                        if first.is_none() {
                            *first = Some(err);
                        }
                        break;
                    }
                }
            });
        }
    });
    if let Some(error) = error.into_inner().unwrap() {
        return Err(error);
    }
    progress.verifying();
    if !installed(id)? {
        bail!("installation incomplete")
    }
    progress.finish();
    Ok(())
}
fn load(name: &str) -> Result<ProfileData> {
    Ok(serde_json::from_slice(&fs::read(
        profile_path(name)?.join("profile.json"),
    )?)?)
}
fn save(name: &str, p: &ProfileData) -> Result<()> {
    atomic(
        &profile_path(name)?.join("profile.json"),
        &serde_json::to_vec_pretty(p)?,
    )
}
fn mcmeta(id: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        root()?
            .join("store/versions")
            .join(id)
            .join(format!("{id}.json")),
    )?)?)
}
fn fabric_loader(c: &Client, mc: &str) -> Result<(String, Value)> {
    let a = c.json(&format!(
        "https://meta.fabricmc.net/v2/versions/loader/{mc}"
    ))?;
    let x = a
        .as_array()
        .and_then(|a| a.iter().find(|x| x["loader"]["stable"] == true))
        .ok_or_else(|| anyhow!("no stable Fabric loader for Minecraft {mc}"))?;
    let loader = x["loader"]["version"].as_str().unwrap().to_string();
    let profile = c.json(&format!(
        "https://meta.fabricmc.net/v2/versions/loader/{mc}/{loader}/profile/json"
    ))?;
    Ok((loader, profile))
}
fn fabric_coordinate(name: &str) -> Result<(PathBuf, String)> {
    let (coordinate, extension) = name.rsplit_once('@').unwrap_or((name, "jar"));
    let parts = coordinate.split(':').collect::<Vec<_>>();
    if !(3..=4).contains(&parts.len())
        || parts.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.contains('/')
                || part.contains('\\')
        })
        || extension.is_empty()
        || extension.contains('/')
        || extension.contains('\\')
    {
        bail!("invalid Fabric Maven coordinate: {name}")
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = parts.get(3).map(|x| format!("-{x}")).unwrap_or_default();
    let relative = format!(
        "{}/{}/{}/{}-{}{}.{}",
        group.replace('.', "/"),
        artifact,
        version,
        artifact,
        version,
        classifier,
        extension
    );
    Ok((PathBuf::from(&relative), relative))
}
fn fabric_library(library: &Value) -> Result<(PathBuf, String, Option<&str>, Option<u64>)> {
    if let Some(artifact) = library.pointer("/downloads/artifact") {
        let relative = artifact["path"]
            .as_str()
            .context("Fabric library path missing")?;
        let path = Path::new(relative);
        if path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            bail!("unsafe Fabric library path: {relative}")
        }
        let url = artifact["url"]
            .as_str()
            .context("Fabric library URL missing")?;
        return Ok((
            path.to_path_buf(),
            url.to_owned(),
            artifact["sha1"].as_str(),
            artifact["size"].as_u64(),
        ));
    }
    let name = library["name"]
        .as_str()
        .context("Fabric library Maven coordinate missing")?;
    let (relative, maven_path) = fabric_coordinate(name)?;
    let base = library["url"]
        .as_str()
        .unwrap_or("https://maven.fabricmc.net/");
    let url = format!("{}/{}", base.trim_end_matches('/'), maven_path);
    Ok((relative, url, None, None))
}
fn enable_fabric(c: &Client, p: &mut ProfileData) -> Result<()> {
    let (_, v) = fabric_loader(c, &p.version)?;
    let path = root()?
        .join("store/fabric")
        .join(format!("{}.json", p.version));
    let store = root()?.join("store");
    for library in v["libraries"].as_array().into_iter().flatten() {
        let (relative, url, sha, size) = fabric_library(library)?;
        download(c, &url, &store.join("libraries").join(relative), sha, size)?;
    }
    atomic(&path, &serde_json::to_vec(&v)?)?;
    p.fabric = true;
    Ok(())
}
fn iris(c: &Client, p: &ProfileData) -> Result<(String, Vec<u8>)> {
    let url = format!(
        "https://api.modrinth.com/v2/project/iris/version?game_versions=[\"{}\"]&loaders=[\"fabric\"]",
        p.version
    );
    let a = c.json(&url)?;
    let x = a
        .as_array()
        .and_then(|a| a.iter().find(|x| x["version_type"] == "release"))
        .ok_or_else(|| anyhow!("no stable Iris version compatible with {}", p.version))?;
    let f = x["files"]
        .as_array()
        .and_then(|a| a.iter().find(|f| f["primary"] == true).or(a.first()))
        .ok_or_else(|| anyhow!("Iris release has no file"))?;
    let bytes = c.get(
        f["url"]
            .as_str()
            .ok_or_else(|| anyhow!("Iris URL missing"))?,
    )?;
    let sha = f.pointer("/hashes/sha1").and_then(Value::as_str);
    if sha.is_some_and(|s| !hex::encode(Sha1::digest(&bytes)).eq_ignore_ascii_case(s)) {
        bail!("Iris artifact verification failed")
    }
    Ok((f["filename"].as_str().unwrap_or("iris.jar").into(), bytes))
}
fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}
fn native_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "64"
    } else if cfg!(target_arch = "x86") {
        "32"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "${arch}"
    }
}
fn extract_natives(bytes: &[u8], dest: &Path, excludes: &[String]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let Some(name) = file.enclosed_name() else {
            continue;
        };
        let name_str = name.to_string_lossy().replace('\\', "/");
        if excludes.iter().any(|x| name_str.starts_with(x)) || file.is_dir() {
            continue;
        }
        let target = dest.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(target)?;
        std::io::copy(&mut file, &mut out)?;
    }
    Ok(())
}
fn resolve_launch_username(profile: &ProfileData, requested: Option<&str>) -> Result<String> {
    let username = requested.unwrap_or(&profile.username);
    validate_name(username).context("invalid offline username")?;
    Ok(username.to_owned())
}

fn do_launch(name: &str, requested_username: Option<&str>) -> Result<i32> {
    let mut p = load(name)?;
    p.username = resolve_launch_username(&p, requested_username)?;
    if !installed(&p.version)? {
        bail!("profile Minecraft version is not fully installed")
    }
    let output = Command::new("java")
        .arg("-version")
        .output()
        .context("Java is unavailable; install Java and ensure java is on PATH")?;
    if !output.status.success() {
        bail!(
            "Java is unusable (java -version exited with {})",
            output.status
        );
    }
    let base_meta = mcmeta(&p.version)?;
    let mut meta = base_meta.clone();
    let mut cp = Vec::new();
    let store = root()?.join("store");
    cp.push(
        store
            .join("versions")
            .join(&p.version)
            .join(format!("{}.jar", p.version))
            .to_string_lossy()
            .into_owned(),
    );
    for l in meta["libraries"].as_array().into_iter().flatten() {
        if let Some(path) = l
            .pointer("/downloads/artifact/path")
            .and_then(Value::as_str)
        {
            cp.push(
                store
                    .join("libraries")
                    .join(path)
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }
    let pd = profile_path(name)?;
    let game = pd.join("game");
    let assets = store.join("assets");
    let asset_index = base_meta
        .pointer("/assetIndex/id")
        .and_then(Value::as_str)
        .or_else(|| base_meta.get("assets").and_then(Value::as_str))
        .unwrap_or("legacy");
    let game_assets = prepare_legacy_assets(&base_meta, &assets, &game, asset_index)?;
    let natives = pd.join("natives");
    if natives.exists() {
        fs::remove_dir_all(&natives)?;
    }
    fs::create_dir_all(&natives)?;
    let arch = native_arch();
    for l in base_meta["libraries"].as_array().into_iter().flatten() {
        let rules_allow = l["rules"].as_array().is_none_or(|rules| {
            rules.iter().any(|r| {
                r["action"] == "allow" && (r["os"].is_null() || r["os"]["name"] == os_name())
            })
        });
        if !rules_allow {
            continue;
        }
        let natives_map = &l["natives"];
        let Some(template) = natives_map[os_name()].as_str() else {
            continue;
        };
        let classifier = template.replace("${arch}", arch);
        let Some(a) = l
            .pointer("/downloads/classifiers")
            .and_then(|x| x.get(&classifier))
        else {
            continue;
        };
        let rel = a["path"].as_str().context("native path missing")?;
        let jar = store.join("libraries").join(rel);
        if !verified(&jar, a["sha1"].as_str(), a["size"].as_u64()) {
            bail!(
                "native library missing or corrupt; reinstall Minecraft version {}",
                p.version
            );
        }
        let excludes = l["extract"]["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        extract_natives(&fs::read(jar)?, &natives, &excludes)?;
    }
    if p.fabric {
        let fp = store.join("fabric").join(format!("{}.json", p.version));
        if !fp.exists() {
            bail!("Fabric profile missing; toggle Fabric off and on with network access")
        };
        let fabric: Value = serde_json::from_slice(&fs::read(fp)?)?;
        for l in fabric["libraries"].as_array().into_iter().flatten() {
            let (relative, _, sha, size) = fabric_library(l)?;
            let library = store.join("libraries").join(relative);
            if !verified(&library, sha, size) {
                bail!("Fabric library missing or corrupt: {}", library.display());
            }
            cp.push(library.to_string_lossy().into_owned());
        }
        if let Some(args) = fabric.pointer("/arguments/jvm").and_then(Value::as_array) {
            let merged = meta["arguments"]["jvm"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(args.iter().cloned())
                .collect::<Vec<_>>();
            meta["arguments"]["jvm"] = Value::Array(merged);
        }
        if let Some(args) = fabric.pointer("/arguments/game").and_then(Value::as_array) {
            let merged = meta["arguments"]["game"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(args.iter().cloned())
                .collect::<Vec<_>>();
            meta["arguments"]["game"] = Value::Array(merged);
        }
        if let Some(main) = fabric.get("mainClass") {
            meta["mainClass"] = main.clone();
        }
    }
    let classpath = cp.join(if cfg!(windows) { ";" } else { ":" });
    let mut args = vec!["-cp".to_string(), classpath.clone()];
    let main = meta["mainClass"]
        .as_str()
        .ok_or_else(|| anyhow!("version metadata missing mainClass"))?;
    if let Some(jvm) = meta.pointer("/arguments/jvm").and_then(Value::as_array) {
        for a in jvm {
            if let Some(s) = a.as_str() {
                args.push(substitute(
                    s,
                    &p,
                    &game,
                    &assets,
                    &natives,
                    asset_index,
                    &game_assets,
                ));
            }
        }
    } else {
        args.push(substitute(
            "-Djava.library.path=${natives_directory}",
            &p,
            &game,
            &assets,
            &natives,
            asset_index,
            &game_assets,
        ));
    }
    args.push(main.into());
    if let Some(m) = meta.get("minecraftArguments").and_then(Value::as_str) {
        args.extend(
            legacy_args(m)
                .iter()
                .map(|x| substitute(x, &p, &game, &assets, &natives, asset_index, &game_assets)),
        );
    } else {
        for a in meta
            .pointer("/arguments/game")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(s) = a.as_str() {
                args.push(substitute(
                    s,
                    &p,
                    &game,
                    &assets,
                    &natives,
                    asset_index,
                    &game_assets,
                ));
            } else if game_argument_allowed(a) {
                if let Some(v) = a["value"].as_str() {
                    args.push(substitute(
                        v,
                        &p,
                        &game,
                        &assets,
                        &natives,
                        asset_index,
                        &game_assets,
                    ))
                } else if let Some(v) = a["value"].as_array() {
                    args.extend(v.iter().filter_map(Value::as_str).map(|s| {
                        substitute(s, &p, &game, &assets, &natives, asset_index, &game_assets)
                    }))
                }
            }
        }
    }
    for arg in &mut args {
        *arg = arg.replace("${classpath}", &classpath);
    }
    let mut cmd = Command::new("java");
    cmd.args(args).current_dir(&game);
    let status = cmd.status().context("failed to start Java")?;
    Ok(status.code().unwrap_or(1))
}
// This launcher enables no optional Minecraft features (demo, custom resolution,
// or quick play). Rules are evaluated in order; the last matching rule wins.
fn game_argument_allowed(argument: &Value) -> bool {
    let Some(rules) = argument.get("rules") else {
        return true;
    };
    let Some(rules) = rules.as_array() else {
        return false;
    };
    let mut allowed = false;
    for rule in rules {
        let os_matches = rule.get("os").is_none_or(|os| {
            os.as_object().is_some_and(|conditions| {
                conditions.iter().all(|(key, value)| match key.as_str() {
                    "name" => value.as_str() == Some(os_name()),
                    "arch" => value.as_str() == Some(std::env::consts::ARCH),
                    _ => false,
                })
            })
        });
        let features_match = rule.get("features").is_none_or(|features| {
            features.as_object().is_some_and(|features| {
                features
                    .values()
                    .all(|value| value.as_bool() == Some(false))
            })
        });
        if os_matches && features_match {
            match rule["action"].as_str() {
                Some("allow") => allowed = true,
                Some("disallow") => allowed = false,
                _ => {}
            }
        }
    }
    allowed
}
fn legacy_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            token.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                token.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !token.is_empty() {
                out.push(std::mem::take(&mut token));
            }
        } else {
            token.push(ch);
        }
    }
    if escaped {
        token.push('\\');
    }
    if !token.is_empty() {
        out.push(token);
    }
    out
}
fn prepare_legacy_assets(
    meta: &Value,
    assets: &Path,
    game: &Path,
    index_id: &str,
) -> Result<PathBuf> {
    let Some(id) = meta.pointer("/assetIndex/id").and_then(Value::as_str) else {
        return Ok(assets.to_path_buf());
    };
    let index: Value = serde_json::from_slice(&fs::read(
        assets.join("indexes").join(format!("{id}.json")),
    )?)?;
    let virtual_assets = index["virtual"].as_bool() == Some(true);
    let map_resources = index["map_to_resources"].as_bool() == Some(true);
    let virtual_dir = assets.join("virtual").join(index_id);
    let resources_dir = game.join("resources");
    if virtual_assets || map_resources {
        for (name, object) in index["objects"].as_object().into_iter().flatten() {
            let relative = Path::new(name);
            if !relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                bail!("invalid asset path: {name}");
            }
            let hash = object["hash"].as_str().context("asset hash missing")?;
            let source = assets
                .join("objects")
                .join(&hash[..hash.len().min(2)])
                .join(hash);
            for destination in [
                virtual_assets.then_some(&virtual_dir),
                map_resources.then_some(&resources_dir),
            ]
            .into_iter()
            .flatten()
            {
                let target = destination.join(relative);
                if !verified(&target, Some(hash), object["size"].as_u64()) {
                    atomic(&target, &fs::read(&source)?)?;
                }
            }
        }
    }
    Ok(if virtual_assets {
        virtual_dir
    } else {
        assets.to_path_buf()
    })
}

fn substitute(
    s: &str,
    p: &ProfileData,
    g: &Path,
    a: &Path,
    n: &Path,
    asset_index: &str,
    game_assets: &Path,
) -> String {
    s.replace("${auth_player_name}", &p.username)
        .replace("${version_name}", &p.version)
        .replace("${game_directory}", &g.to_string_lossy())
        .replace("${assets_root}", &a.to_string_lossy())
        .replace("${assets_index_name}", asset_index)
        .replace("${game_assets}", &game_assets.to_string_lossy())
        .replace("${user_type}", "legacy")
        .replace("${auth_uuid}", "00000000000000000000000000000000")
        .replace("${auth_access_token}", "0")
        .replace("${clientid}", "")
        .replace("${user_properties}", "{}")
        .replace("${version_type}", "release")
        .replace("${natives_directory}", &n.to_string_lossy())
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    let c = Client::new();
    match cli.command {
        Top::Versions => {
            let versions = root()?.join("store/versions");
            if versions.exists() {
                for entry in fs::read_dir(versions)? {
                    let entry = entry?;
                    let id = entry.file_name();
                    let id = id.to_string_lossy();
                    if entry.file_type()?.is_dir() && installed(&id)? {
                        println!("{id}")
                    }
                }
            }
        }
        Top::List {
            query,
            release_only,
            sort,
            limit,
        } => {
            let m = manifest(&c)?;
            let query = query.map(|q| q.to_lowercase());
            let mut versions: Vec<_> = m
                .versions
                .into_iter()
                .filter(|v| {
                    (!release_only || v.kind == "release")
                        && query
                            .as_ref()
                            .is_none_or(|q| v.id.to_lowercase().contains(q))
                })
                .collect();
            match sort {
                VersionSort::Newest => versions.sort_by(|a, b| b.release_time.cmp(&a.release_time)),
                VersionSort::Oldest => versions.sort_by(|a, b| a.release_time.cmp(&b.release_time)),
                VersionSort::Id => versions.sort_by(|a, b| a.id.cmp(&b.id)),
            }
            for v in versions.into_iter().take(limit.unwrap_or(usize::MAX)) {
                println!("{}\t{}", v.id, v.kind)
            }
        }
        Top::Install { id } => {
            install(&c, &id)?;
            println!("Installed {id}")
        }
        Top::Uninstall { id } => {
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
                || id.contains("..")
            {
                bail!("invalid Minecraft version ID")
            }
            if !installed(&id)? {
                bail!("version {id} is not installed")
            }
            let profiles = root()?.join("profiles");
            if profiles.exists() {
                for entry in fs::read_dir(profiles)? {
                    let path = entry?.path().join("profile.json");
                    if path.is_file() {
                        let data: ProfileData = serde_json::from_slice(&fs::read(path)?)?;
                        if data.version == id {
                            bail!(
                                "version {id} is used by a profile; change or delete that profile first"
                            )
                        }
                    }
                }
            }
            fs::remove_dir_all(root()?.join("store/versions").join(&id))?;
            println!("Uninstalled {id}")
        }
        Top::Profile { command } => match command {
            Profile::Create {
                name,
                version,
                username,
            } => {
                validate_name(&name)?;
                validate_name(&username)?;
                if !installed(&version)? {
                    bail!("install Minecraft version {version} first")
                }
                let dir = profile_path(&name)?;
                if dir.exists() {
                    bail!("profile already exists")
                }
                for d in ["saves", "config", "mods", "resourcepacks", "shaderpacks"] {
                    fs::create_dir_all(dir.join("game").join(d))?
                }
                save(
                    &name,
                    &ProfileData {
                        version,
                        username,
                        fabric: false,
                        iris: false,
                        managed_iris: None,
                    },
                )?;
                println!("Created {name}")
            }
            Profile::List => {
                let d = root()?.join("profiles");
                if d.exists() {
                    for e in fs::read_dir(d)? {
                        let e = e?;
                        if e.path().join("profile.json").exists() {
                            println!("{}", e.file_name().to_string_lossy())
                        }
                    }
                }
            }
            Profile::Show { name } => println!("{}", serde_json::to_string_pretty(&load(&name)?)?),
            Profile::SetVersion { name, version } => {
                let mut p = load(&name)?;
                if !installed(&version)? {
                    bail!("version {version} is not fully installed")
                }
                let mut replacement = None;
                if p.fabric {
                    let mut candidate = ProfileData {
                        version: version.clone(),
                        ..p.clone()
                    };
                    enable_fabric(&c, &mut candidate)?;
                    if p.iris {
                        let candidate = ProfileData {
                            version: version.clone(),
                            ..p.clone()
                        };
                        let (_, bytes) = iris(&c, &candidate)?;
                        let file = format!(
                            "icraftmc-iris-{}.jar",
                            &hex::encode(Sha1::digest(&bytes))[..16]
                        );
                        let path = profile_path(&name)?.join("game/mods").join(&file);
                        atomic(&path, &bytes)?;
                        replacement = Some((file, path));
                    }
                }
                let old_managed = p.managed_iris.clone();
                p.version = version;
                if let Some((file, _)) = &replacement {
                    p.managed_iris = Some(file.clone());
                }
                if let Err(e) = save(&name, &p) {
                    if let Some((_, path)) = replacement {
                        let old_path = old_managed
                            .as_ref()
                            .map(|old| profile_path(&name).map(|d| d.join("game/mods").join(old)))
                            .transpose()?;
                        if old_path.as_ref() != Some(&path) {
                            let _ = fs::remove_file(path);
                        }
                    }
                    return Err(e);
                }
                if let Some(old) = old_managed.filter(|old| Some(old) != p.managed_iris.as_ref()) {
                    let _ = fs::remove_file(profile_path(&name)?.join("game/mods").join(old));
                }
            }
            Profile::Delete { name } => fs::remove_dir_all(profile_path(&name)?)?,
            Profile::Fabric { name, action } => {
                let mut p = load(&name)?;
                match action {
                    Toggle::Enable => enable_fabric(&c, &mut p)?,
                    Toggle::Disable => {
                        if p.iris {
                            bail!("disable Iris before Fabric")
                        }
                        p.fabric = false;
                    }
                }
                save(&name, &p)?
            }
            Profile::Iris { name, action } => {
                let mut p = load(&name)?;
                match action {
                    Toggle::Enable => {
                        if !installed(&p.version)? {
                            bail!("profile version not installed")
                        }
                        if !p.fabric {
                            enable_fabric(&c, &mut p)?
                        }
                        let (file, data) = iris(&c, &p)?;
                        let path = profile_path(&name)?.join("game/mods").join(&file);
                        atomic(&path, &data)?;
                        p.managed_iris = Some(file);
                        p.iris = true
                    }
                    Toggle::Disable => {
                        if let Some(file) = p.managed_iris.take() {
                            let _ =
                                fs::remove_file(profile_path(&name)?.join("game/mods").join(file));
                        }
                        p.iris = false;
                    }
                }
                save(&name, &p)?
            }
        },
        Top::Launch { name, username } => {
            std::process::exit(do_launch(&name, username.as_deref())?)
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        net::TcpListener,
        sync::{
            Arc, Mutex, OnceLock,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::Duration,
    };

    static ENV_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    #[test]
    fn download_concurrency_override_validates_bounds() {
        use std::ffi::OsStr;
        assert_eq!(download_concurrency(None).unwrap(), 16);
        for value in ["1", "16", "128"] {
            assert_eq!(
                download_concurrency(Some(OsStr::new(value))).unwrap(),
                value.parse::<usize>().unwrap()
            );
        }
        for value in ["", "0", "129", "-1", "abc", "99999999999999999999999999999"] {
            assert!(download_concurrency(Some(OsStr::new(value))).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert!(download_concurrency(Some(OsStr::from_bytes(b"\xff"))).is_err());
        }
    }

    #[test]
    fn download_progress_streams_before_completion() {
        let home = Home::new();
        // The server withholds the last chunk until the observer has inspected progress.
        // Exercise declared size, HTTP length fallback, and an unknown chunked total.
        for (index, declared, chunked, aggregate) in [
            (0, Some(8192), false, false),
            (1, None, false, false),
            (2, None, true, false),
            (3, Some(8192), true, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
            let (release, resume) = std::sync::mpsc::channel();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 8192];
                stream.read(&mut request).unwrap();
                if chunked {
                    stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1000\r\n").unwrap();
                } else {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n",
                        )
                        .unwrap();
                }
                stream.write_all(&[b'x'; 4096]).unwrap();
                if chunked {
                    stream.write_all(b"\r\n").unwrap();
                }
                stream.flush().unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
                if chunked {
                    stream.write_all(b"1000\r\n").unwrap();
                }
                stream.write_all(&[b'x'; 4096]).unwrap();
                if chunked {
                    stream.write_all(b"\r\n0\r\n\r\n").unwrap();
                }
            });
            let mut progress = InstallProgress::new("stream").unwrap();
            progress.plan([if aggregate { Some(8192) } else { declared }]);
            let observer = progress.observer();
            let observer = thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                while observer.snapshot().network < 4096 && std::time::Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(2));
                }
                let stats = observer.snapshot();
                let snapshot = (stats.network, stats.total, stats.completed);
                release.send(()).unwrap();
                snapshot
            });
            let path = home.dir.join(format!("stream-{index}"));
            download_with_progress(
                &client,
                "https://piston-meta.mojang.com/slow",
                &path,
                Some(&sha(&[b'x'; 8192])),
                declared,
                "streamed artifact",
                Some(&mut progress),
            )
            .unwrap();
            let (position, length, completed_before_eof) = observer.join().unwrap();
            assert_eq!(completed_before_eof, 0);
            server.join().unwrap();
            assert_eq!(
                position, 4096,
                "progress must advance before the last chunk arrives"
            );
            assert_eq!(
                length,
                if chunked && !aggregate {
                    None
                } else {
                    Some(8192)
                }
            );
            let stats = progress.observer().snapshot();
            assert_eq!(stats.network, 8192);
            assert_eq!(stats.completed, 1);
            assert_eq!(stats.cached, 0);
            assert_eq!(fs::read(path).unwrap(), [b'x'; 8192]);
        }
    }

    #[test]
    fn download_progress_counts_verified_cache_without_network() {
        let home = Home::new();
        let client = Client::test("http://127.0.0.1:0".into());
        let mut progress = InstallProgress::new("cached").unwrap();
        progress.plan([Some(6), None]);
        for (name, size) in [("first.jar", Some(6)), ("second.jar", None)] {
            let path = home.dir.join(name);
            fs::write(&path, b"cached").unwrap();
            download_with_progress(
                &client,
                "unused",
                &path,
                Some(&sha(b"cached")),
                size,
                name,
                Some(&mut progress),
            )
            .unwrap();
        }
        let stats = progress.observer().snapshot();
        assert_eq!(stats.processed, 12);
        assert_eq!(stats.network, 0);
        assert_eq!(stats.completed, 2);
        assert_eq!(stats.cached, 2);
        assert_eq!(stats.total, Some(12));
    }

    #[test]
    fn download_progress_integrity_failure_removes_partial_and_stops_on_drop() {
        let home = Home::new();
        let server = Fixture::new(HashMap::from([("/bad".into(), b"bad".to_vec())]));
        let path = home.dir.join("bad.jar");
        let mut progress = InstallProgress::new("bad").unwrap();
        progress.plan([Some(3)]);
        let observer = progress.observer();
        assert!(
            download_with_progress(
                &Client::test(server.base.clone()),
                "https://piston-meta.mojang.com/bad",
                &path,
                Some(&sha(b"good")),
                Some(3),
                "bad.jar",
                Some(&mut progress)
            )
            .is_err()
        );
        assert!(!path.exists());
        assert!(fs::read_dir(&home.dir).unwrap().next().is_none());
        drop(progress);
        let stats = observer.snapshot();
        assert!(stats.stopped);
        assert!(!stats.success);
        assert_eq!(stats.completed, 0);
    }

    struct Home {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: Option<std::ffi::OsString>,
        dir: PathBuf,
    }
    impl Home {
        fn new() -> Self {
            let lock = ENV_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();
            let dir = std::env::temp_dir().join(format!(
                "icraft-fixture-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&dir).unwrap();
            let previous = std::env::var_os("HOME");
            // The test-only lock serializes all HOME-mutating fixture tests.
            unsafe { std::env::set_var("HOME", &dir) };
            Self {
                _lock: lock,
                previous,
                dir,
            }
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            if let Some(value) = self.previous.take() {
                unsafe { std::env::set_var("HOME", value) };
            } else {
                unsafe { std::env::remove_var("HOME") };
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct Fixture {
        base: String,
        requests: Arc<Mutex<HashMap<String, usize>>>,
        stop: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }
    impl Fixture {
        fn new(routes: HashMap<String, Vec<u8>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let routes = Arc::new(routes);
            let stop = Arc::new(AtomicBool::new(false));
            let requests = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
            let counts = requests.clone();
            let (r, s) = (routes.clone(), stop.clone());
            let thread = thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                            let mut request = [0u8; 8192];
                            let n = stream.read(&mut request).unwrap_or(0);
                            let line = String::from_utf8_lossy(&request[..n]);
                            let path = line
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("/")
                                .split('?')
                                .next()
                                .unwrap_or("/");
                            *counts.lock().unwrap().entry(path.to_owned()).or_default() += 1;
                            let body = r.get(path).cloned();
                            let (status, bytes) = body
                                .map_or(("404 Not Found", b"missing".to_vec()), |b| ("200 OK", b));
                            let _ = write!(
                                stream,
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = stream.write_all(&bytes);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2))
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                base,
                requests,
                stop,
                thread: Some(thread),
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha1::digest(bytes))
    }
    fn fixture_manifest(meta: &[u8]) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"versions":[
            {"id":"1.0","type":"release","url":"https://piston-meta.mojang.com/version.json","sha1":sha(meta),"size":meta.len()},
            {"id":"snap","type":"snapshot","url":"https://piston-meta.mojang.com/version.json"}
        ]})).unwrap()
    }

    #[test]
    fn manifest_refresh_falls_back_to_valid_cache() {
        let _home = Home::new();
        let metadata = b"{}";
        let server = Fixture::new(HashMap::from([(
            String::from("/mc/game/version_manifest_v2.json"),
            fixture_manifest(metadata),
        )]));
        let client = Client::test(server.base.clone());
        assert_eq!(manifest(&client).unwrap().versions.len(), 2);
        let cache = root().unwrap().join("store/version_manifest_v2.json");
        assert!(cache.is_file());
        // A server with no manifest returns 404; the previously refreshed cache remains usable.
        let unavailable = Client::test(Fixture::new(HashMap::new()).base.clone());
        assert_eq!(manifest(&unavailable).unwrap().versions[0].id, "1.0");
    }

    #[test]
    fn fabric_name_only_library_downloads_from_maven_fixture() {
        let _home = Home::new();
        let library = b"fabric-library-jar";
        let profile = serde_json::to_vec(&serde_json::json!({
            "libraries": [{"name":"net.fabricmc:tiny-remapper:0.10.3"}]
        }))
        .unwrap();
        let server = Fixture::new(HashMap::from([
            (
                "/v2/versions/loader/1.0".into(),
                serde_json::to_vec(&serde_json::json!([
                    {"loader":{"stable":true,"version":"0.16.0"}}
                ]))
                .unwrap(),
            ),
            (
                "/v2/versions/loader/1.0/0.16.0/profile/json".into(),
                profile,
            ),
            (
                "/net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar".into(),
                library.to_vec(),
            ),
        ]));
        let mut p = ProfileData {
            version: "1.0".into(),
            username: "Alex".into(),
            fabric: false,
            iris: false,
            managed_iris: None,
        };
        enable_fabric(&Client::test(server.base.clone()), &mut p).unwrap();
        assert!(p.fabric);
        assert_eq!(
            fs::read(root().unwrap().join(
                "store/libraries/net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar"
            ))
            .unwrap(),
            library
        );
        let cached: Value = serde_json::from_slice(
            &fs::read(root().unwrap().join("store/fabric/1.0.json")).unwrap(),
        )
        .unwrap();
        let (relative, url, _, _) = fabric_library(&cached["libraries"][0]).unwrap();
        assert_eq!(
            relative.to_string_lossy(),
            "net/fabricmc/tiny-remapper/0.10.3/tiny-remapper-0.10.3.jar"
        );
        assert!(url.ends_with("/tiny-remapper-0.10.3.jar"));
        assert!(fabric_coordinate("../../oops:bad:1").is_err());
    }

    #[test]
    fn install_downloads_artifacts_concurrently() {
        let _home = Home::new();
        let old = std::env::var_os("ICRAFTMC_DOWNLOAD_CONCURRENCY");
        unsafe { std::env::set_var("ICRAFTMC_DOWNLOAD_CONCURRENCY", "2") };
        let jar = b"client";
        let library = b"library";
        let metadata = serde_json::to_vec(&serde_json::json!({
            "id": "1.0", "libraries": [{"name": "fixture", "downloads": {"artifact": {
                "path": "fixture/library.jar", "url": "https://piston-meta.mojang.com/library.jar",
                "sha1": sha(library), "size": library.len()
            }}}],
            "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
                "sha1": sha(jar), "size": jar.len()}}
        }))
        .unwrap();
        let manifest = fixture_manifest(&metadata);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
        let server = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut pending = Vec::new();
            while pending.len() < 2 && std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut request = [0; 4096];
                        let n = stream.read(&mut request).unwrap();
                        let request = String::from_utf8_lossy(&request[..n]);
                        let path = request.split_whitespace().nth(1).unwrap();
                        let body = match path {
                            "/mc/game/version_manifest_v2.json" => manifest.as_slice(),
                            "/version.json" => metadata.as_slice(),
                            "/client.jar" => {
                                pending.push((stream, jar.as_slice()));
                                continue;
                            }
                            "/library.jar" => {
                                pending.push((stream, library.as_slice()));
                                continue;
                            }
                            _ => panic!("unexpected request: {path}"),
                        };
                        write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .unwrap();
                        stream.write_all(body).unwrap();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            let overlap = pending.len();
            for (mut stream, body) in pending {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
            overlap
        });
        let result = install(&client, "1.0");
        match old {
            Some(value) => unsafe { std::env::set_var("ICRAFTMC_DOWNLOAD_CONCURRENCY", value) },
            None => unsafe { std::env::remove_var("ICRAFTMC_DOWNLOAD_CONCURRENCY") },
        }
        assert_eq!(server.join().unwrap(), 2, "artifact requests must overlap");
        result.unwrap();
        assert!(installed("1.0").unwrap());
    }

    #[test]
    fn install_downloads_assets_and_reuses_verified_cache() {
        let _home = Home::new();
        let jar = b"client";
        let library = b"library";
        let asset = b"asset";
        let hash = sha(asset);
        let index = serde_json::to_vec(&serde_json::json!({"objects": {
            "fixture": {"hash": hash, "size": asset.len()},
            "same bytes, another logical name": {"hash": hash, "size": asset.len()}
        }}))
        .unwrap();
        let metadata = serde_json::to_vec(&serde_json::json!({
            "id": "1.0", "libraries": [{"name": "fixture:library:1", "downloads": {
                "artifact": {"path": "fixture/library.jar", "url": "https://piston-meta.mojang.com/library.jar",
                    "sha1": sha(library), "size": library.len()}
            }}],
            "downloads": {"client": {"url": "https://piston-meta.mojang.com/client.jar",
                "sha1": sha(jar), "size": jar.len()}},
            "assetIndex": {"id": "fixture", "url": "https://piston-meta.mojang.com/index.json",
                "sha1": sha(&index), "size": index.len()}
        }))
        .unwrap();
        let server = Fixture::new(HashMap::from([
            (
                "/mc/game/version_manifest_v2.json".into(),
                fixture_manifest(&metadata),
            ),
            ("/version.json".into(), metadata.clone()),
            ("/client.jar".into(), jar.to_vec()),
            ("/library.jar".into(), library.to_vec()),
            ("/index.json".into(), index),
            (format!("/{}/{}", &hash[..2], hash), asset.to_vec()),
        ]));
        install(&Client::test(server.base.clone()), "1.0").unwrap();
        assert_eq!(
            fs::read(
                root()
                    .unwrap()
                    .join("store/assets/objects")
                    .join(&hash[..2])
                    .join(&hash)
            )
            .unwrap(),
            asset
        );
        assert_eq!(
            server
                .requests
                .lock()
                .unwrap()
                .get(&format!("/{}/{}", &hash[..2], hash)),
            Some(&1)
        );
        assert_eq!(server.requests.lock().unwrap().values().sum::<usize>(), 6);
        // Metadata remains available but every artifact route now returns 404.
        let cached = Fixture::new(HashMap::from([
            (
                "/mc/game/version_manifest_v2.json".into(),
                fixture_manifest(&metadata),
            ),
            ("/version.json".into(), metadata),
        ]));
        install(&Client::test(cached.base.clone()), "1.0").unwrap();
        assert_eq!(cached.requests.lock().unwrap().values().sum::<usize>(), 2);
        assert!(installed("1.0").unwrap());
    }

    #[test]
    fn install_verifies_downloads_and_rejects_hash_mismatch() {
        let _home = Home::new();
        let jar = b"fixture-client-jar";
        let metadata = serde_json::to_vec(&serde_json::json!({"id":"1.0","downloads":{"client":{"url":"https://piston-meta.mojang.com/client.jar","sha1":sha(jar),"size":jar.len()}},"libraries":[]})).unwrap();
        let manifest_bytes = fixture_manifest(&metadata);
        let server = Fixture::new(HashMap::from([
            (
                String::from("/mc/game/version_manifest_v2.json"),
                manifest_bytes,
            ),
            (String::from("/version.json"), metadata),
            (String::from("/client.jar"), jar.to_vec()),
        ]));
        let client = Client::test(server.base.clone());
        install(&client, "1.0").unwrap();
        assert!(installed("1.0").unwrap());
        assert!(!root().unwrap().join("profiles").exists());

        let _ = fs::remove_dir_all(root().unwrap().join("store"));
        let bad = b"wrong-client-jar";
        let metadata = serde_json::to_vec(&serde_json::json!({"id":"1.0","downloads":{"client":{"url":"https://piston-meta.mojang.com/client.jar","sha1":sha(jar),"size":jar.len()}},"libraries":[]})).unwrap();
        let server = Fixture::new(HashMap::from([
            (
                String::from("/mc/game/version_manifest_v2.json"),
                fixture_manifest(&metadata),
            ),
            (String::from("/version.json"), metadata),
            (String::from("/client.jar"), bad.to_vec()),
        ]));
        assert!(install(&Client::test(server.base.clone()), "1.0").is_err());
        assert!(!root().unwrap().join("store/versions/1.0/1.0.jar").exists());
    }

    #[cfg(unix)]
    #[test]
    fn profiles_are_isolated_and_launch_uses_profile_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let _home = Home::new();
        let jar = b"jar";
        let metadata = serde_json::json!({"id":"1.0","mainClass":"fixture.Main","downloads":{"client":{"sha1":sha(jar),"size":jar.len()}},"libraries":[],"minecraftArguments":"--username ${auth_player_name} --gameDir ${game_directory} --assetsDir ${game_assets} --assetIndex ${assets_index_name}"});
        let store = root().unwrap().join("store/versions/1.0");
        fs::create_dir_all(&store).unwrap();
        fs::write(
            store.join("1.0.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        fs::write(store.join("1.0.jar"), jar).unwrap();
        for (name, username) in [("A", "Alex"), ("B", "Blair")] {
            let dir = profile_path(name).unwrap();
            fs::create_dir_all(dir.join("game/saves")).unwrap();
            fs::create_dir_all(dir.join("game/mods")).unwrap();
            fs::create_dir_all(dir.join("game/resourcepacks")).unwrap();
            fs::create_dir_all(dir.join("game/shaderpacks")).unwrap();
            save(
                name,
                &ProfileData {
                    version: "1.0".into(),
                    username: username.into(),
                    fabric: false,
                    iris: false,
                    managed_iris: None,
                },
            )
            .unwrap();
        }
        fs::write(
            profile_path("A").unwrap().join("game/saves/only-a"),
            b"save",
        )
        .unwrap();
        assert!(
            !profile_path("B")
                .unwrap()
                .join("game/saves/only-a")
                .exists()
        );
        let bindir = _home.dir.join("bin");
        fs::create_dir_all(&bindir).unwrap();
        let capture = _home.dir.join("args");
        let java = bindir.join("java");
        fs::write(
            &java,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                capture.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
        let previous_path = std::env::var_os("PATH");
        unsafe { std::env::set_var("PATH", &bindir) };
        let profile_file = profile_path("A").unwrap().join("profile.json");
        let mut legacy: Value = serde_json::from_slice(&fs::read(&profile_file).unwrap()).unwrap();
        legacy["last_launch_username"] = "Previous".into();
        let original = serde_json::to_vec(&legacy).unwrap();
        fs::write(&profile_file, &original).unwrap();

        assert_eq!(do_launch("A", None).unwrap(), 0);
        let legacy_args = fs::read_to_string(&capture).unwrap();
        assert!(legacy_args.contains("--assetIndex\nlegacy"));
        assert!(legacy_args.contains(&format!(
            "--assetsDir\n{}",
            root().unwrap().join("store/assets").display()
        )));
        assert!(
            fs::read_to_string(&capture)
                .unwrap()
                .contains("--username\nAlex")
        );
        assert_eq!(do_launch("A", Some("Override")).unwrap(), 0);
        assert!(
            fs::read_to_string(&capture)
                .unwrap()
                .contains("--username\nOverride")
        );
        assert_eq!(do_launch("A", None).unwrap(), 0);
        assert!(
            fs::read_to_string(&capture)
                .unwrap()
                .contains("--username\nAlex")
        );
        assert_eq!(fs::read(&profile_file).unwrap(), original);
        assert!(do_launch("A", Some("bad name")).is_err());
        assert_eq!(fs::read(&profile_file).unwrap(), original);
        assert_eq!(do_launch("B", None).unwrap(), 0);
        let args = fs::read_to_string(&capture).unwrap();
        assert!(args.contains("--username\nBlair"));
        assert!(args.contains(profile_path("B").unwrap().join("game").to_str().unwrap()));

        // Modern version metadata supplies its own -cp, which must not override
        // the launcher classpath with an empty value, with or without Fabric.
        let library = root().unwrap().join("store/libraries/fixture/base.jar");
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::write(&library, b"base").unwrap();
        let mut modern = metadata.clone();
        modern.as_object_mut().unwrap().remove("minecraftArguments");
        modern["libraries"] =
            serde_json::json!([{"downloads":{"artifact":{"path":"fixture/base.jar"}}}]);
        let assets_dir = root().unwrap().join("store/assets");
        let index = serde_json::to_vec(&serde_json::json!({"objects": {}})).unwrap();
        fs::create_dir_all(assets_dir.join("indexes")).unwrap();
        fs::write(assets_dir.join("indexes/fixture-index.json"), &index).unwrap();
        modern["assetIndex"] =
            serde_json::json!({"id":"fixture-index", "sha1":sha(&index), "size":index.len()});
        modern["assets"] = "different-name".into();
        modern["arguments"] = serde_json::json!({"jvm":["-cp", "${classpath}"], "game":[
            "--assetIndex", "${assets_index_name}", "--assetsDir", "${assets_root}",
            "--username", "${auth_player_name}",
            {"rules":[{"action":"allow","features":{"has_quick_plays_support":true}}],"value":["--quickPlayPath","${quickPlayPath}"]},
            {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}],"value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
            {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],"value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]},
            {"rules":[{"action":"allow","features":{"is_quick_play_realms":true}}],"value":["--quickPlayRealms","${quickPlayRealms}"]},
            {"rules":[{"action":"allow","features":{"is_demo_user":true}}],"value":"--demo"},
            {"rules":[{"action":"allow","features":{"has_custom_resolution":true}}],"value":["--width","${resolution_width}"]},
            {"rules":[{"action":"allow","features":{"is_demo_user":false}}],"value":"--not-demo"},
            {"rules":[{"action":"allow"},{"action":"disallow","os":{"name":os_name()}}],"value":"--excluded"},
            {"rules":[{"action":"disallow"},{"action":"allow","os":{"name":os_name()}}],"value":["--included","yes"]}
        ]});
        fs::write(store.join("1.0.json"), serde_json::to_vec(&modern).unwrap()).unwrap();
        let fabric_library_path = root()
            .unwrap()
            .join("store/libraries/net/fabricmc/loader/1/loader-1.jar");
        fs::create_dir_all(fabric_library_path.parent().unwrap()).unwrap();
        fs::write(&fabric_library_path, b"loader").unwrap();
        let fabric_path = root().unwrap().join("store/fabric/1.0.json");
        fs::create_dir_all(fabric_path.parent().unwrap()).unwrap();
        fs::write(
            &fabric_path,
            serde_json::to_vec(&serde_json::json!({
                "mainClass":"fixture.FabricMain",
                "libraries":[{"name":"net.fabricmc:loader:1"}],
                "arguments":{"game":[
                    {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],"value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]},
                    "--fabric-fixture"
                ]}
            }))
            .unwrap(),
        )
        .unwrap();
        for fabric in [false, true] {
            let mut profile = load("A").unwrap();
            profile.fabric = fabric;
            save("A", &profile).unwrap();
            assert_eq!(do_launch("A", None).unwrap(), 0);
            let captured = fs::read_to_string(&capture).unwrap();
            let args: Vec<_> = captured.lines().collect();
            let main = if fabric {
                "fixture.FabricMain"
            } else {
                "fixture.Main"
            };
            let main_index = args.iter().position(|arg| *arg == main).unwrap();
            let cp_index = args[..main_index]
                .iter()
                .rposition(|arg| *arg == "-cp")
                .unwrap();
            let paths: Vec<_> = std::env::split_paths(args[cp_index + 1]).collect();
            assert!(paths.contains(&store.join("1.0.jar")));
            assert!(paths.contains(&library));
            assert_eq!(paths.contains(&fabric_library_path), fabric);
            let game_args = &args[main_index + 1..];
            assert!(
                game_args
                    .windows(2)
                    .any(|pair| pair == ["--assetIndex", "fixture-index"])
            );
            assert!(
                game_args
                    .windows(2)
                    .any(|pair| pair == ["--assetsDir", assets_dir.to_str().unwrap()])
            );
            assert!(
                game_args
                    .windows(2)
                    .any(|pair| pair == ["--username", "Alex"])
            );
            assert_eq!(game_args.contains(&"--fabric-fixture"), fabric);
            assert!(game_args.contains(&"--not-demo"));
            assert!(
                game_args
                    .windows(2)
                    .any(|pair| pair == ["--included", "yes"])
            );
            for excluded in [
                "--quickPlayPath",
                "--quickPlaySingleplayer",
                "--quickPlayMultiplayer",
                "--quickPlayRealms",
                "--demo",
                "--width",
                "--excluded",
            ] {
                assert!(
                    !game_args.contains(&excluded),
                    "unexpected game argument: {excluded}"
                );
            }
            assert!(!game_args.iter().any(|arg| arg.contains("${")));
        }
        if let Some(path) = previous_path {
            unsafe { std::env::set_var("PATH", path) };
        } else {
            unsafe { std::env::remove_var("PATH") };
        }
    }

    #[test]
    fn legacy_assets_are_rebuilt_from_shared_objects_per_profile() {
        let home = Home::new();
        let assets = home.dir.join("assets");
        let game = home.dir.join("profile/game");
        let contents = b"legacy sound";
        let hash = sha(contents);
        let object = assets.join("objects").join(&hash[..2]).join(&hash);
        fs::create_dir_all(object.parent().unwrap()).unwrap();
        fs::write(&object, contents).unwrap();
        fs::create_dir_all(assets.join("indexes")).unwrap();
        fs::write(
            assets.join("indexes/old.json"),
            serde_json::to_vec(&serde_json::json!({
                "virtual": true, "map_to_resources": true,
                "objects": {"sound/test.ogg": {"hash": hash, "size": contents.len()}}
            }))
            .unwrap(),
        )
        .unwrap();
        let meta = serde_json::json!({"assetIndex": {"id": "old"}});
        let virtual_dir = prepare_legacy_assets(&meta, &assets, &game, "old").unwrap();
        assert_eq!(virtual_dir, assets.join("virtual/old"));
        assert_eq!(
            fs::read(virtual_dir.join("sound/test.ogg")).unwrap(),
            contents
        );
        let mapped = game.join("resources/sound/test.ogg");
        assert_eq!(fs::read(&mapped).unwrap(), contents);
        fs::write(&mapped, b"corrupt").unwrap();
        prepare_legacy_assets(&meta, &assets, &game, "old").unwrap();
        assert_eq!(fs::read(mapped).unwrap(), contents);
        let other = home.dir.join("other/game");
        prepare_legacy_assets(&meta, &assets, &other, "old").unwrap();
        assert_eq!(
            fs::read(other.join("resources/sound/test.ogg")).unwrap(),
            contents
        );
    }

    #[test]
    fn legacy_arguments_preserve_quoted_values() {
        assert_eq!(
            legacy_args("--username \"A B\" --gameDir 'some path'"),
            vec!["--username", "A B", "--gameDir", "some path"]
        );
    }
    #[test]
    fn profile_roundtrip() {
        let p = ProfileData {
            version: "1.20.1".into(),
            username: "Alex".into(),
            fabric: true,
            iris: false,
            managed_iris: None,
        };
        assert_eq!(
            serde_json::from_str::<ProfileData>(&serde_json::to_string(&p).unwrap())
                .unwrap()
                .version,
            "1.20.1"
        );
    }
    #[test]
    fn rejects_unsafe_profile_names() {
        assert!(validate_name("../x").is_err());
        assert!(validate_name("player_1").is_ok());
    }
    #[test]
    fn sha_verification_detects_corruption() {
        let p = std::env::temp_dir().join(format!("icraft-test-{}", std::process::id()));
        fs::write(&p, b"right").unwrap();
        assert!(verified(
            &p,
            Some(&hex::encode(Sha1::digest(b"right"))),
            Some(5)
        ));
        assert!(!verified(&p, Some("deadbeef"), None));
        let _ = fs::remove_file(p);
    }
}
