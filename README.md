<div align="center">
  <img src="assets/craftmc-hero.webp" alt="CraftMC — Minecraft profiles, simply managed. A voxel cabin sits in a forest at sunrise." width="100%">
</div>

# CraftMC

A lightweight command-line launcher for managing Minecraft Java installations and separate game profiles. Keep worlds and settings apart, switch between vanilla and Fabric, manage Modrinth projects, and launch the profile you actually want.

> craftmc uses offline usernames. It does not provide Microsoft account authentication.

## What you can do

- Create named profiles with their own saves, settings, mods, resource packs, and shaders.
- Share installed Minecraft files between profiles to avoid duplicate installs.
- Add compatible Modrinth projects and their required dependencies.
- Use stable Fabric in a profile, or keep it vanilla.
- Launch a profile with its saved username or a one-time username override.
- Repair indexed game files and managed project files.

## Install

Build the CLI from source with a recent Rust toolchain:

```sh
cargo install --path .
```

Or build a local executable:

```sh
cargo build --release
./target/release/craftmc --help
```

Minecraft files and (when needed) managed Java runtimes are downloaded on demand. You need an internet connection for first-time installs, version discovery, Fabric setup, and Modrinth project management. A suitable Java runtime already on `PATH` can be used; craftmc can install a managed Adoptium runtime if needed. No Java download is bundled with the program.

## Quick start

See available Minecraft releases, then create a profile. Creating a profile installs its version if it is not installed already.

```sh
craftmc version list
craftmc profile create survival 1.21.4 --username Sun
craftmc launch
```

The first profile becomes active. To create a Fabric profile instead:

```sh
craftmc profile create modded 1.21.4 --username Sun --fabric
craftmc profile use modded
craftmc launch
```

Use `--profile NAME` on supported profile/project/launch commands to target a profile without changing which one is active.

## Everyday commands

```sh
craftmc profile list                         # list profiles
craftmc profile show                         # show active profile details
craftmc profile use survival                 # switch active profile
craftmc profile fabric on                    # enable stable Fabric
craftmc profile fabric off                   # use vanilla
craftmc project add sodium                   # add a compatible Modrinth project
craftmc project add iris sodium --optional   # include optional dependencies too
craftmc project remove sodium                # remove a managed project
craftmc launch --username Guest              # launch with a one-time username
craftmc repair                               # scan and repair managed files
```

`project add` accepts Modrinth project slugs or IDs. Mods require Fabric when the selected project release is Fabric-only. Add project files through craftmc to keep them managed; user-owned files in the profile’s game directory are left alone by repair.

For more options, use `craftmc --help`, `craftmc help profile`, or `craftmc help project add`.

## Profiles and files

Each profile has a private game directory for saves and settings. Minecraft versions, libraries, assets, and managed Modrinth downloads are shared where possible. Deleting a profile removes its profile directory and cleans up shared files only when no remaining profile or manual install needs them. Keep backups of worlds you care about; repair cannot recover deleted user-owned files.

The game store is under `~/.craftmc`. The profile database is stored separately in the platform’s user data directory. There is no storage override or migration from an older unindexed store.

## License

craftmc is available under the [MIT License](LICENSE). Copyright © 2026 Sun Podder.
