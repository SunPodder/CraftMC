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
    name = "craftmc",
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
        long_about = "List the latest 10 matching Minecraft releases by default. Use QUERY, --sort, or --all to filter or order results, and --limit to show more matches. --installed lists indexed versions offline without a default limit. Installed versions are highlighted in green."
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
        long_about = "Install one Minecraft version and its shared required artifacts. Set CRAFTMC_DOWNLOAD_CONCURRENCY to a value from 1 to 128 to change the number of concurrent downloads (default: 16)."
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
    #[cfg(target_os = "windows")]
    #[command(about = "Create a Windows desktop shortcut for launching the active profile")]
    Shortcut,
    #[cfg(target_os = "linux")]
    #[command(about = "Install a Linux application menu shortcut for launching the active profile")]
    Shortcut,
    #[command(about = "Launch a profile using its offline username")]
    Launch {
        #[arg(
            long = "profile",
            value_name = "NAME",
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
    #[command(about = "Show profile settings and installed Modrinth projects")]
    Show {
        #[arg(
            long = "profile",
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(about = "Change a profile to another installed version")]
    SetVersion {
        #[arg(
            long = "profile",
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
    #[command(about = "Change the saved offline username for a profile")]
    SetUsername {
        #[arg(
            long = "profile",
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
        #[arg(value_name = "USERNAME", help = "New offline in-game username")]
        username: String,
    },
    #[command(about = "Delete a profile and clean up unreferenced shared files")]
    Delete {
        #[arg(
            long = "profile",
            value_name = "NAME",
            help = "Profile name; defaults to the active profile"
        )]
        name: Option<String>,
    },
    #[command(about = "Enable or disable the stable Fabric loader for a profile")]
    Fabric {
        #[arg(
            long = "profile",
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
) -> Result<(Vec<(String, String, bool)>, bool)> {
    let query = query.map(|q| q.to_lowercase());
    let matches = |id: &str| query.as_ref().is_none_or(|q| id.to_lowercase().contains(q));
    let limit = limit.unwrap_or(if installed { usize::MAX } else { 10 });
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
            let truncated = versions.len() > limit;
            let versions = versions
                .into_iter()
                .take(limit)
                .map(|(id, manual)| (id, if manual { "manual" } else { "automatic" }.into(), true))
                .collect();
            Ok((versions, truncated))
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
    let truncated = versions.len() > limit;
    graph()?.transaction(|tx| {
        let versions = versions
            .into_iter()
            .take(limit)
            .map(|v| {
                let installed = tx.contains_node(&version_key(&v.id))?;
                Ok((v.id, v.kind, installed))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((versions, truncated))
    })
}

#[cfg(target_os = "linux")]
fn create_linux_menu_entry(c: &Client) -> Result<()> {
    const ICON_URL: &str = "https://www.minecraft.net/etc.clientlibs/minecraftnet/clientlibs/clientlib-site/resources/favicon.ico";

    let applications = dirs::data_dir()
        .context("cannot resolve user data directory")?
        .join("applications");
    let entry = applications.join("craftmc.desktop");
    let icon = root()?.join("store/minecraft.ico");
    let executable = std::env::current_exe().context("cannot resolve craftmc executable path")?;

    let mut progress = InstallProgress::with_title("Installing CraftMC shortcut", "")?;
    progress.plan([None]);
    progress.resolving("Fetching official Minecraft icon", Some(ICON_URL));
    download_with_progress(
        c,
        ICON_URL,
        &icon,
        None,
        None,
        "Minecraft icon",
        Some(&progress),
    )?;
    progress.finish_with_message("Minecraft icon ready");

    let escaped_executable = executable
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`");
    let escaped_icon = icon
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\s");
    let contents = format!(
        "[Desktop Entry]\nType=Application\nName=CraftMC\nComment=Launch the active Minecraft profile\nExec=\"{escaped_executable}\" launch\nIcon={escaped_icon}\nTerminal=false\nCategories=Game;\n"
    );
    atomic(&entry, contents.as_bytes())?;
    println!("Created {}", entry.display());
    Ok(())
}

#[cfg(target_os = "windows")]
fn create_windows_shortcut(c: &Client) -> Result<()> {
    const ICON_URL: &str = "https://www.minecraft.net/etc.clientlibs/minecraftnet/clientlibs/clientlib-site/resources/favicon.ico";

    let desktop = dirs::desktop_dir().context("cannot resolve Windows desktop directory")?;
    let shortcut = desktop.join("Minecraft (craftmc).lnk");
    let icon = root()?.join("store/minecraft.ico");
    let executable = std::env::current_exe().context("cannot resolve craftmc executable path")?;

    let mut progress = InstallProgress::with_title("Creating Minecraft desktop shortcut", "")?;
    progress.resolving("Fetching official Minecraft icon", Some(ICON_URL));
    download_with_progress(
        c,
        ICON_URL,
        &icon,
        None,
        None,
        "Minecraft icon",
        Some(&progress),
    )?;
    progress.finish_with_message("Minecraft icon ready");

    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$shell = New-Object -ComObject WScript.Shell; $shortcut = $shell.CreateShortcut($env:CRAFTMC_SHORTCUT); $shortcut.TargetPath = $env:CRAFTMC_EXE; $shortcut.Arguments = 'launch'; $shortcut.IconLocation = $env:CRAFTMC_ICON; $shortcut.Save()",
        ])
        .env("CRAFTMC_SHORTCUT", shortcut.as_os_str())
        .env("CRAFTMC_EXE", executable.as_os_str())
        .env("CRAFTMC_ICON", icon.as_os_str())
        .status()
        .context("failed to run PowerShell to create the desktop shortcut")?;
    if !status.success() {
        bail!("PowerShell failed to create the desktop shortcut")
    }
    println!("Created {}", shortcut.display());
    Ok(())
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
                let (versions, truncated) = list_versions(&c, installed, query, !all, sort, limit)?;
                version_grid::print_version_grid(&versions);
                if truncated && !installed && limit.is_none() {
                    println!(
                        "Showing the first 10 results; use --limit COUNT to show more matches."
                    );
                }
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
                print!("{}", profile_list()?);
            }
            Profile::Use { name } => {
                set_active_profile(&name)?;
                println!("Active profile: {name}");
            }
            Profile::Show { name } => {
                let name = active_profile(name)?;
                print!("{}", profile_show(&name)?);
            }
            Profile::SetVersion { name, version } => {
                let name = active_profile(name)?;
                let mut p = load(&name)?;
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
            Profile::SetUsername { name, username } => {
                let name = active_profile(name)?;
                set_username(&name, &username)?;
                println!("Updated username for {name}");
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
        #[cfg(target_os = "windows")]
        Top::Shortcut => create_windows_shortcut(&c)?,
        #[cfg(target_os = "linux")]
        Top::Shortcut => create_linux_menu_entry(&c)?,
        Top::Launch { name, username } => {
            let name = active_profile(name)?;
            std::process::exit(do_launch(&name, username.as_deref())?)
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
