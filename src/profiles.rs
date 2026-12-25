use super::*;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct ProfileData {
    pub(super) version: String,
    pub(super) username: String,
    #[serde(default)]
    pub(super) fabric: bool,
    #[serde(default)]
    pub(super) iris: bool,
    #[serde(default)]
    pub(super) managed_iris: Option<String>,
}

pub(super) fn create(
    c: &Client,
    name: &str,
    version: &str,
    username: &str,
    fabric: bool,
) -> Result<()> {
    validate_name(name)?;
    validate_name(username)?;
    let dir = profile_path(name)?;
    if profile_exists(name)? {
        bail!("profile already exists")
    }
    install_version(c, version, false)?;
    let mut profile = ProfileData {
        version: version.to_owned(),
        username: username.to_owned(),
        ..Default::default()
    };
    if fabric {
        enable_fabric(c, &mut profile)?;
    }
    for d in ["saves", "config", "mods", "resourcepacks", "shaderpacks"] {
        fs::create_dir_all(dir.join("game").join(d))?;
    }
    set_profile_roots(name, &profile)?;
    let mut db = graph()?;
    let tx = db.connection.transaction()?;
    let count: i64 = tx.query_row("SELECT COUNT(*) FROM profiles", [], |row| row.get(0))?;
    tx.execute(
        "INSERT INTO profiles (name, data) VALUES (?1, ?2)",
        rusqlite::params![name, serde_json::to_string(&profile)?],
    )?;
    if count == 0 {
        tx.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES ('active_profile', ?1)",
            [name],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn repair_profiles() -> Result<()> {
    let mut conflicts = Vec::new();
    for name in list_profiles()? {
        let game = profile_path(&name)?.join("game");
        for directory in ["saves", "config", "mods", "resourcepacks", "shaderpacks"] {
            fs::create_dir_all(game.join(directory))
                .with_context(|| format!("cannot restore directories for profile {name}"))?;
        }
        for project in managed_projects(&name)? {
            let (link, store) = managed_paths(&name, &project)?;
            match fs::symlink_metadata(&link) {
                Ok(metadata) => {
                    if !metadata.file_type().is_symlink() || fs::read_link(&link)? != store {
                        conflicts.push(link);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    #[cfg(unix)]
                    std::os::unix::fs::symlink(&store, &link).with_context(|| {
                        format!("cannot restore managed link {}", link.display())
                    })?;
                    #[cfg(windows)]
                    std::os::windows::fs::symlink_file(&store, &link).with_context(|| {
                        format!("cannot restore managed link {}", link.display())
                    })?;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("cannot inspect managed link {}", link.display())
                    });
                }
            }
        }
    }
    if !conflicts.is_empty() {
        bail!(
            "refusing to overwrite modified managed paths: {}",
            conflicts
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

pub(super) fn profile_exists(name: &str) -> Result<bool> {
    validate_name(name)?;
    Ok(graph()?.connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM profiles WHERE name = ?1)",
        [name],
        |row| row.get(0),
    )?)
}

pub(super) fn list_profiles() -> Result<Vec<String>> {
    let db = graph()?;
    let mut stmt = db
        .connection
        .prepare("SELECT name FROM profiles ORDER BY name")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(super) fn selected_profile() -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    Ok(graph()?
        .connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'active_profile'",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn set_active_profile(name: &str) -> Result<()> {
    load(name)?;
    graph()?.connection.execute("INSERT INTO settings (key, value) VALUES ('active_profile', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value", [name])?;
    Ok(())
}

pub(super) fn delete_profile_config(name: &str) -> Result<()> {
    let mut db = graph()?;
    let tx = db.connection.transaction()?;
    tx.execute(
        "DELETE FROM settings WHERE key = 'active_profile' AND value = ?1",
        [name],
    )?;
    tx.execute("DELETE FROM profiles WHERE name = ?1", [name])?;
    tx.commit()?;
    Ok(())
}

pub(super) fn load(name: &str) -> Result<ProfileData> {
    validate_name(name)?;
    let data: String = graph()?
        .connection
        .query_row("SELECT data FROM profiles WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .with_context(|| format!("profile {name} does not exist"))?;
    Ok(serde_json::from_str(&data)?)
}
pub(super) fn save(name: &str, p: &ProfileData) -> Result<()> {
    validate_name(name)?;
    graph()?.connection.execute("INSERT INTO profiles (name, data) VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET data = excluded.data", rusqlite::params![name, serde_json::to_string(p)?])?;
    Ok(())
}

pub(super) fn clear_removed_legacy_iris(name: &str, profile: &mut ProfileData) -> Result<()> {
    if !profile.iris && profile.managed_iris.is_none() {
        return Ok(());
    }
    let file = profile.managed_iris.as_deref().context(
        "legacy Iris is enabled but its filename is unknown; inspect the profile's mods directory and remove Iris",
    )?;
    if file.is_empty()
        || Path::new(file).file_name().and_then(|s| s.to_str()) != Some(file)
        || file.contains('\\')
    {
        bail!("invalid legacy Iris filename in profile configuration; inspect the mods directory")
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

pub(super) fn active_profile(name: Option<String>) -> Result<String> {
    let name = match name {
        Some(name) => name,
        None => selected_profile()?
            .context("no active profile; select one with `icraftmc profile use NAME`")?,
    };
    load(&name)?;
    Ok(name)
}
