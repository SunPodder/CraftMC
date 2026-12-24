use super::*;

fn mcmeta(id: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        root()?
            .join("store/versions")
            .join(id)
            .join(format!("{id}.json")),
    )?)?)
}

pub(super) fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}
pub(super) fn native_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "64"
    } else if cfg!(target_arch = "x86") {
        "32"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "${arch}"
    }
}
fn extract_natives(bytes: &[u8], dest: &Path, excludes: &[String]) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let Some(name) = file.enclosed_name() else {
            continue;
        };
        let name_str = name.to_string_lossy().replace('\\', "/");
        if excludes.iter().any(|x| name_str.starts_with(x)) || file.is_dir() {
            continue;
        }
        let target = dest.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(target)?;
        std::io::copy(&mut file, &mut out)?;
    }
    Ok(())
}
fn resolve_launch_username(profile: &ProfileData, requested: Option<&str>) -> Result<String> {
    let username = requested.unwrap_or(&profile.username);
    validate_name(username).context("invalid offline username")?;
    Ok(username.to_owned())
}

pub(super) fn do_launch(name: &str, requested_username: Option<&str>) -> Result<i32> {
    let mut p = load(name)?;
    p.username = resolve_launch_username(&p, requested_username)?;
    if !installed(&p.version)? {
        bail!("profile Minecraft version is not fully installed")
    }
    let output = Command::new("java")
        .arg("-version")
        .output()
        .context("Java is unavailable; install Java and ensure java is on PATH")?;
    if !output.status.success() {
        bail!(
            "Java is unusable (java -version exited with {})",
            output.status
        );
    }
    let base_meta = mcmeta(&p.version)?;
    let mut meta = base_meta.clone();
    let mut cp = Vec::new();
    let store = root()?.join("store");
    cp.push(
        store
            .join("versions")
            .join(&p.version)
            .join(format!("{}.jar", p.version))
            .to_string_lossy()
            .into_owned(),
    );
    for l in meta["libraries"].as_array().into_iter().flatten() {
        if let Some(path) = l
            .pointer("/downloads/artifact/path")
            .and_then(Value::as_str)
        {
            cp.push(
                store
                    .join("libraries")
                    .join(path)
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    }
    let pd = profile_path(name)?;
    let game = pd.join("game");
    let assets = store.join("assets");
    let asset_index = base_meta
        .pointer("/assetIndex/id")
        .and_then(Value::as_str)
        .or_else(|| base_meta.get("assets").and_then(Value::as_str))
        .unwrap_or("legacy");
    let game_assets = prepare_legacy_assets(&base_meta, &assets, &game, asset_index)?;
    let natives = pd.join("natives");
    if natives.exists() {
        fs::remove_dir_all(&natives)?;
    }
    fs::create_dir_all(&natives)?;
    let arch = native_arch();
    for l in base_meta["libraries"].as_array().into_iter().flatten() {
        let rules_allow = l["rules"].as_array().is_none_or(|rules| {
            rules.iter().any(|r| {
                r["action"] == "allow" && (r["os"].is_null() || r["os"]["name"] == os_name())
            })
        });
        if !rules_allow {
            continue;
        }
        let natives_map = &l["natives"];
        let Some(template) = natives_map[os_name()].as_str() else {
            continue;
        };
        let classifier = template.replace("${arch}", arch);
        let Some(a) = l
            .pointer("/downloads/classifiers")
            .and_then(|x| x.get(&classifier))
        else {
            continue;
        };
        let rel = a["path"].as_str().context("native path missing")?;
        let jar = store.join("libraries").join(rel);
        let excludes = l["extract"]["exclude"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        extract_natives(&fs::read(jar)?, &natives, &excludes)?;
    }
    if p.fabric {
        let fp = store.join("fabric").join(format!("{}.json", p.version));
        let fabric: Value = serde_json::from_slice(&fs::read(fp)?)?;
        for l in fabric["libraries"].as_array().into_iter().flatten() {
            let (relative, _, _, _) = fabric_library(l)?;
            let library = store.join("libraries").join(relative);
            cp.push(library.to_string_lossy().into_owned());
        }
        if let Some(args) = fabric.pointer("/arguments/jvm").and_then(Value::as_array) {
            let merged = meta["arguments"]["jvm"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(args.iter().cloned())
                .collect::<Vec<_>>();
            meta["arguments"]["jvm"] = Value::Array(merged);
        }
        if let Some(args) = fabric.pointer("/arguments/game").and_then(Value::as_array) {
            let merged = meta["arguments"]["game"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .chain(args.iter().cloned())
                .collect::<Vec<_>>();
            meta["arguments"]["game"] = Value::Array(merged);
        }
        if let Some(main) = fabric.get("mainClass") {
            meta["mainClass"] = main.clone();
        }
    }
    let classpath = cp.join(if cfg!(windows) { ";" } else { ":" });
    let mut args = vec!["-cp".to_string(), classpath.clone()];
    let main = meta["mainClass"]
        .as_str()
        .ok_or_else(|| anyhow!("version metadata missing mainClass"))?;
    if let Some(jvm) = meta.pointer("/arguments/jvm").and_then(Value::as_array) {
        for a in jvm {
            if let Some(s) = a.as_str() {
                args.push(substitute(
                    s,
                    &p,
                    &game,
                    &assets,
                    &natives,
                    asset_index,
                    &game_assets,
                ));
            }
        }
    } else {
        args.push(substitute(
            "-Djava.library.path=${natives_directory}",
            &p,
            &game,
            &assets,
            &natives,
            asset_index,
            &game_assets,
        ));
    }
    args.push(main.into());
    if let Some(m) = meta.get("minecraftArguments").and_then(Value::as_str) {
        args.extend(
            legacy_args(m)
                .iter()
                .map(|x| substitute(x, &p, &game, &assets, &natives, asset_index, &game_assets)),
        );
    } else {
        for a in meta
            .pointer("/arguments/game")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(s) = a.as_str() {
                args.push(substitute(
                    s,
                    &p,
                    &game,
                    &assets,
                    &natives,
                    asset_index,
                    &game_assets,
                ));
            } else if game_argument_allowed(a) {
                if let Some(v) = a["value"].as_str() {
                    args.push(substitute(
                        v,
                        &p,
                        &game,
                        &assets,
                        &natives,
                        asset_index,
                        &game_assets,
                    ))
                } else if let Some(v) = a["value"].as_array() {
                    args.extend(v.iter().filter_map(Value::as_str).map(|s| {
                        substitute(s, &p, &game, &assets, &natives, asset_index, &game_assets)
                    }))
                }
            }
        }
    }
    for arg in &mut args {
        *arg = arg.replace("${classpath}", &classpath);
    }
    let mut cmd = Command::new("java");
    cmd.args(args).current_dir(&game);
    let status = cmd.status().context("failed to start Java")?;
    Ok(status.code().unwrap_or(1))
}
// This launcher enables no optional Minecraft features (demo, custom resolution,
// or quick play). Rules are evaluated in order; the last matching rule wins.
fn game_argument_allowed(argument: &Value) -> bool {
    let Some(rules) = argument.get("rules") else {
        return true;
    };
    let Some(rules) = rules.as_array() else {
        return false;
    };
    let mut allowed = false;
    for rule in rules {
        let os_matches = rule.get("os").is_none_or(|os| {
            os.as_object().is_some_and(|conditions| {
                conditions.iter().all(|(key, value)| match key.as_str() {
                    "name" => value.as_str() == Some(os_name()),
                    "arch" => value.as_str() == Some(std::env::consts::ARCH),
                    _ => false,
                })
            })
        });
        let features_match = rule.get("features").is_none_or(|features| {
            features.as_object().is_some_and(|features| {
                features
                    .values()
                    .all(|value| value.as_bool() == Some(false))
            })
        });
        if os_matches && features_match {
            match rule["action"].as_str() {
                Some("allow") => allowed = true,
                Some("disallow") => allowed = false,
                _ => {}
            }
        }
    }
    allowed
}
pub(super) fn legacy_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            token.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                token.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !token.is_empty() {
                out.push(std::mem::take(&mut token));
            }
        } else {
            token.push(ch);
        }
    }
    if escaped {
        token.push('\\');
    }
    if !token.is_empty() {
        out.push(token);
    }
    out
}
pub(super) fn prepare_legacy_assets(
    meta: &Value,
    assets: &Path,
    game: &Path,
    index_id: &str,
) -> Result<PathBuf> {
    let Some(id) = meta.pointer("/assetIndex/id").and_then(Value::as_str) else {
        return Ok(assets.to_path_buf());
    };
    let index: Value = serde_json::from_slice(&fs::read(
        assets.join("indexes").join(format!("{id}.json")),
    )?)?;
    let virtual_assets = index["virtual"].as_bool() == Some(true);
    let map_resources = index["map_to_resources"].as_bool() == Some(true);
    let virtual_dir = assets.join("virtual").join(index_id);
    let resources_dir = game.join("resources");
    let mut shared_files = Vec::new();
    if virtual_assets || map_resources {
        for (name, object) in index["objects"].as_object().into_iter().flatten() {
            let relative = Path::new(name);
            if !relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                bail!("invalid asset path: {name}");
            }
            let hash = object["hash"].as_str().context("asset hash missing")?;
            let source = assets
                .join("objects")
                .join(&hash[..hash.len().min(2)])
                .join(hash);
            for destination in [
                virtual_assets.then_some(&virtual_dir),
                map_resources.then_some(&resources_dir),
            ]
            .into_iter()
            .flatten()
            {
                let target = destination.join(relative);
                atomic(&target, &fs::read(&source)?)?;
                if destination == &virtual_dir {
                    shared_files.push(target);
                }
            }
        }
    }
    if !shared_files.is_empty() {
        if let Some(id) = meta["id"].as_str() {
            graph()?.transaction(|tx| {
                let version = version_key(id);
                if tx.contains_node(&version)? {
                    let mut dependencies = tx.dependencies(&version)?;
                    for path in &shared_files {
                        let key = file_key(path);
                        tx.upsert_node(&key, Some(path))?;
                        dependencies.push(key);
                    }
                    dependencies.sort();
                    dependencies.dedup();
                    tx.replace_dependencies(&version, &dependencies)?;
                }
                Ok(())
            })?;
        }
    }
    Ok(if virtual_assets {
        virtual_dir
    } else {
        assets.to_path_buf()
    })
}

fn substitute(
    s: &str,
    p: &ProfileData,
    g: &Path,
    a: &Path,
    n: &Path,
    asset_index: &str,
    game_assets: &Path,
) -> String {
    s.replace("${auth_player_name}", &p.username)
        .replace("${version_name}", &p.version)
        .replace("${game_directory}", &g.to_string_lossy())
        .replace("${assets_root}", &a.to_string_lossy())
        .replace("${assets_index_name}", asset_index)
        .replace("${game_assets}", &game_assets.to_string_lossy())
        .replace("${user_type}", "legacy")
        .replace("${auth_uuid}", "00000000000000000000000000000000")
        .replace("${auth_access_token}", "0")
        .replace("${clientid}", "")
        .replace("${user_properties}", "{}")
        .replace("${version_type}", "release")
        .replace("${natives_directory}", &n.to_string_lossy())
}
