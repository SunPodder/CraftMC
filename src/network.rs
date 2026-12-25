use super::*;

pub(super) const MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

#[derive(Deserialize, Serialize, Clone)]
pub(super) struct Ver {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    #[serde(rename = "releaseTime", default)]
    pub(super) release_time: Option<String>,
    pub(super) url: String,
    pub(super) sha1: Option<String>,
    pub(super) size: Option<u64>,
}
#[derive(Deserialize)]
pub(super) struct Manifest {
    pub(super) versions: Vec<Ver>,
}
#[derive(Clone)]
pub(super) struct Client {
    pub(super) http: reqwest::blocking::Client,
    pub(super) base: Option<String>,
}
impl Client {
    pub(super) fn new() -> Self {
        Self {
            http: reqwest::blocking::Client::new(),
            base: None,
        }
    }
    #[cfg(test)]
    pub(super) fn test(base: String) -> Self {
        Self {
            http: reqwest::blocking::Client::new(),
            base: Some(base),
        }
    }
    pub(super) fn response(&self, url: &str) -> Result<reqwest::blocking::Response> {
        let u = if let Some(b) = &self.base {
            url.replacen("https://piston-meta.mojang.com", b, 1)
                .replacen("https://resources.download.minecraft.net", b, 1)
                .replacen("https://meta.fabricmc.net", b, 1)
                .replacen("https://maven.fabricmc.net", b, 1)
                .replacen("https://api.modrinth.com", b, 1)
                .replacen("https://cdn.modrinth.com", b, 1)
                .replacen("https://api.adoptium.net", b, 1)
                .replacen("https://github.com", b, 1)
        } else {
            url.into()
        };
        Ok(self.http.get(u).send()?.error_for_status()?)
    }
    pub(super) fn get(&self, url: &str) -> Result<Vec<u8>> {
        Ok(self.response(url)?.bytes()?.to_vec())
    }
    pub(super) fn json(&self, url: &str) -> Result<Value> {
        Ok(serde_json::from_slice(&self.get(url)?)?)
    }
}

pub(super) fn download(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
) -> Result<()> {
    download_with_progress(c, url, path, sha, size, "", None)
}
pub(super) fn download_with_progress(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
    label: &str,
    progress: Option<&InstallProgress>,
) -> Result<()> {
    download_impl(c, url, path, sha, size, label, progress, false)
}

pub(super) fn repair_download(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
    progress: &InstallProgress,
) -> Result<()> {
    download_impl(
        c,
        url,
        path,
        sha,
        size,
        &path.display().to_string(),
        Some(progress),
        true,
    )
}

fn download_impl(
    c: &Client,
    url: &str,
    path: &Path,
    sha: Option<&str>,
    size: Option<u64>,
    label: &str,
    progress: Option<&InstallProgress>,
    force: bool,
) -> Result<()> {
    // Repair can try several sources for one planned file; leave its total unknown
    // rather than counting each response as another planned artifact.
    let progress_size = if force { Some(size.unwrap_or(0)) } else { size };
    let mut progress = progress.map(|progress| progress.begin(label, url, progress_size));
    if !force && graph()?.transaction(|tx| tx.contains_node(&file_key(path)))? {
        if let Some(progress) = progress.as_mut() {
            progress.cached(size.unwrap_or(0));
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
pub(super) fn manifest(c: &Client) -> Result<Manifest> {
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
