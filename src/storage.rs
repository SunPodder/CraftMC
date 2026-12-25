use super::*;

pub(super) fn root() -> Result<PathBuf> {
    Ok(dirs::home_dir()
        .context("cannot resolve home directory")?
        .join(".icraftmc"))
}
pub(super) fn database_path() -> Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("cannot resolve user data directory")?
        .join("icraftmc")
        .join("index.sqlite"))
}
pub(super) fn profile_path(name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    Ok(root()?.join("profiles").join(name))
}
pub(super) fn validate_name(n: &str) -> Result<()> {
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
pub(super) fn atomic(path: &Path, data: &[u8]) -> Result<()> {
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
