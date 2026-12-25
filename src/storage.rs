use super::*;

pub(super) fn root() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(home) = std::env::var_os("ICRAFTMC_TEST_HOME") {
        return Ok(PathBuf::from(home).join(".icraftmc"));
    }
    Ok(dirs::home_dir()
        .context("cannot resolve home directory")?
        .join(".icraftmc"))
}
pub(super) fn database_path() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(data) = std::env::var_os("ICRAFTMC_TEST_DATA_DIR") {
        return Ok(PathBuf::from(data).join("icraftmc").join("index.sqlite"));
    }
    Ok(dirs::data_dir()
        .context("cannot resolve user data directory")?
        .join("icraftmc")
        .join("index.sqlite"))
}
pub(super) fn profile_path(name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    #[cfg(windows)]
    {
        let upper = name.to_ascii_uppercase();
        if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && matches!(upper.as_bytes()[3], b'1'..=b'9'))
        {
            bail!("invalid profile name: reserved by Windows")
        }
    }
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
#[cfg(unix)]
pub(super) fn create_managed_file(store: &Path, path: &Path) -> Result<()> {
    std::os::unix::fs::symlink(store, path)?;
    Ok(())
}

#[cfg(windows)]
pub(super) fn create_managed_file(store: &Path, path: &Path) -> Result<()> {
    let mut source = fs::File::open(store)?;
    let mut destination = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(error) = std::io::copy(&mut source, &mut destination) {
        drop(destination);
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

pub(super) fn managed_file_matches(path: &Path, store: &Path, sha1: &str) -> Result<bool> {
    #[cfg(unix)]
    {
        let _ = sha1;
        Ok(fs::read_link(path)? == store)
    }
    #[cfg(windows)]
    {
        let _ = store;
        let metadata = fs::symlink_metadata(path)?;
        Ok(metadata.file_type().is_file() && file_sha1(path)?.eq_ignore_ascii_case(sha1))
    }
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
