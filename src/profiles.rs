use super::*;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct ProfileData {
    pub(super) version: String,
    pub(super) username: String,
    pub(super) fabric: bool,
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
    #[cfg(any(windows, target_os = "macos"))]
    if list_profiles()?
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(name))
    {
        bail!("profile name conflicts with an existing profile")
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
                Ok(_) => {
                    if !managed_file_matches(&link, &store, &project.sha1).unwrap_or(false) {
                        let valid_file = fs::symlink_metadata(&link)
                            .is_ok_and(|metadata| metadata.file_type().is_file())
                            && file_sha1(&link)
                                .is_ok_and(|sha1| sha1.eq_ignore_ascii_case(&project.sha1));
                        if valid_file {
                            fs::remove_file(&link)?;
                            create_managed_file(&store, &link).with_context(|| {
                                format!("cannot restore managed file {}", link.display())
                            })?;
                        } else {
                            conflicts.push(link);
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    create_managed_file(&store, &link).with_context(|| {
                        format!("cannot restore managed file {}", link.display())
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

pub(super) fn set_username(name: &str, username: &str) -> Result<()> {
    validate_name(username)?;
    let mut profile = load(name)?;
    profile.username = username.to_owned();
    save(name, &profile)
}

pub(super) fn profile_list() -> Result<String> {
    use std::fmt::Write as _;

    let active = selected_profile()?;
    let mut output = String::new();
    for name in list_profiles()? {
        let profile = load(&name)?;
        writeln!(
            output,
            "{}{}  Minecraft {}  {}",
            name,
            if active.as_deref() == Some(&name) {
                " (active)"
            } else {
                ""
            },
            profile.version,
            if profile.fabric { "Fabric" } else { "Vanilla" }
        )?;
    }
    Ok(output)
}

pub(super) fn profile_show(name: &str) -> Result<String> {
    use std::fmt::Write as _;

    let profile = load(name)?;
    let title = console::Style::new().bold().cyan();
    let label = console::Style::new().bold();
    let value = console::Style::new().white();
    let active = selected_profile()?;
    let heading = if active.as_deref() == Some(name) {
        format!("Profile: {name} (active)")
    } else {
        format!("Profile: {name}")
    };
    let mut output = format!("{}\n", title.apply_to(heading));
    if let Some(active) = active.as_deref().filter(|active| *active != name) {
        writeln!(
            output,
            "  {} {}",
            label.apply_to("Active profile:"),
            value.apply_to(active)
        )?;
    }
    writeln!(
        output,
        "  {} {}",
        label.apply_to("Minecraft version:"),
        value.apply_to(&profile.version)
    )?;
    writeln!(
        output,
        "  {} {}",
        label.apply_to("Username:"),
        value.apply_to(&profile.username)
    )?;
    writeln!(
        output,
        "  {} {}",
        label.apply_to("Fabric:"),
        value.apply_to(if profile.fabric {
            "enabled"
        } else {
            "disabled"
        })
    )?;

    graph()?.transaction(|tx| {
        let roots = tx.roots()?;
        let mut projects = managed_projects_on(tx.transaction, name)?;
        projects.sort_by(|a, b| a.slug.cmp(&b.slug).then(a.id.cmp(&b.id)));
        writeln!(output, "\n{}", title.apply_to("Installed Modrinth assets"))?;
        if projects.is_empty() {
            writeln!(output, "  {}", console::Style::new().dim().apply_to("None"))?;
        } else {
            let keys: Vec<_> = projects.iter().map(|p| project_key(name, &p.id)).collect();
            let manual: Vec<_> = projects
                .iter()
                .map(|p| {
                    roots
                        .iter()
                        .any(|r| r.root == project_root(name, &p.id) && r.manual)
                })
                .collect();
            let mut children = vec![Vec::new(); projects.len()];
            for (index, key) in keys.iter().enumerate() {
                let dependencies = tx.dependencies(key)?;
                children[index] = keys
                    .iter()
                    .enumerate()
                    .filter_map(|(child, key)| dependencies.contains(key).then_some(child))
                    .collect();
            }
            fn render(
                output: &mut String,
                index: usize,
                prefix: &str,
                last: bool,
                projects: &[ManagedProject],
                manual: &[bool],
                children: &[Vec<usize>],
                visited: &mut [bool],
                path: &mut [bool],
            ) -> Result<()> {
                let cycle = path[index];
                let repeated = visited[index];
                writeln!(output, "{}", {
                    let line = format!(
                        "  {prefix}{}{}  {}{}",
                        if last { "└── " } else { "├── " },
                        projects[index].slug,
                        if manual[index] { "manual" } else { "automatic" },
                        if cycle { " (cycle)" } else { "" }
                    );
                    if prefix.is_empty() {
                        line
                    } else {
                        console::Style::new().dim().apply_to(line).to_string()
                    }
                })?;
                visited[index] = true;
                if !cycle && !repeated {
                    path[index] = true;
                    for (position, &child) in children[index].iter().enumerate() {
                        let child_last = position + 1 == children[index].len();
                        let child_prefix =
                            format!("{prefix}{}", if last { "    " } else { "│   " });
                        render(
                            output,
                            child,
                            &child_prefix,
                            child_last,
                            projects,
                            manual,
                            children,
                            visited,
                            path,
                        )?;
                    }
                    path[index] = false;
                } else if !cycle && !children[index].is_empty() {
                    writeln!(
                        output,
                        "{}",
                        console::Style::new().dim().apply_to(format!(
                            "  {prefix}{}└── ...",
                            if last { "    " } else { "│   " }
                        ))
                    )?;
                }
                Ok(())
            }
            let mut visited = vec![false; projects.len()];
            let mut path = vec![false; projects.len()];
            let roots: Vec<_> = (0..projects.len()).filter(|&index| manual[index]).collect();
            for &index in &roots {
                render(
                    &mut output,
                    index,
                    "",
                    false,
                    &projects,
                    &manual,
                    &children,
                    &mut visited,
                    &mut path,
                )?;
            }
            let remaining: Vec<_> = (0..projects.len())
                .filter(|&index| !visited[index])
                .collect();
            for (position, &index) in remaining.iter().enumerate() {
                render(
                    &mut output,
                    index,
                    "",
                    position + 1 == remaining.len(),
                    &projects,
                    &manual,
                    &children,
                    &mut visited,
                    &mut path,
                )?;
            }
        }
        Ok(())
    })?;
    Ok(output)
}

pub(super) fn active_profile(name: Option<String>) -> Result<String> {
    let name = match name {
        Some(name) => name,
        None => selected_profile()?
            .context("no active profile; select one with `craftmc profile use NAME`")?,
    };
    load(&name)?;
    Ok(name)
}
