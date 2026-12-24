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
    if dir.exists() {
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
    save(name, &profile)?;
    set_profile_roots(name, &profile)
}

pub(super) fn load(name: &str) -> Result<ProfileData> {
    Ok(serde_json::from_slice(&fs::read(
        profile_path(name)?.join("profile.json"),
    )?)?)
}
pub(super) fn save(name: &str, p: &ProfileData) -> Result<()> {
    atomic(
        &profile_path(name)?.join("profile.json"),
        &serde_json::to_vec_pretty(p)?,
    )
}

pub(super) fn clear_removed_legacy_iris(name: &str, profile: &mut ProfileData) -> Result<()> {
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

pub(super) fn active_profile(name: Option<String>) -> Result<String> {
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
