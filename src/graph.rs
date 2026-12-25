use super::*;

pub(super) fn graph() -> Result<database::Database> {
    let path = database_path()?;
    fs::create_dir_all(path.parent().unwrap())?;
    database::Database::open(&path)
}

pub(super) fn version_key(id: &str) -> String {
    format!("version:{id}")
}
pub(super) fn fabric_key(id: &str) -> String {
    format!("fabric:{id}")
}
pub(super) fn project_key(profile: &str, id: &str) -> String {
    format!("project:{profile}:{id}")
}
pub(super) fn project_root(profile: &str, id: &str) -> String {
    format!("project:{profile}:{id}")
}
pub(super) fn file_key(path: &Path) -> String {
    format!("file:{}", path.display())
}

pub(super) fn register_files(
    tx: &mut database::GraphTx<'_>,
    key: &str,
    paths: &[PathBuf],
) -> Result<()> {
    tx.upsert_node(key, None)?;
    let mut dependencies = Vec::new();
    for path in paths {
        let file = file_key(path);
        tx.upsert_node(&file, Some(path))?;
        dependencies.push(file);
    }
    tx.replace_dependencies(key, &dependencies)
}

pub(super) fn file_sha1(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hash = Sha1::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

pub(super) fn register_asset_source(
    tx: &mut database::GraphTx<'_>,
    path: &Path,
    url: &str,
    sha: Option<&str>,
    size: Option<u64>,
) -> Result<()> {
    let observed = if sha.is_none() {
        Some(file_sha1(path)?)
    } else {
        None
    };
    tx.set_asset_source(&file_key(path), url, sha.or(observed.as_deref()), size)
}

pub(super) fn collect_orphans(tx: &mut database::GraphTx<'_>) -> Result<()> {
    let orphans = tx.orphans()?;
    let store = root()?.join("store");
    let mut profiles = std::collections::HashMap::<String, Vec<ManagedProject>>::new();
    for node in &orphans {
        if let Some(rest) = node.key.strip_prefix("project:") {
            let (name, id) = rest.split_once(':').context("invalid project graph key")?;
            if !profiles.contains_key(name) {
                profiles.insert(name.to_owned(), managed_projects_on(tx.transaction, name)?);
            }
            let projects = profiles.get_mut(name).unwrap();
            if let Some(index) = projects.iter().position(|p| p.id == id) {
                let (link, target) = managed_paths(name, &projects[index])?;
                match managed_file_matches(&link, &target, &projects[index].sha1) {
                    Ok(true) => (),
                    Err(e)
                        if e.downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        ()
                    }
                    _ => bail!(
                        "refusing to remove modified or unmanaged file {}",
                        link.display()
                    ),
                }
                projects.remove(index);
            }
        }
        if let Some(path) = &node.path {
            if !path.starts_with(&store)
                || path
                    .strip_prefix(&store)?
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                bail!("unsafe indexed store path {}", path.display());
            }
        }
    }
    for node in &orphans {
        if let Some(major) = node.key.strip_prefix("java:") {
            java::remove_java_dir(major.parse()?)?;
        }
        if let Some(rest) = node.key.strip_prefix("project:") {
            let (name, id) = rest.split_once(':').context("invalid project graph key")?;
            if let Some(project) = managed_projects_on(tx.transaction, name)?
                .iter()
                .find(|p| p.id == id)
            {
                let (link, _) = managed_paths(name, project)?;
                match fs::remove_file(link) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if let Some(path) = &node.path {
            match fs::remove_file(path) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    for (name, projects) in profiles {
        save_managed_on(tx.transaction, &name, &projects)?;
    }
    tx.remove_nodes(&orphans.into_iter().map(|node| node.key).collect::<Vec<_>>())
}

pub(super) fn set_profile_roots(name: &str, profile: &ProfileData) -> Result<()> {
    graph()?.transaction(|tx| {
        let version = version_key(&profile.version);
        tx.upsert_node(&version, None)?;
        tx.set_root(&format!("profile:{name}:version"), &version, false)?;
        let fabric_root = format!("profile:{name}:fabric");
        if profile.fabric {
            tx.set_root(&fabric_root, &fabric_key(&profile.version), false)?;
        } else {
            tx.remove_root(&fabric_root)?;
        }
        collect_orphans(tx)
    })
}
