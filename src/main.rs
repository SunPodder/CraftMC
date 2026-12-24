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
    #[command(
        about = "Add compatible Modrinth projects and their required dependencies to the active profile"
    )]
    Add {
        #[arg(
            required = true,
            value_name = "PROJECT",
            help = "Modrinth project slug or ID"
        )]
        projects: Vec<String>,
        #[arg(long, help = "Also install optional dependencies recursively")]
        optional: bool,
    },
    #[command(about = "Remove managed Modrinth projects from the active profile")]
    Rm {
        #[arg(
            required = true,
            value_name = "PROJECT",
            help = "Previously added project slug or ID"
        )]
        projects: Vec<String>,
    },
    #[command(about = "Launch a profile using its offline username")]
    Launch {
        #[arg(
            value_name = "PROFILE",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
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
    #[command(about = "Select the active profile")]
    Use {
        #[arg(value_name = "NAME", help = "Existing profile to select")]
        name: String,
    },
    #[command(about = "Show a profile's version, username, and enabled components")]
    Show {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Change a profile to another installed version",
        allow_missing_positional = true
    )]
    SetVersion {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(
            value_name = "VERSION_ID",
            help = "Already-installed Minecraft version"
        )]
        version: String,
    },
    #[command(about = "Delete a profile and its private game directory (not shared files)")]
    Delete {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Enable or disable the stable Fabric loader for a profile",
        allow_missing_positional = true
    )]
    Fabric {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(help = "enable selects/caches a compatible stable loader; disable selects vanilla")]
        action: Toggle,
    },
}
#[derive(clap::ValueEnum, Clone)]
enum Toggle {
    Enable,
    Disable,
}
#[derive(Clone, Default, Serialize, Deserialize)]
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
                .replacen("https://cdn.modrinth.com", b, 1)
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
        if let Some(progress) = progress.as_mut() {
            progress.connecting();
        }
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
fn fabric_loader(c: &Client, mc: &str, progress: &mut InstallProgress) -> Result<(String, Value)> {
    let url = format!("https://meta.fabricmc.net/v2/versions/loader/{mc}");
    progress.resolving("Fetching Fabric loaders", Some(&url));
    let a = c.json(&url)?;
    let x = a
        .as_array()
        .and_then(|a| a.iter().find(|x| x["loader"]["stable"] == true))
        .ok_or_else(|| anyhow!("no stable Fabric loader for Minecraft {mc}"))?;
    let loader = x["loader"]["version"].as_str().unwrap().to_string();
    let url = format!("https://meta.fabricmc.net/v2/versions/loader/{mc}/{loader}/profile/json");
    progress.resolving("Fetching Fabric profile", Some(&url));
    let profile = c.json(&url)?;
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
    let mut progress = InstallProgress::with_title("Installing Fabric for Minecraft", &p.version)?;
    let (_, v) = fabric_loader(c, &p.version, &mut progress)?;
    let path = root()?
        .join("store/fabric")
        .join(format!("{}.json", p.version));
    let store = root()?.join("store");
    let libraries = v["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(fabric_library)
        .collect::<Result<Vec<_>>>()?;
    progress.plan(libraries.iter().map(|(_, _, _, size)| *size));
    for (relative, url, sha, size) in libraries {
        let label = relative.to_string_lossy();
        download_with_progress(
            c,
            &url,
            &store.join("libraries").join(&relative),
            sha,
            size,
            &label,
            Some(&progress),
        )?;
    }
    progress.verifying();
    atomic(&path, &serde_json::to_vec(&v)?)?;
    p.fabric = true;
    progress.finish();
    Ok(())
}
#[derive(Clone, Serialize, Deserialize)]
struct ManagedProject {
    id: String,
    slug: String,
    category: String,
    filename: String,
    sha1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version_id: Option<String>,
}

fn clear_removed_legacy_iris(name: &str, profile: &mut ProfileData) -> Result<()> {
    if !profile.iris && profile.managed_iris.is_none() {
        return Ok(());
    }
    let file = profile.managed_iris.as_deref().context(
        "legacy Iris is enabled but its filename is unknown; inspect the profile's mods directory and remove Iris, then clear the iris and managed_iris fields in profile.json",
    )?;
    if file.is_empty()
        || Path::new(file).file_name().and_then(|s| s.to_str()) != Some(file)
        || file.contains('\\')
    {
        bail!(
            "invalid legacy Iris filename in profile.json; inspect the mods directory and correct the metadata manually"
        )
    }
    let path = profile_path(name)?.join("game/mods").join(file);
    match fs::symlink_metadata(&path) {
        Ok(_) => bail!(
            "legacy Iris file {} must be removed manually before changing Minecraft version or disabling Fabric; you can then add Iris again with `icraftmc add iris`",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    profile.iris = false;
    profile.managed_iris = None;
    Ok(())
}

fn active_profile(name: Option<String>) -> Result<String> {
    let name = match name {
        Some(name) => name,
        None => fs::read_to_string(root()?.join("active-profile"))
            .context("no active profile; select one with `icraftmc profile use NAME`")?
            .trim()
            .to_owned(),
    };
    load(&name)?;
    Ok(name)
}

fn managed_projects(name: &str) -> Result<Vec<ManagedProject>> {
    let path = profile_path(name)?.join("modrinth.json");
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save_managed(name: &str, projects: &[ManagedProject]) -> Result<()> {
    atomic(
        &profile_path(name)?.join("modrinth.json"),
        &serde_json::to_vec_pretty(projects)?,
    )
}

fn managed_paths(name: &str, project: &ManagedProject) -> Result<(PathBuf, PathBuf)> {
    let directory = match project.category.as_str() {
        "mod" => "mods",
        "resourcepack" => "resourcepacks",
        "shader" => "shaderpacks",
        _ => bail!("invalid managed project category"),
    };
    if project.filename.is_empty()
        || Path::new(&project.filename)
            .file_name()
            .and_then(|s| s.to_str())
            != Some(&project.filename)
        || project.filename.contains('\\')
        || project.sha1.len() != 40
        || !project.sha1.bytes().all(|b| b.is_ascii_hexdigit())
    {
        bail!("invalid managed project metadata")
    }
    Ok((
        profile_path(name)?
            .join("game")
            .join(directory)
            .join(&project.filename),
        root()?.join("store/modrinth").join(&project.sha1),
    ))
}

struct PlannedProject {
    project: ManagedProject,
    url: String,
    size: Option<u64>,
}

fn compatible_version(version: &Value, profile: &ProfileData, category: &str) -> bool {
    version["game_versions"].as_array().is_some_and(|a| {
        a.iter()
            .any(|v| v.as_str() == Some(profile.version.as_str()))
    }) && (category != "mod"
        || version["loaders"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "fabric")))
}

fn resolve_project(
    c: &Client,
    profile: &ProfileData,
    query: &str,
    pinned: Option<&str>,
    dependency: bool,
    optional: bool,
    existing: &[ManagedProject],
    planned: &mut Vec<PlannedProject>,
    progress: &mut InstallProgress,
) -> Result<()> {
    validate_name(query).context("invalid Modrinth project identifier")?;
    let url = format!("https://api.modrinth.com/v2/project/{query}");
    progress.resolving("Fetching project metadata", Some(&url));
    let metadata = c
        .json(&url)
        .with_context(|| format!("cannot fetch required project {query}"))?;
    let id = metadata["id"]
        .as_str()
        .context("Modrinth project ID missing")?;
    let slug = metadata["slug"]
        .as_str()
        .context("Modrinth project slug missing")?;
    let category = metadata["project_type"]
        .as_str()
        .context("Modrinth project type missing")?;
    match category {
        "mod" if !profile.fabric => {
            bail!("project {slug} is a mod; enable Fabric for this profile first")
        }
        "mod" | "resourcepack" | "shader" => (),
        "datapack" => {
            bail!("datapacks are world-specific and cannot be installed at profile level")
        }
        _ => bail!("unsupported Modrinth project type: {category}"),
    }
    if dependency && category != "mod" {
        bail!("required dependency {slug} is not a mod");
    }
    if let Some(selected) = planned.iter().find(|p| p.project.id == id) {
        if pinned.is_some_and(|v| selected.project.version_id.as_deref() != Some(v)) {
            bail!("conflicting required versions of {slug}");
        }
        return Ok(());
    }
    let installed = existing.iter().find(|p| p.id == id);
    let version = if let Some(version_id) = pinned {
        validate_name(version_id).context("invalid required version ID")?;
        let url = format!("https://api.modrinth.com/v2/version/{version_id}");
        progress.resolving("Fetching required release", Some(&url));
        let version = c
            .json(&url)
            .with_context(|| format!("cannot fetch required version {version_id} of {slug}"))?;
        if version["id"].as_str() != Some(version_id) || version["project_id"].as_str() != Some(id)
        {
            bail!("required version {version_id} does not belong to {slug}");
        }
        if !compatible_version(&version, profile, category) {
            bail!(
                "required version {version_id} of {slug} is incompatible with Minecraft {} and Fabric",
                profile.version
            );
        }
        version
    } else {
        let url = format!("https://api.modrinth.com/v2/project/{id}/version");
        progress.resolving("Fetching compatible releases", Some(&url));
        let versions = c
            .json(&url)
            .with_context(|| format!("cannot fetch releases of {slug}"))?;
        let versions = versions
            .as_array()
            .context("invalid Modrinth versions response")?;
        if let Some(installed) = installed {
            versions.iter().find(|v| {
                compatible_version(v, profile, category) && v["files"].as_array().is_some_and(|files| files.iter().any(|f| f.pointer("/hashes/sha1").and_then(Value::as_str).is_some_and(|hash| hash.eq_ignore_ascii_case(&installed.sha1))))
            }).cloned().ok_or_else(|| anyhow!("installed dependency {slug} has no compatible release; remove it before adding this project"))?
        } else {
            versions
                .iter()
                .find(|v| {
                    v["version_type"] == "release" && compatible_version(v, profile, category)
                })
                .cloned()
                .ok_or_else(|| {
                    anyhow!(
                        "no stable compatible release of {slug} for Minecraft {}",
                        profile.version
                    )
                })?
        }
    };
    let file = version["files"]
        .as_array()
        .and_then(|a| {
            installed
                .and_then(|p| {
                    a.iter().find(|f| {
                        f.pointer("/hashes/sha1")
                            .and_then(Value::as_str)
                            .is_some_and(|hash| hash.eq_ignore_ascii_case(&p.sha1))
                    })
                })
                .or_else(|| a.iter().find(|f| f["primary"] == true))
                .or_else(|| a.first())
        })
        .context("Modrinth release has no file")?;
    let filename = file["filename"]
        .as_str()
        .context("Modrinth filename missing")?;
    let sha1 = file
        .pointer("/hashes/sha1")
        .and_then(Value::as_str)
        .context("Modrinth SHA-1 missing")?
        .to_ascii_lowercase();
    if let Some(installed) = installed {
        if installed.sha1 != sha1
            || pinned.is_some_and(|v| installed.version_id.as_deref().is_some_and(|id| id != v))
        {
            bail!("installed dependency {slug} conflicts with the required version");
        }
    }
    let project = ManagedProject {
        id: id.into(),
        slug: slug.into(),
        category: category.into(),
        filename: filename.into(),
        sha1,
        version_id: version["id"].as_str().map(str::to_owned),
    };
    let url = file["url"]
        .as_str()
        .context("Modrinth download URL missing")?
        .to_owned();
    let size = file["size"].as_u64();
    let dependencies = version["dependencies"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    planned.push(PlannedProject { project, url, size });
    for dep in dependencies.iter().filter(|d| {
        d["dependency_type"] == "required" || (optional && d["dependency_type"] == "optional")
    }) {
        let pin = dep["version_id"].as_str();
        let project_id = match dep["project_id"].as_str() {
            Some(id) => id.to_owned(),
            None => {
                let version_id =
                    pin.context("required dependency has neither a project ID nor version ID")?;
                validate_name(version_id).context("invalid required version ID")?;
                let url = format!("https://api.modrinth.com/v2/version/{version_id}");
                progress.resolving("Fetching required release", Some(&url));
                let version = c
                    .json(&url)
                    .with_context(|| format!("cannot fetch required version {version_id}"))?;
                version["project_id"]
                    .as_str()
                    .context("required version project ID missing")?
                    .to_owned()
            }
        };
        resolve_project(
            c,
            profile,
            &project_id,
            pin,
            true,
            optional,
            existing,
            planned,
            progress,
        )
        .with_context(|| format!("required dependency of {slug}"))?;
    }
    Ok(())
}

fn add_project(c: &Client, name: &str, query: &str, optional: bool) -> Result<()> {
    let profile = load(name)?;
    let mut projects = managed_projects(name)?;
    let mut progress = InstallProgress::with_title("Resolving Modrinth project", query)?;
    let mut planned = Vec::new();
    resolve_project(
        c,
        &profile,
        query,
        None,
        false,
        optional,
        &projects,
        &mut planned,
        &mut progress,
    )?;
    let mut links = Vec::new();
    for item in &planned {
        let installed = projects.iter().find(|p| p.id == item.project.id);
        let (link, store) = managed_paths(name, installed.unwrap_or(&item.project))?;
        if installed.is_some() {
            if fs::read_link(&link).ok().as_deref() != Some(store.as_path()) {
                bail!(
                    "installed dependency {} has a missing or modified file {}",
                    item.project.slug,
                    link.display()
                );
            }
            continue;
        }
        if fs::symlink_metadata(&link).is_ok()
            || links
                .iter()
                .any(|(path, _): &(PathBuf, PathBuf)| path == &link)
        {
            bail!("refusing to overwrite {}", link.display());
        }
        links.push((link, store));
    }
    progress.plan(planned.iter().map(|item| item.size));
    for item in &planned {
        let (_, store) = managed_paths(name, &item.project)?;
        download_with_progress(
            c,
            &item.url,
            &store,
            Some(&item.project.sha1),
            item.size,
            &item.project.filename,
            Some(&progress),
        )?;
    }
    let mut created = Vec::new();
    let result: Result<()> = (|| {
        for (link, store) in &links {
            fs::create_dir_all(link.parent().unwrap())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(store, link)?;
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(store, link)?;
            created.push(link);
        }
        let additions: Vec<_> = planned
            .into_iter()
            .filter(|item| !projects.iter().any(|p| p.id == item.project.id))
            .map(|item| item.project)
            .collect();
        projects.extend(additions);
        save_managed(name, &projects)
    })();
    if let Err(error) = result {
        for link in created {
            let _ = fs::remove_file(link);
        }
        return Err(error);
    }
    progress.finish();
    Ok(())
}

fn remove_project(name: &str, query: &str) -> Result<()> {
    let mut projects = managed_projects(name)?;
    let index = projects
        .iter()
        .position(|p| p.id == query || p.slug.eq_ignore_ascii_case(query))
        .ok_or_else(|| anyhow!("project {query} is not managed by this profile"))?;
    let (link, store) = managed_paths(name, &projects[index])?;
    match fs::read_link(&link) {
        Ok(target) if target == store => fs::remove_file(&link)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => bail!(
            "refusing to remove modified or unmanaged file {}",
            link.display()
        ),
    }
    projects.remove(index);
    save_managed(name, &projects)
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
                        ..Default::default()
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
            Profile::Use { name } => {
                load(&name)?;
                atomic(&root()?.join("active-profile"), name.as_bytes())?;
                println!("Active profile: {name}");
            }
            Profile::Show { name } => {
                let name = active_profile(name)?;
                println!("{}", serde_json::to_string_pretty(&load(&name)?)?);
            }
            Profile::SetVersion { name, version } => {
                let name = active_profile(name)?;
                let mut p = load(&name)?;
                if p.version != version {
                    clear_removed_legacy_iris(&name, &mut p)?;
                }
                {
                    let mut progress =
                        InstallProgress::with_title("Checking Minecraft version", &version)?;
                    progress.checking_installation();
                    if !installed(&version)? {
                        bail!("version {version} is not fully installed")
                    }
                    progress.finish_check();
                }
                if p.version != version && !managed_projects(&name)?.is_empty() {
                    bail!(
                        "remove managed projects before changing Minecraft versions, then add compatible releases again"
                    )
                }
                if p.fabric {
                    let mut candidate = ProfileData {
                        version: version.clone(),
                        ..p.clone()
                    };
                    enable_fabric(&c, &mut candidate)?;
                }
                p.version = version;
                save(&name, &p)?;
            }
            Profile::Delete { name } => {
                let name = active_profile(name)?;
                fs::remove_dir_all(profile_path(&name)?)?;
                let active = root()?.join("active-profile");
                if fs::read_to_string(&active).is_ok_and(|s| s.trim() == name) {
                    fs::remove_file(active)?;
                }
            }
            Profile::Fabric { name, action } => {
                let name = active_profile(name)?;
                let mut p = load(&name)?;
                match action {
                    Toggle::Enable => enable_fabric(&c, &mut p)?,
                    Toggle::Disable => {
                        clear_removed_legacy_iris(&name, &mut p)?;
                        if managed_projects(&name)?.iter().any(|p| p.category == "mod") {
                            bail!("remove managed mods before disabling Fabric")
                        }
                        p.fabric = false;
                    }
                }
                save(&name, &p)?
            }
        },
        Top::Add { projects, optional } => {
            let name = active_profile(None)?;
            for project in projects {
                add_project(&c, &name, &project, optional)?;
            }
        }
        Top::Rm { projects } => {
            let name = active_profile(None)?;
            for project in projects {
                remove_project(&name, &project)?;
            }
        }
        Top::Launch { name, username } => {
            let name = active_profile(name)?;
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

    fn dependency_fixture_version(id: &str, dependencies: Value) -> Value {
        let bytes = id.as_bytes();
        serde_json::json!({
            "id": format!("{id}-v"), "project_id": id, "version_type": "release",
            "game_versions": ["1.0"], "loaders": ["fabric"], "dependencies": dependencies,
            "files": [{"primary": true, "filename": format!("{id}.jar"),
                "url": format!("https://api.modrinth.com/{id}.jar"),
                "size": bytes.len(), "hashes": {"sha1": sha(bytes)}}]
        })
    }

    fn dependency_fixture(routes: Vec<(&str, Value)>) -> Fixture {
        let mut entries = HashMap::new();
        for (id, version) in routes {
            entries.insert(
                format!("/v2/project/{id}"),
                serde_json::to_vec(&serde_json::json!({
                    "id": id, "slug": id, "project_type": "mod"
                }))
                .unwrap(),
            );
            entries.insert(
                format!("/v2/project/{id}/version"),
                serde_json::to_vec(&vec![version.clone()]).unwrap(),
            );
            entries.insert(
                format!("/v2/version/{id}-v"),
                serde_json::to_vec(&version).unwrap(),
            );
            entries.insert(format!("/{id}.jar"), id.as_bytes().to_vec());
        }
        Fixture::new(entries)
    }

    fn dependency_profile(name: &str) {
        save(
            name,
            &ProfileData {
                version: "1.0".into(),
                username: "Alex".into(),
                fabric: true,
                ..Default::default()
            },
        )
        .unwrap();
    }

    #[test]
    fn modrinth_dependencies_are_recursive_reused_and_cycle_safe() {
        let _home = Home::new();
        dependency_profile("one");
        let dep = |id: &str| serde_json::json!({"dependency_type":"required", "project_id":id, "version_id":format!("{id}-v")});
        let server = dependency_fixture(vec![
            (
                "a",
                dependency_fixture_version("a", serde_json::json!([dep("b"), dep("c")])),
            ),
            (
                "b",
                dependency_fixture_version("b", serde_json::json!([dep("c")])),
            ),
            (
                "c",
                dependency_fixture_version("c", serde_json::json!([dep("a")])),
            ),
            (
                "d",
                dependency_fixture_version("d", serde_json::json!([dep("c")])),
            ),
        ]);
        let client = Client::test(server.base.clone());
        add_project(&client, "one", "a", false).unwrap();
        add_project(&client, "one", "d", false).unwrap();
        let projects = managed_projects("one").unwrap();
        assert_eq!(projects.len(), 4);
        for id in ["a", "b", "c", "d"] {
            assert_eq!(
                fs::read(
                    profile_path("one")
                        .unwrap()
                        .join(format!("game/mods/{id}.jar"))
                )
                .unwrap(),
                id.as_bytes()
            );
            assert_eq!(
                server.requests.lock().unwrap().get(&format!("/{id}.jar")),
                Some(&1)
            );
        }
    }

    #[test]
    fn modrinth_optional_dependencies_are_opt_in_and_recursive() {
        let _home = Home::new();
        dependency_profile("default");
        dependency_profile("optional");
        let server = dependency_fixture(vec![
            (
                "a",
                dependency_fixture_version(
                    "a",
                    serde_json::json!([
                        {"dependency_type":"required", "project_id":"b", "version_id":"b-v"},
                        {"dependency_type":"optional", "project_id":"c", "version_id":"c-v"},
                        {"dependency_type":"incompatible", "project_id":"absent"}
                    ]),
                ),
            ),
            (
                "b",
                dependency_fixture_version(
                    "b",
                    serde_json::json!([
                        {"dependency_type":"optional", "project_id":"d", "version_id":"d-v"}
                    ]),
                ),
            ),
            (
                "c",
                dependency_fixture_version(
                    "c",
                    serde_json::json!([
                        {"dependency_type":"required", "project_id":"e", "version_id":"e-v"},
                        {"dependency_type":"optional", "version_id":"d-v"}
                    ]),
                ),
            ),
            (
                "d",
                dependency_fixture_version(
                    "d",
                    serde_json::json!([
                        {"dependency_type":"optional", "project_id":"a", "version_id":"a-v"}
                    ]),
                ),
            ),
            ("e", dependency_fixture_version("e", serde_json::json!([]))),
        ]);
        let client = Client::test(server.base.clone());
        add_project(&client, "default", "a", false).unwrap();
        let mut ids: Vec<_> = managed_projects("default")
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["a", "b"]);

        add_project(&client, "optional", "a", true).unwrap();
        let mut ids: Vec<_> = managed_projects("optional")
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["a", "b", "c", "d", "e"]);
        for id in ["a", "b", "c", "d", "e"] {
            assert_eq!(
                fs::read(
                    profile_path("optional")
                        .unwrap()
                        .join(format!("game/mods/{id}.jar"))
                )
                .unwrap(),
                id.as_bytes()
            );
            assert_eq!(
                server.requests.lock().unwrap().get(&format!("/{id}.jar")),
                Some(&1)
            );
        }
    }

    #[test]
    fn modrinth_optional_dependency_conflicts_roll_back() {
        let _home = Home::new();
        dependency_profile("one");
        let server = dependency_fixture(vec![
            ("b", dependency_fixture_version("b", serde_json::json!([]))),
            (
                "a",
                dependency_fixture_version(
                    "a",
                    serde_json::json!([
                        {"dependency_type":"optional", "project_id":"b", "version_id":"b-v"},
                        {"dependency_type":"optional", "project_id":"b", "version_id":"other-v"}
                    ]),
                ),
            ),
        ]);
        let client = Client::test(server.base.clone());
        add_project(&client, "one", "b", false).unwrap();
        assert!(add_project(&client, "one", "a", true).is_err());
        let projects = managed_projects("one").unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "b");
        let mods = profile_path("one").unwrap().join("game/mods");
        assert_eq!(fs::read(mods.join("b.jar")).unwrap(), b"b");
        assert!(!mods.join("a.jar").exists());
    }

    #[test]
    fn modrinth_explicit_add_reuses_and_repairs_automatic_dependency() {
        let _home = Home::new();
        dependency_profile("one");
        let server = dependency_fixture(vec![
            (
                "iris",
                dependency_fixture_version(
                    "iris",
                    serde_json::json!([
                        {"dependency_type":"required", "project_id":"sodium", "version_id":"sodium-v"}
                    ]),
                ),
            ),
            (
                "sodium",
                dependency_fixture_version("sodium", serde_json::json!([])),
            ),
        ]);
        let client = Client::test(server.base.clone());
        add_project(&client, "one", "iris", false).unwrap();
        add_project(&client, "one", "sodium", false).unwrap();
        assert_eq!(managed_projects("one").unwrap().len(), 2);
        assert_eq!(server.requests.lock().unwrap().get("/sodium.jar"), Some(&1));

        let store = root().unwrap().join("store/modrinth").join(sha(b"sodium"));
        fs::write(&store, b"corrupt").unwrap();
        add_project(&client, "one", "iris", false).unwrap();
        assert_eq!(fs::read(&store).unwrap(), b"sodium");
        fs::remove_file(&store).unwrap();
        add_project(&client, "one", "sodium", false).unwrap();
        assert_eq!(fs::read(&store).unwrap(), b"sodium");
        assert_eq!(server.requests.lock().unwrap().get("/sodium.jar"), Some(&3));
        assert_eq!(managed_projects("one").unwrap().len(), 2);
    }

    #[test]
    fn modrinth_dependency_failures_preserve_existing_files() {
        let _home = Home::new();
        dependency_profile("one");
        let required = |id: &str, version: &str| serde_json::json!({"dependency_type":"required", "project_id":id, "version_id":version});
        let mut incompatible = dependency_fixture_version("b", serde_json::json!([]));
        incompatible["loaders"] = serde_json::json!(["forge"]);
        let server = dependency_fixture(vec![
            (
                "a",
                dependency_fixture_version("a", serde_json::json!([required("b", "b-v")])),
            ),
            ("b", incompatible),
            (
                "missing",
                dependency_fixture_version(
                    "missing",
                    serde_json::json!([required("absent", "absent-v")]),
                ),
            ),
            (
                "conflict",
                dependency_fixture_version(
                    "conflict",
                    serde_json::json!([required("c", "c-v"), required("c", "other-v")]),
                ),
            ),
            ("c", dependency_fixture_version("c", serde_json::json!([]))),
        ]);
        let client = Client::test(server.base.clone());
        let mods = profile_path("one").unwrap().join("game/mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("unrelated.jar"), b"keep").unwrap();
        for query in ["a", "missing", "conflict"] {
            assert!(
                add_project(&client, "one", query, false).is_err(),
                "{query}"
            );
            assert!(managed_projects("one").unwrap().is_empty());
            assert_eq!(fs::read(mods.join("unrelated.jar")).unwrap(), b"keep");
            assert!(!mods.join(format!("{query}.jar")).exists());
        }
    }

    #[test]
    fn modrinth_existing_dependency_conflict_does_not_replace_it() {
        let _home = Home::new();
        dependency_profile("one");
        let server = dependency_fixture(vec![
            ("b", dependency_fixture_version("b", serde_json::json!([]))),
            (
                "a",
                dependency_fixture_version(
                    "a",
                    serde_json::json!([
                        {"dependency_type":"required", "project_id":"b", "version_id":"other-v"}
                    ]),
                ),
            ),
        ]);
        let client = Client::test(server.base.clone());
        add_project(&client, "one", "b", false).unwrap();
        assert!(add_project(&client, "one", "a", false).is_err());
        let projects = managed_projects("one").unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].id, "b");
        assert_eq!(
            fs::read(profile_path("one").unwrap().join("game/mods/b.jar")).unwrap(),
            b"b"
        );
    }

    #[test]
    fn modrinth_projects_are_verified_shared_and_isolated() {
        let _home = Home::new();
        let jar = b"shared mod";
        let metadata = serde_json::to_vec(
            &serde_json::json!({"id":"abc123", "slug":"sodium", "project_type":"mod"}),
        )
        .unwrap();
        let versions = serde_json::to_vec(&serde_json::json!([{
            "version_type":"release", "game_versions":["1.0"], "loaders":["fabric"],
            "files":[{"primary":true,"filename":"sodium.jar", "url":"https://api.modrinth.com/file.jar", "size":jar.len(), "hashes":{"sha1":sha(jar)}}]
        }])).unwrap();
        let server = Fixture::new(HashMap::from([
            ("/v2/project/sodium".into(), metadata),
            ("/v2/project/abc123/version".into(), versions),
            ("/file.jar".into(), jar.to_vec()),
        ]));
        let client = Client::test(server.base.clone());
        for name in ["one", "two"] {
            save(
                name,
                &ProfileData {
                    version: "1.0".into(),
                    username: "Alex".into(),
                    fabric: true,
                    ..Default::default()
                },
            )
            .unwrap();
            add_project(&client, name, "sodium", false).unwrap();
        }
        assert_eq!(server.requests.lock().unwrap().get("/file.jar"), Some(&1));
        let one = profile_path("one").unwrap().join("game/mods/sodium.jar");
        let two = profile_path("two").unwrap().join("game/mods/sodium.jar");
        assert_eq!(fs::read(&one).unwrap(), jar);
        add_project(&client, "one", "sodium", false).unwrap();
        fs::remove_file(&one).unwrap();
        fs::write(&one, b"user file").unwrap();
        assert!(remove_project("one", "sodium").is_err());
        assert_eq!(fs::read(&one).unwrap(), b"user file");
        remove_project("two", "abc123").unwrap();
        assert!(!two.exists());
        assert!(
            root()
                .unwrap()
                .join("store/modrinth")
                .join(sha(jar))
                .exists()
        );
    }

    #[test]
    fn modrinth_rejects_unverified_and_incompatible_content() {
        let _home = Home::new();
        save(
            "one",
            &ProfileData {
                version: "1.0".into(),
                username: "Alex".into(),
                fabric: true,
                ..Default::default()
            },
        )
        .unwrap();
        let metadata = serde_json::to_vec(
            &serde_json::json!({"id":"abc123", "slug":"example", "project_type":"mod"}),
        )
        .unwrap();
        let versions = serde_json::to_vec(&serde_json::json!([{
            "version_type":"release", "game_versions":["1.0"], "loaders":["fabric"],
            "files":[{"filename":"example.jar", "url":"https://api.modrinth.com/file.jar", "hashes":{"sha1":sha(b"different")}}]
        }])).unwrap();
        let server = Fixture::new(HashMap::from([
            ("/v2/project/example".into(), metadata),
            ("/v2/project/abc123/version".into(), versions),
            ("/file.jar".into(), b"actual".to_vec()),
        ]));
        assert!(add_project(&Client::test(server.base.clone()), "one", "example", false).is_err());
        assert!(managed_projects("one").unwrap().is_empty());
        assert!(
            !profile_path("one")
                .unwrap()
                .join("game/mods/example.jar")
                .exists()
        );
    }

    #[test]
    fn legacy_iris_blocks_transitions_until_manually_removed() {
        let _home = Home::new();
        let mut profile: ProfileData = serde_json::from_value(serde_json::json!({
            "version": "1.0", "username": "Alex", "fabric": true,
            "iris": true, "managed_iris": "iris-old.jar"
        }))
        .unwrap();
        save("old", &profile).unwrap();
        let mods = profile_path("old").unwrap().join("game/mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("iris-old.jar"), b"legacy iris").unwrap();
        fs::write(mods.join("other.jar"), b"unrelated").unwrap();
        assert!(clear_removed_legacy_iris("old", &mut profile).is_err());
        assert!(profile.iris);
        fs::remove_file(mods.join("iris-old.jar")).unwrap();
        clear_removed_legacy_iris("old", &mut profile).unwrap();
        profile.fabric = false;
        profile.version = "1.1".into();
        save("old", &profile).unwrap();
        let saved = load("old").unwrap();
        assert!(!saved.iris && saved.managed_iris.is_none());
        assert!(!saved.fabric);
        assert_eq!(saved.version, "1.1");
        assert_eq!(fs::read(mods.join("other.jar")).unwrap(), b"unrelated");
    }

    #[test]
    fn active_profile_must_exist() {
        let _home = Home::new();
        assert!(active_profile(None).is_err());
        save(
            "one",
            &ProfileData {
                version: "1.0".into(),
                username: "Alex".into(),
                fabric: false,
                ..Default::default()
            },
        )
        .unwrap();
        atomic(&root().unwrap().join("active-profile"), b"one").unwrap();
        assert_eq!(active_profile(None).unwrap(), "one");
        assert!(active_profile(Some("missing".into())).is_err());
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
            ..Default::default()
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
    fn component_metadata_shows_activity_while_server_withholds_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::test(format!("http://{}", listener.local_addr().unwrap()));
        let (requested, requests) = std::sync::mpsc::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            for body in [
                br#"[{"loader":{"stable":true,"version":"0.16.0"}}]"#.as_slice(),
                br#"{"libraries":[]}"#.as_slice(),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 8192];
                let n = stream.read(&mut request).unwrap();
                requested
                    .send(String::from_utf8_lossy(&request[..n]).into_owned())
                    .unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let mut progress =
            InstallProgress::with_title("Installing Fabric for Minecraft", "1.0").unwrap();
        let observer = progress.observer();
        let fabric_client = client.clone();
        let fabric = thread::spawn(move || fabric_loader(&fabric_client, "1.0", &mut progress));
        for (path, activity) in [
            ("/v2/versions/loader/1.0 ", "Fetching Fabric loaders"),
            (
                "/v2/versions/loader/1.0/0.16.0/profile/json ",
                "Fetching Fabric profile",
            ),
        ] {
            assert!(
                requests
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .contains(path)
            );
            let panel = observer.render_after(Duration::from_secs(3));
            assert!(panel.contains(activity), "{panel}");
            assert!(panel.contains("Elapsed: 3s"), "{panel}");
            release.send(()).unwrap();
        }
        fabric.join().unwrap().unwrap();
        server.join().unwrap();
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
                    ..Default::default()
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
            ..Default::default()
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
