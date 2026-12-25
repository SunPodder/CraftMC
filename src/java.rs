use super::*;
use sha2::Sha256;

pub(super) fn java_key(major: u32) -> String {
    format!("java:{major}")
}
fn java_dir(major: u32) -> Result<PathBuf> {
    Ok(root()?.join("store/java").join(major.to_string()))
}
fn archive_path(major: u32) -> Result<PathBuf> {
    Ok(root()?.join("store/java").join(format!("{major}.archive")))
}

pub(super) fn required_java(meta: &Value) -> Result<u32> {
    match meta.pointer("/javaVersion/majorVersion") {
        None => Ok(8),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .context("invalid Minecraft Java major version"),
    }
}

pub(super) fn parse_java_version(text: &str) -> Option<u32> {
    let version = text.lines().find_map(|line| {
        let (_, tail) = line.split_once("version \"")?;
        tail.split('"').next()
    })?;
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

pub(super) fn system_java(required: u32) -> Option<PathBuf> {
    #[cfg(all(test, windows))]
    if let Some(major) = std::env::var_os("ICRAFTMC_TEST_SYSTEM_JAVA_MAJOR") {
        return (major.to_string_lossy().parse::<u32>().ok()? >= required)
            .then(|| PathBuf::from("fixture-java"));
    }
    let output = Command::new("java").arg("-version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    (parse_java_version(&text)? >= required).then(|| PathBuf::from("java"))
}

fn platform() -> Result<(&'static str, &'static str)> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "windows" => "windows",
        "macos" => "mac",
        other => bail!("Adoptium Java is unsupported on {other}"),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        "x86" => "x32",
        "arm" => "arm",
        other => bail!("Adoptium Java is unsupported on architecture {other}"),
    };
    Ok((os, arch))
}

fn executable_in(dir: &Path) -> Result<PathBuf> {
    let exe = if cfg!(windows) { "java.exe" } else { "java" };
    fn find(dir: &Path, exe: &str, depth: usize) -> Result<Option<PathBuf>> {
        if depth > 4 {
            return Ok(None);
        }
        let direct = dir.join("bin").join(exe);
        if direct.is_file() {
            return Ok(Some(direct));
        }
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                if let Some(path) = find(&entry.path(), exe, depth + 1)? {
                    return Ok(Some(path));
                }
            }
        }
        Ok(None)
    }
    find(dir, exe, 0)?.context("Java archive does not contain bin/java")
}

fn extract_archive(major: u32) -> Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = java_dir(major)?;
    let parent = dir.parent().unwrap();
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{major}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    fs::create_dir(&temp)?;
    let result = (|| -> Result<()> {
        let file = fs::File::open(archive_path(major)?)?;
        if cfg!(windows) {
            let mut zip = zip::ZipArchive::new(file)?;
            for i in 0..zip.len() {
                let mut item = zip.by_index(i)?;
                let path = item.enclosed_name().context("unsafe Java ZIP entry")?;
                if item
                    .unix_mode()
                    .is_some_and(|mode| mode & 0o170000 == 0o120000)
                {
                    bail!("Java ZIP contains a symbolic link");
                }
                let target = temp.join(path);
                if item.is_dir() {
                    fs::create_dir_all(&target)?;
                } else {
                    fs::create_dir_all(target.parent().unwrap())?;
                    let mut out = fs::File::create(&target)?;
                    std::io::copy(&mut item, &mut out)?;
                }
            }
        } else {
            let decoder = flate2::read::GzDecoder::new(file);
            let mut tar = tar::Archive::new(decoder);
            for entry in tar.entries()? {
                let mut entry = entry?;
                let kind = entry.header().entry_type();
                if !(kind.is_file() || kind.is_dir() || kind.is_symlink() || kind.is_hard_link()) {
                    bail!("unsupported Java tar entry type");
                }
                if kind.is_symlink() || kind.is_hard_link() {
                    let path = entry.path()?;
                    let target = entry
                        .link_name()?
                        .context("Java archive link has no target")?;
                    let mut depth = if kind.is_symlink() {
                        path.parent().map_or(0, |p| p.components().count())
                    } else {
                        0
                    };
                    for part in target.components() {
                        match part {
                            std::path::Component::Normal(_) => depth += 1,
                            std::path::Component::CurDir => (),
                            std::path::Component::ParentDir if depth > 0 => depth -= 1,
                            _ => bail!("unsafe Java archive link"),
                        }
                    }
                }
                if !entry.unpack_in(&temp)? {
                    bail!("unsafe Java tar entry");
                }
            }
        }
        executable_in(&temp)?;
        let backup = temp.with_extension("old");
        let had_previous = dir.exists();
        if had_previous {
            fs::rename(&dir, &backup)?;
        }
        if let Err(error) = fs::rename(&temp, &dir) {
            if had_previous {
                fs::rename(&backup, &dir).context("restoring previous Java runtime")?;
            }
            return Err(error.into());
        }
        if had_previous {
            fs::remove_dir_all(backup)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temp);
    }
    result
}

