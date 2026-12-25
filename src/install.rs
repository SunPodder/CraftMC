use super::*;

pub(super) fn installed(id: &str) -> Result<bool> {
    graph()?.transaction(|tx| tx.contains_node(&version_key(id)))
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

pub(super) fn download_concurrency(value: Option<&std::ffi::OsStr>) -> Result<usize> {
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

pub(super) fn install(c: &Client, id: &str) -> Result<()> {
    install_version(c, id, true)
}

pub(super) fn install_version(c: &Client, id: &str, manual: bool) -> Result<()> {
    if graph()?.transaction(|tx| {
        let key = version_key(id);
        if tx.contains_node(&key)? {
            if manual {
                tx.set_root(&format!("manual:version:{id}"), &key, true)?;
            }
            Ok(true)
        } else {
            Ok(false)
        }
    })? {
        return Ok(());
    }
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
    let java_major = java::required_java(&v)?;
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
    let mut files: Vec<PathBuf> = queue.iter().map(|(path, _)| path.clone()).collect();
    files.push(vd.join(format!("{id}.json")));
    if let Some(ai) = v.get("assetIndex") {
        files.push(
            store
                .join("assets/indexes")
                .join(format!("{}.json", ai["id"].as_str().unwrap_or(""))),
        );
    }
    let managed_java = if java::system_java(java_major).is_none() {
        java::install_java(c, java_major, false)?;
        Some(java::java_key(java_major))
    } else {
        None
    };
    graph()?.transaction(|tx| {
        let key = version_key(id);
        register_files(tx, &key, &files)?;
        if let Some(java) = &managed_java {
            let mut dependencies = tx.dependencies(&key)?;
            dependencies.push(java.clone());
            tx.replace_dependencies(&key, &dependencies)?;
        }
        for (path, (_, url, sha, size)) in &queue {
            register_asset_source(tx, path, url, *sha, *size)?;
        }
        register_asset_source(
            tx,
            &vd.join(format!("{id}.json")),
            &ver.url,
            ver.sha1.as_deref(),
            ver.size,
        )?;
        if let Some(ai) = v.get("assetIndex") {
            let path = store
                .join("assets/indexes")
                .join(format!("{}.json", ai["id"].as_str().unwrap_or("")));
            register_asset_source(
                tx,
                &path,
                ai["url"].as_str().context("asset index URL missing")?,
                ai["sha1"].as_str(),
                ai["size"].as_u64(),
            )?;
        }
        if manual {
            tx.set_root(&format!("manual:version:{id}"), &key, true)?;
        }
        Ok(())
    })?;
    progress.finish();
    Ok(())
}
