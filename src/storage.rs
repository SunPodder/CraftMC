use super::*;

pub(super) fn root() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(home) = std::env::var_os("CRAFTMC_TEST_HOME") {
        return Ok(PathBuf::from(home).join(".craftmc"));
    }
    Ok(dirs::home_dir()
        .context("cannot resolve home directory")?
        .join(".craftmc"))
}
pub(super) fn database_path() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(data) = std::env::var_os("CRAFTMC_TEST_DATA_DIR") {
        return Ok(PathBuf::from(data).join("craftmc").join("index.sqlite"));
    }
    Ok(dirs::data_dir()
        .context("cannot resolve user data directory")?
        .join("craftmc")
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
pub(super) fn create_managed_file(store: &Path, path: &Path) -> Result<()> {
    fs::hard_link(store, path)?;
    Ok(())
}

pub(super) fn managed_file_matches(path: &Path, store: &Path, sha1: &str) -> Result<bool> {
    let path_metadata = fs::symlink_metadata(path)?;
    if !path_metadata.file_type().is_file() {
        return Ok(false);
    }
    let store_metadata = match fs::symlink_metadata(store) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(file_sha1(path)?.eq_ignore_ascii_case(sha1));
        }
        Err(error) => return Err(error.into()),
    };
    if !store_metadata.file_type().is_file() {
        return Ok(false);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(path_metadata.dev() == store_metadata.dev()
            && path_metadata.ino() == store_metadata.ino())
    }
    #[cfg(windows)]
    {
        // Stable std APIs do not expose Windows file identity on all supported toolchains.
        // Hardlinks have identical contents and size; compare these after checking metadata.
        Ok(path_metadata.len() == store_metadata.len()
            && file_sha1(path)?.eq_ignore_ascii_case(sha1)
            && file_sha1(store)?.eq_ignore_ascii_case(sha1))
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
