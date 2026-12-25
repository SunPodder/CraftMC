use super::*;

struct Source {
    url: String,
    sha1: Option<String>,
    size: Option<u64>,
}

struct Artifact {
    key: String,
    path: PathBuf,
    sources: Vec<Source>,
}

pub(super) fn repair(c: &Client) -> Result<()> {
    let concurrency =
        download_concurrency(std::env::var_os("ICRAFTMC_DOWNLOAD_CONCURRENCY").as_deref())?;
    let db = graph()?;
    let mut statement = db.connection.prepare(
        "SELECT nodes.key, nodes.path, asset_sources.url, asset_sources.sha1, asset_sources.size
         FROM nodes LEFT JOIN asset_sources ON asset_sources.node = nodes.key
         WHERE nodes.path IS NOT NULL ORDER BY nodes.key, asset_sources.url",
    )?;
    let mut rows = statement.query([])?;
    let mut artifacts: Vec<Artifact> = Vec::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        if artifacts.last().is_none_or(|item| item.key != key) {
            artifacts.push(Artifact {
                key,
                path: PathBuf::from(row.get::<_, String>(1)?),
                sources: Vec::new(),
            });
        }
        if let Some(url) = row.get::<_, Option<String>>(2)? {
            artifacts.last_mut().unwrap().sources.push(Source {
                url,
                sha1: row.get(3)?,
                size: row.get(4)?,
            });
        }
    }
    drop(rows);
    drop(statement);
    drop(db);

    for artifact in &artifacts {
        if artifact.sources.is_empty() {
            bail!(
                "cannot repair {}: no download source recorded",
                artifact.path.display()
            );
        }
    }
    let mut progress = InstallProgress::with_title("Repairing shared files", "")?;
    progress.resolving("Checking indexed files", None);
    let mut queue = Vec::new();
    for artifact in &artifacts {
        let metadata = match fs::metadata(&artifact.path) {
            Ok(metadata) if metadata.is_file() => Some(metadata),
            Ok(_) => bail!(
                "cannot repair {}: path is not a regular file",
                artifact.path.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| format!("checking {}", artifact.path.display()));
            }
        };
        let trusted: Vec<_> = artifact
            .sources
            .iter()
            .filter(|s| s.sha1.is_some())
            .collect();
        let valid = if let Some(metadata) = metadata {
            if trusted
                .iter()
                .any(|s| s.size.is_none_or(|size| size == metadata.len()))
            {
                let digest = file_sha1(&artifact.path)?;
                trusted.iter().any(|s| {
                    s.size.is_none_or(|size| size == metadata.len())
                        && s.sha1
                            .as_ref()
                            .is_some_and(|sha| sha.eq_ignore_ascii_case(&digest))
                })
            } else {
                false
            }
        } else {
            false
        };
        if !valid {
            queue.push(artifact);
        }
    }
    progress.plan(queue.iter().map(|_| None));
    let workers = concurrency.min(queue.len());
    progress.set_concurrency(workers);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let error = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let queue = &queue;
            let next = &next;
            let error = &error;
            let progress = &progress;
            scope.spawn(move || {
                loop {
                    if error.lock().unwrap().is_some() {
                        break;
                    }
                    let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(artifact) = queue.get(index) else {
                        break;
                    };
                    if let Err(err) = repair_artifact(c, artifact, progress) {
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
    if let Some(err) = error.into_inner().unwrap() {
        return Err(err);
    }
    progress.verifying();
    java::repair_java()?;
    repair_profiles()?;
    progress.finish_with_message("Repair completed");
    Ok(())
}

fn repair_artifact(c: &Client, artifact: &Artifact, progress: &InstallProgress) -> Result<()> {
    let has_digest = artifact.sources.iter().any(|source| source.sha1.is_some());
    let mut errors = Vec::new();
    for source in artifact
        .sources
        .iter()
        .filter(|source| !has_digest || source.sha1.is_some())
    {
        match repair_download(
            c,
            &source.url,
            &artifact.path,
            source.sha1.as_deref(),
            source.size,
            progress,
        ) {
            Ok(()) => {
                if source.sha1.is_none() {
                    let digest = file_sha1(&artifact.path)?;
                    graph()?.transaction(|tx| {
                        tx.set_asset_source(&artifact.key, &source.url, Some(&digest), source.size)
                    })?;
                }
                return Ok(());
            }
            Err(err) => errors.push(format!("{}: {err:#}", source.url)),
        }
    }
    bail!(
        "could not repair {}: {}",
        artifact.path.display(),
        errors.join("; ")
    )
}
