use super::*;

pub(super) fn fabric_loader(
    c: &Client,
    mc: &str,
    progress: &mut InstallProgress,
) -> Result<(String, Value, Vec<u8>)> {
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
    let bytes = c.get(&url)?;
    let profile = serde_json::from_slice(&bytes)?;
    Ok((loader, profile, bytes))
}
pub(super) fn fabric_coordinate(name: &str) -> Result<(PathBuf, String)> {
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
pub(super) fn fabric_library(
    library: &Value,
) -> Result<(PathBuf, String, Option<&str>, Option<u64>)> {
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
pub(super) fn enable_fabric(c: &Client, p: &mut ProfileData) -> Result<()> {
    if graph()?.transaction(|tx| tx.contains_node(&fabric_key(&p.version)))? {
        p.fabric = true;
        return Ok(());
    }
    let mut progress = InstallProgress::with_title("Installing Fabric for Minecraft", &p.version)?;
    let (loader, v, profile_bytes) = fabric_loader(c, &p.version, &mut progress)?;
    let path = root()?
        .join("store/fabric")
        .join(format!("{}.json", p.version));
    let store = root()?.join("store");
    let mut libraries = v["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(fabric_library)
        .collect::<Result<Vec<_>>>()?;
    let mut paths = std::collections::HashSet::new();
    libraries.retain(|(relative, _, _, _)| paths.insert(relative.clone()));
    progress.plan(libraries.iter().map(|(_, _, _, size)| *size));
    let mut files: Vec<PathBuf> = libraries
        .iter()
        .map(|(relative, _, _, _)| store.join("libraries").join(relative))
        .collect();
    files.push(path.clone());
    for (relative, url, sha, size) in &libraries {
        let label = relative.to_string_lossy();
        download_with_progress(
            c,
            url,
            &store.join("libraries").join(relative),
            *sha,
            *size,
            &label,
            Some(&progress),
        )?;
    }
    progress.verifying();
    atomic(&path, &profile_bytes)?;
    graph()?.transaction(|tx| {
        register_files(tx, &fabric_key(&p.version), &files)?;
        let url = format!(
            "https://meta.fabricmc.net/v2/versions/loader/{}/{loader}/profile/json",
            p.version
        );
        register_asset_source(tx, &path, &url, None, None)?;
        for (relative, url, sha, size) in &libraries {
            register_asset_source(
                tx,
                &store.join("libraries").join(relative),
                url,
                *sha,
                *size,
            )?;
        }
        Ok(())
    })?;
    p.fabric = true;
    progress.finish();
    Ok(())
}