pub(super) fn install_java(c: &Client, major: u32, manual: bool) -> Result<PathBuf> {
    if major == 0 {
        bail!("invalid Java major version");
    }
    let key = java_key(major);
    if graph()?.transaction(|tx| {
        if !tx.contains_node(&key)? {
            return Ok(false);
        }
        if manual {
            tx.set_root(&format!("manual:java:{major}"), &key, true)?;
        }
        Ok(true)
    })? {
        return executable_in(&java_dir(major)?).context("managed Java is missing; run repair");
    }
    let (os, arch) = platform()?;
    let url = format!(
        "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?architecture={arch}&image_type=jre&os={os}&vendor=eclipse"
    );
    let mut progress = InstallProgress::with_title("Installing Java", &major.to_string())?;
    progress.resolving("Fetching Adoptium metadata", Some(&url));
    let metadata = c.json(&url)?;
    let item = metadata
        .as_array()
        .and_then(|v| v.first())
        .context("no Adoptium JRE is available for this platform and version")?;
    if item
        .pointer("/version/major")
        .is_some_and(|v| v.as_u64() != Some(u64::from(major)))
        || item
            .pointer("/binary/os")
            .is_some_and(|v| v.as_str() != Some(os))
        || item
            .pointer("/binary/architecture")
            .is_some_and(|v| v.as_str() != Some(arch))
        || item
            .pointer("/binary/image_type")
            .is_some_and(|v| v.as_str() != Some("jre"))
    {
        bail!("Adoptium returned an incompatible Java asset");
    }
    let package = item
        .pointer("/binary/package")
        .context("Adoptium package metadata missing")?;
    let link = package["link"]
        .as_str()
        .filter(|s| s.starts_with("https://"))
        .context("invalid Adoptium download URL")?;
    let checksum = package["checksum"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("invalid Adoptium SHA-256 checksum")?;
    let size = package["size"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("invalid Adoptium package size")?;
    let path = archive_path(major)?;
    fs::create_dir_all(path.parent().unwrap())?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    progress.plan([Some(size)]);
    let result = (|| -> Result<()> {
        let mut item_progress = progress.begin("Java runtime", link, Some(size));
        item_progress.connecting();
        let mut response = c.response(link)?;
        item_progress.response_size(Some(size));
        let mut out = fs::File::create(&tmp)?;
        let mut digest = Sha256::new();
        let mut count = 0u64;
        let mut buffer = [0u8; 65536];
        loop {
            let n = response.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n])?;
            digest.update(&buffer[..n]);
            count += n as u64;
            item_progress.advance(n as u64);
        }
        out.sync_all()?;
        if count != size || !hex::encode(digest.finalize()).eq_ignore_ascii_case(checksum) {
            bail!("Adoptium Java archive verification failed");
        }
        fs::rename(&tmp, &path)?;
        item_progress.completed();
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    extract_archive(major)?;
    let executable = executable_in(&java_dir(major)?)?;
    graph()?.transaction(|tx| {
        register_files(tx, &key, &[path.clone()])?;
        register_asset_source(tx, &path, link, None, Some(size))?;
        tx.transaction.execute(
            "INSERT INTO java_checksums (node, sha256) VALUES (?1, ?2)",
            rusqlite::params![key, checksum],
        )?;
        if manual {
            tx.set_root(&format!("manual:java:{major}"), &key, true)?;
        }
        Ok(())
    })?;
    progress.finish();
    Ok(executable)
}

pub(super) fn list_java() -> Result<Vec<(u32, bool)>> {
    graph()?.transaction(|tx| {
        let mut stmt = tx
            .transaction
            .prepare("SELECT key FROM nodes WHERE key LIKE 'java:%' ORDER BY key")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let roots = tx.roots()?;
        let mut versions = Vec::new();
        for key in keys {
            let major = key.strip_prefix("java:").unwrap().parse::<u32>()?;
            versions.push((major, roots.iter().any(|r| r.key == key && r.manual)));
        }
        versions.sort_unstable_by_key(|v| v.0);
        Ok(versions)
    })
}

pub(super) fn uninstall_java(major: u32) -> Result<()> {
    graph()?.transaction(|tx| {
        let root = format!("manual:java:{major}");
        if !tx.roots()?.iter().any(|r| r.root == root) {
            bail!("Java {major} is not manually installed");
        }
        tx.remove_root(&root)?;
        collect_orphans(tx)
    })
}

pub(super) fn select_java(c: &Client, major: u32, version: &str) -> Result<PathBuf> {
    if let Some(path) = system_java(major) {
        return Ok(path);
    }
    let path = install_java(c, major, false)?;
    graph()?.transaction(|tx| {
        let key = version_key(version);
        let mut deps = tx.dependencies(&key)?;
        let java = java_key(major);
        if !deps.contains(&java) {
            deps.push(java);
            tx.replace_dependencies(&key, &deps)?;
        }
        Ok(())
    })?;
    Ok(path)
}

pub(super) fn repair_java() -> Result<()> {
    for (major, _) in list_java()? {
        let db = graph()?;
        let expected: String = db.connection.query_row(
            "SELECT sha256 FROM java_checksums WHERE node = ?1",
            [java_key(major)],
            |row| row.get(0),
        )?;
        let mut file = fs::File::open(archive_path(major)?)?;
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 65536];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        if !hex::encode(digest.finalize()).eq_ignore_ascii_case(&expected) {
            bail!("Java {major} archive SHA-256 verification failed");
        }
        extract_archive(major)?;
    }
    Ok(())
}

pub(super) fn remove_java_dir(major: u32) -> Result<()> {
    match fs::remove_dir_all(java_dir(major)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
