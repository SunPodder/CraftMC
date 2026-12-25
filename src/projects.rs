use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ManagedProject {
    pub(super) id: String,
    pub(super) slug: String,
    pub(super) category: String,
    pub(super) filename: String,
    pub(super) sha1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) version_id: Option<String>,
}

pub(super) fn managed_projects_on(
    db: &rusqlite::Connection,
    name: &str,
) -> Result<Vec<ManagedProject>> {
    use rusqlite::OptionalExtension;
    let data: Option<String> = db
        .query_row(
            "SELECT projects FROM profiles WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    match data {
        Some(data) => Ok(serde_json::from_str(&data)?),
        None => Ok(Vec::new()),
    }
}

pub(super) fn managed_projects(name: &str) -> Result<Vec<ManagedProject>> {
    managed_projects_on(&graph()?.connection, name)
}

pub(super) fn save_managed_on(
    db: &rusqlite::Connection,
    name: &str,
    projects: &[ManagedProject],
) -> Result<()> {
    let changed = db.execute(
        "UPDATE profiles SET projects = ?1 WHERE name = ?2",
        rusqlite::params![serde_json::to_string(projects)?, name],
    )?;
    if changed == 0 {
        bail!("profile {name} does not exist")
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn save_managed(name: &str, projects: &[ManagedProject]) -> Result<()> {
    save_managed_on(&graph()?.connection, name, projects)
}

pub(super) fn managed_paths(name: &str, project: &ManagedProject) -> Result<(PathBuf, PathBuf)> {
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
    edges: &mut Vec<(String, String)>,
    parent: Option<&str>,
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
    if let Some(parent) = parent {
        edges.push((parent.to_owned(), id.to_owned()));
    }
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
            edges,
            Some(id),
            progress,
        )
        .with_context(|| format!("required dependency of {slug}"))?;
    }
    Ok(())
}

pub(super) fn add_project(c: &Client, name: &str, query: &str, optional: bool) -> Result<()> {
    let profile = load(name)?;
    let mut projects = managed_projects(name)?;
    let mut progress = InstallProgress::with_title("Resolving Modrinth project", query)?;
    let mut planned = Vec::new();
    let mut edges = Vec::new();
    resolve_project(
        c,
        &profile,
        query,
        None,
        false,
        optional,
        &projects,
        &mut planned,
        &mut edges,
        None,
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
    let mut hashes = std::collections::HashSet::new();
    let downloads: Vec<_> = planned
        .iter()
        .filter(|item| hashes.insert(&item.project.sha1))
        .collect();
    progress.plan(downloads.iter().map(|item| item.size));
    for item in downloads {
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
    progress.verifying();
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
            .iter()
            .filter(|item| !projects.iter().any(|p| p.id == item.project.id))
            .map(|item| item.project.clone())
            .collect();
        projects.extend(additions);
        graph()?.transaction(|tx| {
            for item in &planned {
                let key = project_key(name, &item.project.id);
                let (_, path) = managed_paths(name, &item.project)?;
                tx.upsert_node(&key, None)?;
                tx.upsert_node(&file_key(&path), Some(&path))?;
                tx.set_asset_source(
                    &file_key(&path),
                    &item.url,
                    Some(&item.project.sha1),
                    item.size,
                )?;
            }
            for item in &planned {
                let key = project_key(name, &item.project.id);
                let (_, path) = managed_paths(name, &item.project)?;
                let mut deps = tx.dependencies(&key)?;
                deps.push(file_key(&path));
                deps.extend(
                    edges
                        .iter()
                        .filter(|(parent, _)| parent == &item.project.id)
                        .map(|(_, child)| project_key(name, child)),
                );
                deps.sort();
                deps.dedup();
                tx.replace_dependencies(&key, &deps)?;
            }
            let id = &planned
                .first()
                .context("missing resolved project")?
                .project
                .id;
            tx.set_root(&project_root(name, id), &project_key(name, id), true)?;
            save_managed_on(tx.transaction, name, &projects)
        })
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

pub(super) fn remove_project(name: &str, query: &str) -> Result<()> {
    let projects = managed_projects(name)?;
    let project = projects
        .iter()
        .find(|p| p.id == query || p.slug.eq_ignore_ascii_case(query))
        .ok_or_else(|| anyhow!("project {query} is not managed by this profile"))?;
    graph()?.transaction(|tx| {
        let root = project_root(name, &project.id);
        if !tx.roots()?.iter().any(|r| r.root == root) {
            bail!(
                "project {} is an automatic dependency; remove its dependents first",
                project.slug
            );
        }
        tx.remove_root(&root)?;
        collect_orphans(tx)
    })
}
