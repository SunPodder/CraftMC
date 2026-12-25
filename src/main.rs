use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

mod database;
mod fabric;
mod graph;
mod install;
mod java;
mod launch;
mod network;
mod profiles;
mod progress;
mod projects;
mod repair;
mod storage;
mod version_grid;

use fabric::*;
use graph::*;
use install::*;
use java::*;
use launch::*;
use network::*;
use profiles::*;
use progress::InstallProgress;
use projects::*;
use repair::*;
use storage::*;

fn help_styles() -> clap::builder::styling::Styles {
    use clap::builder::styling::{AnsiColor, Effects, Styles};

    Styles::styled()
        .header(AnsiColor::BrightCyan.on_default() | Effects::BOLD)
        .usage(AnsiColor::BrightMagenta.on_default() | Effects::BOLD)
        .literal(AnsiColor::BrightGreen.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::BrightYellow.on_default())
        .error(AnsiColor::BrightRed.on_default() | Effects::BOLD)
        .valid(AnsiColor::BrightGreen.on_default() | Effects::BOLD)
        .invalid(AnsiColor::BrightRed.on_default() | Effects::BOLD)
}

#[derive(Parser)]
#[command(
    name = "icraftmc",
    about = "Manage Minecraft versions, isolated profiles, and Modrinth projects",
    long_about = "Manage shared Minecraft version installations and isolated profiles. Launch a profile, not a bare version.",
    version,
    color = clap::ColorChoice::Always,
    styles = help_styles()
)]
struct Cli {
    #[command(subcommand)]
    command: Top,
}
#[derive(clap::ValueEnum, Clone, Copy, Default)]
enum VersionSort {
    #[default]
    Newest,
    Oldest,
    Id,
}
#[derive(Subcommand)]
enum Version {
    #[command(
        about = "List available Minecraft releases or indexed installed versions",
        long_about = "List available Minecraft releases or indexed installed versions. Installed versions are highlighted in green."
    )]
    List {
        #[arg(
            long,
            help = "List indexed installed versions without contacting Mojang"
        )]
        installed: bool,
        #[arg(
            value_name = "QUERY",
            help = "Case-insensitive substring of a version ID"
        )]
        query: Option<String>,
        #[arg(
            long,
            conflicts_with = "installed",
            help = "Include snapshots and other non-release versions"
        )]
        all: bool,
        #[arg(long, value_enum, default_value_t = VersionSort::Newest, conflicts_with = "installed", help = "Sort manifest results by release date or version ID")]
        sort: VersionSort,
        #[arg(
            long,
            value_name = "COUNT",
            help = "Show at most this many matching versions"
        )]
        limit: Option<usize>,
    },
    #[command(
        about = "Install one Minecraft version and its shared required artifacts",
        long_about = "Install one Minecraft version and its shared required artifacts. Set ICRAFTMC_DOWNLOAD_CONCURRENCY to a value from 1 to 128 to change the number of concurrent downloads (default: 16)."
    )]
    Install {
        #[arg(
            value_name = "VERSION_ID",
            help = "Exact version ID from `version list`"
        )]
        id: String,
    },
    #[command(about = "Remove a manual version installation and unreferenced shared artifacts")]
    Uninstall {
        #[arg(
            value_name = "VERSION_ID",
            help = "Manually installed Minecraft version ID"
        )]
        id: String,
    },
}
#[derive(Subcommand)]
enum Top {
    #[command(about = "List, install, or uninstall Minecraft versions")]
    Version {
        #[command(subcommand)]
        command: Version,
    },
    #[command(
        about = "Scan and repair installed game files and profiles",
        long_about = "Scan all indexed installations for missing or damaged files, redownload artifacts from their recorded sources, and restore managed profile files. User-owned files are not restored."
    )]
    Repair,
    #[command(about = "Install, list, or uninstall managed Java runtimes")]
    Java {
        #[command(subcommand)]
        command: Java,
    },
    #[command(about = "Create and manage isolated game profiles")]
    Profile {
        #[command(subcommand)]
        command: Profile,
    },
    #[command(about = "Add or remove Modrinth projects in a profile")]
    Project {
        #[command(subcommand)]
        command: Project,
    },
    #[command(about = "Launch a profile using its offline username")]
    Launch {
        #[arg(
            value_name = "PROFILE",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(
            long,
            value_name = "USERNAME",
            help = "Override the profile offline username for this launch"
        )]
        username: Option<String>,
    },
}
#[derive(Subcommand)]
enum Project {
    #[command(about = "Add compatible Modrinth projects and required dependencies to a profile")]
    Add {
        #[arg(
            required = true,
            value_name = "PROJECT",
            help = "Modrinth project slug or ID"
        )]
        projects: Vec<String>,
        #[arg(long, help = "Also install optional dependencies recursively")]
        optional: bool,
        #[arg(
            long,
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        profile: Option<String>,
    },
    #[command(about = "Remove managed Modrinth projects from a profile")]
    Remove {
        #[arg(
            required = true,
            value_name = "PROJECT",
            help = "Previously added project slug or ID"
        )]
        projects: Vec<String>,
        #[arg(
            long,
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        profile: Option<String>,
    },
}
#[derive(Subcommand)]
enum Java {
    #[command(about = "Install an Adoptium Java runtime for a major version")]
    Install {
        #[arg(value_name = "MAJOR", help = "Java major version, for example 21")]
        major: u32,
    },
    #[command(about = "List indexed managed Java runtimes and their installation status")]
    List,
    #[command(about = "Remove a manual Java installation and unreferenced files")]
    Uninstall {
        #[arg(
            value_name = "MAJOR",
            help = "Major version of the manually installed runtime"
        )]
        major: u32,
    },
}
#[derive(Subcommand)]
enum Profile {
    #[command(about = "Create an isolated profile, installing its Minecraft version if needed")]
    Create {
        #[arg(
            value_name = "NAME",
            help = "Unique profile name (letters, digits, _ or -)"
        )]
        name: String,
        #[arg(
            value_name = "VERSION_ID",
            help = "Minecraft version to use (installed automatically if needed)"
        )]
        version: String,
        #[arg(
            short,
            long,
            value_name = "USERNAME",
            help = "Offline in-game username"
        )]
        username: String,
        #[arg(long, help = "Install and enable the stable Fabric loader")]
        fabric: bool,
    },
    #[command(about = "List profile names")]
    List,
    #[command(about = "Select the active profile")]
    Use {
        #[arg(value_name = "NAME", help = "Existing profile to select")]
        name: String,
    },
    #[command(about = "Show a profile's version, username, and enabled components")]
    Show {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Change a profile to another installed version",
        allow_missing_positional = true
    )]
    SetVersion {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(
            value_name = "VERSION_ID",
            help = "Already-installed Minecraft version"
        )]
        version: String,
    },
    #[command(about = "Delete a profile and clean up unreferenced shared files")]
    Delete {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(
        about = "Enable or disable the stable Fabric loader for a profile",
        allow_missing_positional = true
    )]
    Fabric {
        #[arg(
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(help = "on selects/caches a compatible stable loader; off selects vanilla")]
        action: Toggle,
    },
}
#[derive(clap::ValueEnum, Clone)]
enum Toggle {
    On,
    Off,
}
fn list_versions(
    c: &Client,
    installed: bool,
    query: Option<String>,
    release_only: bool,
    sort: VersionSort,
    limit: Option<usize>,
) -> Result<Vec<(String, String, bool)>> {
    let query = query.map(|q| q.to_lowercase());
    let matches = |id: &str| query.as_ref().is_none_or(|q| id.to_lowercase().contains(q));
    let limit = limit.unwrap_or(usize::MAX);
    if installed {
        return graph()?.transaction(|tx| {
            let mut versions = std::collections::BTreeMap::new();
            for root in tx.roots()? {
                if let Some(id) = root.key.strip_prefix("version:") {
                    if matches(id) {
                        *versions.entry(id.to_owned()).or_insert(false) |= root.manual;
                    }
                }
            }
            Ok(versions
                .into_iter()
                .take(limit)
                .map(|(id, manual)| (id, if manual { "manual" } else { "automatic" }.into(), true))
                .collect())
        });
    }
    let mut progress = InstallProgress::with_title("Fetching Minecraft versions", "")?;
    progress.resolving("Fetching version manifest", Some(MANIFEST));
    let manifest = manifest(c)?;
    progress.finish_with_message("Version manifest ready");
    let mut versions: Vec<_> = manifest
        .versions
        .into_iter()
        .filter(|v| (!release_only || v.kind == "release") && matches(&v.id))
        .collect();
    match sort {
        VersionSort::Newest => versions.sort_by(|a, b| b.release_time.cmp(&a.release_time)),
        VersionSort::Oldest => versions.sort_by(|a, b| a.release_time.cmp(&b.release_time)),
        VersionSort::Id => versions.sort_by(|a, b| a.id.cmp(&b.id)),
    }
    graph()?.transaction(|tx| {
        versions
            .into_iter()
            .take(limit)
            .map(|v| {
                let installed = tx.contains_node(&version_key(&v.id))?;
                Ok((v.id, v.kind, installed))
            })
            .collect()
    })
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let c = Client::new();
    match cli.command {
        Top::Version { command } => match command {
            Version::List {
                installed,
                query,
                all,
                sort,
                limit,
            } => {
                version_grid::print_version_grid(&list_versions(
                    &c, installed, query, !all, sort, limit,
                )?);
            }
            Version::Install { id } => {
                install(&c, &id)?;
                println!("Installed {id}")
            }
            Version::Uninstall { id } => {
                if id.is_empty()
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
                    || id.contains("..")
                {
                    bail!("invalid Minecraft version ID")
                }
                if !installed(&id)? {
                    bail!("version {id} is not installed")
                }
                graph()?.transaction(|tx| {
                    let root = format!("manual:version:{id}");
                    if !tx.roots()?.iter().any(|r| r.root == root) {
                        bail!("version {id} is not manually installed");
                    }
                    tx.remove_root(&root)?;
                    collect_orphans(tx)
                })?;
                println!("Uninstalled {id}")
            }
        },
        Top::Repair => {
            repair(&c)?;
            println!("Repair complete");
        }
        Top::Java { command } => match command {
            Java::Install { major } => {
                install_java(&c, major, true)?;
                println!("Installed Java {major}");
            }
            Java::List => {
                for (major, manual) in list_java()? {
                    println!("{major}\t{}", if manual { "manual" } else { "automatic" });
                }
            }
            Java::Uninstall { major } => {
                uninstall_java(major)?;
                println!("Uninstalled Java {major}");
            }
        },
        Top::Profile { command } => match command {
            Profile::Create {
                name,
                version,
                username,
                fabric,
            } => {
                create(&c, &name, &version, &username, fabric)?;
                println!("Created {name}")
            }
            Profile::List => {
                let active = selected_profile()?;
                for name in list_profiles()? {
                    println!(
                        "{}{}",
                        name,
                        if active.as_deref() == Some(&name) {
                            " (active)"
                        } else {
                            ""
                        }
                    );
                }
            }
            Profile::Use { name } => {
                set_active_profile(&name)?;
                println!("Active profile: {name}");
            }
            Profile::Show { name } => {
                let name = active_profile(name)?;
                println!("{}", serde_json::to_string_pretty(&load(&name)?)?);
                graph()?.transaction(|tx| {
                    let roots = tx.roots()?;
                    for project in managed_projects_on(tx.transaction, &name)? {
                        let manual = roots
                            .iter()
                            .any(|r| r.root == project_root(&name, &project.id) && r.manual);
                        println!(
                            "{}\t{}",
                            project.slug,
                            if manual { "manual" } else { "automatic" }
                        );
                    }
                    Ok(())
                })?;
            }
            Profile::SetVersion { name, version } => {
                let name = active_profile(name)?;
                let mut p = load(&name)?;
                if p.version != version {
                    clear_removed_legacy_iris(&name, &mut p)?;
                }
                {
                    let mut progress =
                        InstallProgress::with_title("Checking Minecraft version", &version)?;
                    progress.checking_installation();
                    if !installed(&version)? {
                        bail!("version {version} is not fully installed")
                    }
                    progress.finish_check();
                }
                if p.version != version && !managed_projects(&name)?.is_empty() {
                    bail!(
                        "remove managed projects before changing Minecraft versions, then add compatible releases again"
                    )
                }
                if p.fabric {
                    let mut candidate = ProfileData {
                        version: version.clone(),
                        ..p.clone()
                    };
                    enable_fabric(&c, &mut candidate)?;
                }
                p.version = version;
                save(&name, &p)?;
                set_profile_roots(&name, &p)?;
            }
            Profile::Delete { name } => {
                let name = active_profile(name)?;
                graph()?.transaction(|tx| {
                    let profile_prefix = format!("profile:{name}:");
                    let project_prefix = format!("project:{name}:");
                    for root in tx.roots()? {
                        if root.root.starts_with(&profile_prefix)
                            || root.root.starts_with(&project_prefix)
                        {
                            tx.remove_root(&root.root)?;
                        }
                    }
                    collect_orphans(tx)
                })?;
                match fs::remove_dir_all(profile_path(&name)?) {
                    Ok(()) => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
                delete_profile_config(&name)?;
            }
            Profile::Fabric { name, action } => {
                let name = active_profile(name)?;
                let mut p = load(&name)?;
                match action {
                    Toggle::On => enable_fabric(&c, &mut p)?,
                    Toggle::Off => {
                        clear_removed_legacy_iris(&name, &mut p)?;
                        if managed_projects(&name)?.iter().any(|p| p.category == "mod") {
                            bail!("remove managed mods before disabling Fabric")
                        }
                        p.fabric = false;
                    }
                }
                save(&name, &p)?;
                set_profile_roots(&name, &p)?;
            }
        },
        Top::Project { command } => match command {
            Project::Add {
                projects,
                optional,
                profile,
            } => {
                let name = active_profile(profile)?;
                for project in projects {
                    add_project(&c, &name, &project, optional)?;
                }
            }
            Project::Remove { projects, profile } => {
                let name = active_profile(profile)?;
                for project in projects {
                    remove_project(&name, &project)?;
                }
            }
        },
        Top::Launch { name, username } => {
            let name = active_profile(name)?;
            std::process::exit(do_launch(&name, username.as_deref())?)
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
