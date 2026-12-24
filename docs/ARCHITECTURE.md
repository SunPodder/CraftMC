# Architecture

## Purpose and boundaries

`icraftmc` is an offline-username Minecraft Java launcher. It searches Mojang's official version manifest, installs version files to a shared store, manages named profiles with private game directories, and launches a selected profile using system Java. It does not implement Microsoft authentication or install Java.

The current Rust implementation and CLI definitions live in `src/main.rs`. Clap derives the command tree and user-facing help from `Cli`, `Top`, `Versions`, and `Profile`. Keep command descriptions and argument help in sync with behavior; the root parser forces colored help output, including when help is piped.

## Storage model

The root is resolved from the current user's home directory as `~/.icraftmc` (no CLI override).

```text
~/.icraftmc/
├── store/
│   ├── version_manifest_v2.json
│   ├── versions/<version-id>/<version-id>.{json,jar}
│   ├── libraries/<Maven-relative-path>
│   ├── assets/indexes/<index-id>.json
│   ├── assets/objects/<first-two-hash-chars>/<sha1>
│   └── fabric/<minecraft-version>.json
└── profiles/<profile-name>/
    ├── profile.json
    ├── game/
    │   ├── saves/
    │   ├── config/
    │   ├── mods/
    │   ├── resourcepacks/
    │   └── shaderpacks/
    └── natives/ (recreated for launch)
```

Minecraft versions, libraries, assets, and cached Fabric loader metadata are shared. Launch uses the version metadata's asset index ID and shared asset root. For older indexes requiring virtual assets or resources mapping, launch reconstructs verified files from shared objects into `store/assets/virtual/<index-id>/` or the profile's `game/resources/`, respectively; existing installs are repaired on launch without downloading again. A profile owns only its configuration and game directory. In particular, saves/mods/resource packs/shaders never move into the shared store. Profile deletion must not remove shared data or any other profile.

## Main flows

1. `list [QUERY] [--release-only] [--sort newest|oldest|id] [--limit COUNT]` refreshes the v2 manifest, falling back to a parseable cache on refresh failure; matching is case-insensitive. Results sort by release timestamp (newest first by default), oldest timestamp first, or version ID ascending, then apply the result limit. `install <VERSION_ID>` resolves the manifest, version metadata, and asset index before creating one deduplicated install-wide plan for libraries, natives, assets, and the client; the index is metadata, not part of the artifact denominator. `src/main.rs` executes the plan with up to 16 blocking workers by default. Set `ICRAFTMC_DOWNLOAD_CONCURRENCY` to an integer from 1 to 128 to override the limit; invalid values stop installation with an error. Discovery remains serial. On a download failure no further work is scheduled, in-flight work finishes, and installation fails. Each unique destination counts once, including assets shared by multiple logical names; downloads are size/hash checked when available and atomically renamed after verification. `src/progress.rs` owns the thread-safe terminal panel and aggregate statistics, including active connections, network transfer rate, ETA when known, and verified-cache reuse. Its current file and server indicate the most recently started artifact, while Last identifies the most recently verified or cached artifact. Unknown sizes keep the run's progress file-based; cached bytes never count as network traffic. Final installation verification precedes success. Shared game files remain separate from profile data.
2. `profile create` requires a fully installed version. It creates the five user-facing game subdirectories and stores the version, offline username, Fabric/Iris flags, and managed Iris filename in `profile.json`. `set-version` requires an installed version and rejects incompatible enabled components. Profiles are addressed by validated names.
3. Fabric resolves the latest stable compatible loader through Fabric Meta and caches its profile plus libraries in the shared store. Iris resolves a stable compatible Fabric mod from Modrinth and puts only the launcher-managed JAR in that profile's `game/mods/`. Iris implies Fabric; Fabric cannot be disabled while Iris is enabled. Unrelated mod files must remain untouched.
4. `launch <PROFILE> [--username USERNAME]` requires an existing profile and its installed base version. It uses the profile's offline username unless `--username` supplies an override for that launch; neither choice changes the saved profile. It resolves `java` from `PATH`, builds JVM/game args using version metadata, substitutes offline identity and profile-local paths, and resolves every classpath placeholder to the shared client JAR and libraries, including Fabric libraries when enabled. Game argument rules are evaluated against the current platform and disabled optional features, so demo, custom-resolution, and quick-play options are omitted unless supported by the launcher. It sets the profile game directory as the working directory, then executes Java directly (no shell). Fabric changes the selected launch profile; Iris loads from the profile-local mods directory. The returned process status becomes the CLI status.

## External services

- Mojang metadata: `https://piston-meta.mojang.com/mc/game/version_manifest_v2.json` and per-version URLs from that manifest.
- Minecraft assets: `https://resources.download.minecraft.net/<hash-prefix>/<sha1>`.
- Fabric metadata: `https://meta.fabricmc.net` (including Maven artifacts when the loader profile uses Maven coordinates).
- Iris releases: Modrinth's project version API for Iris filtered by Minecraft version and Fabric loader.

The `Client::test` constructor is test-only. It rewrites metadata and asset service hosts to a local fixture; it is not a user-facing base URL setting. Tests should use temporary HOME directories and local fixture servers instead of live services.

## CLI and verification

Run `icraftmc --help` or `icraftmc help`; nested forms such as `icraftmc help profile iris` show command-specific usage. `versions` lists installed versions; `list`, `install`, and `uninstall` are top-level commands. `list` accepts `--sort newest|oldest|id` and `--limit COUNT`. Add help text to each new Clap command/argument and keep this document current when command semantics or storage responsibilities change.

From the repository root:

```sh
cargo fmt --check
cargo check
cargo test
```

Tests should stay deterministic and cover actual consumer-visible behavior (manifest fallback/filtering, integrity checks, profile isolation, toggle compatibility, and launch arguments) without requiring network access or a real Java runtime.
