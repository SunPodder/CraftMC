# Architecture

## Purpose and boundaries

`craftmc` is an offline-username Minecraft Java launcher. It searches Mojang's official version manifest, installs version files to a shared store, manages named profiles with private game directories, and launches a selected profile using a suitable system or managed Java runtime. It does not implement Microsoft authentication.

`src/main.rs` defines and dispatches the CLI. Clap derives the command tree and user-facing help from its command types. Keep command descriptions and argument help in sync with behavior; the root parser forces colored help output, including when help is piped.

The implementation is split by responsibility:

- `database.rs` implements the SQLite dependency graph and transactions; `graph.rs` maps launcher entities and shared paths to graph nodes, manages roots, and collects orphans.
- `profiles.rs` handles profile data and active-profile selection; `storage.rs` provides root and profile paths, name validation, and atomic writes.
- `network.rs` handles HTTP, manifest retrieval, and verified downloads; `install.rs` plans and installs Minecraft artifacts.
- `fabric.rs` handles Fabric metadata and installation; `projects.rs` handles managed Modrinth projects and dependencies.
- `java.rs` resolves and manages Adoptium Java runtimes; `launch.rs` builds and runs the Java launch; `progress.rs` owns the installation progress display.
- `tests.rs` contains fixture-based tests for these flows.

## Storage model

Game files are stored under `~/.craftmc`. The SQLite database is stored separately in the platform user data directory: `$XDG_DATA_HOME/craftmc/index.sqlite` or `~/.local/share/craftmc/index.sqlite` on Linux, roaming AppData on Windows, and Application Support on macOS. There is no CLI storage override.

```text
~/.craftmc/
├── store/
│   ├── version_manifest_v2.json
│   ├── versions/<version-id>/<version-id>.{json,jar}
│   ├── libraries/<Maven-relative-path>
│   ├── assets/indexes/<index-id>.json
│   ├── assets/objects/<first-two-hash-chars>/<sha1>
│   ├── fabric/<minecraft-version>.json
│   ├── modrinth/<sha1>
│   ├── java/<major>.archive
│   └── java/<major>/ (extracted runtime)
└── profiles/<profile-name>/
    ├── game/
    │   ├── saves/
    │   ├── config/
    │   ├── mods/
    │   ├── resourcepacks/
    │   └── shaderpacks/
    └── natives/ (recreated for launch)
```

Minecraft versions, libraries, assets, and cached Fabric loader metadata are shared. Launch uses the version metadata's asset index ID and shared asset root. For older indexes requiring virtual assets or resources mapping, launch reconstructs verified files from shared objects into `store/assets/virtual/<index-id>/` or the profile's `game/resources/`, respectively. A profile owns its configuration and game directory. User-managed saves, mods, resource packs, and shaders remain private; Modrinth-managed files are stored by SHA-1 and linked into each profile on Unix. On Windows they are independent copies, verified against SHA-1 before reuse or removal; repair restores missing copies and preserves modified copies as conflicts. This is a platform limitation, not the intended storage model: Windows hardlink identity detection currently relies on stable SHA-1/size checks because the equivalent `std::os::windows::fs::MetadataExt` identity methods are unstable on the supported stable toolchain. Once Rust provides a stable file-identity API (or an approved stable Windows API dependency is adopted), replace the content-based identity check with volume/file identity comparison and restore hardlink-based managed files on Windows.

The SQLite database retains profile configuration, active selection, managed project selections, and source URLs and available integrity metadata for downloaded artifacts independently of the game directory. Profile records require explicit version, username, and Fabric values; missing fields are rejected rather than defaulted. Deleting the game directory destroys saves and other user-managed files, not the database. `repair` scans the indexed installations and restores missing or damaged shared artifacts and managed profile files from these records. It cannot restore deleted saves or other user-managed files.

A SQLite current-state index is the source of truth for installed shared files, dependency relationships, and named roots, including whether roots were installed manually or automatically. Listings, ordinary already-installed detection, and cache reuse use the index rather than checking the filesystem or hashing existing files; they do not automatically repair missing or modified cached files. New downloads are still verified. `repair` explicitly checks file integrity using recorded hashes and sizes and downloads replacements atomically; artifacts without a recorded hash are downloaded again to establish one. Dependencies are directed; cleanup follows reachability from all remaining roots, so shared files and dependencies used by another version, project, or profile are retained, including when dependency graphs contain cycles. Unreachable automatic dependencies and their unreferenced shared files can be removed. Profile-local files are not shared index paths: cleanup must preserve other profiles and unrelated or modified user files. Installed-version and managed-project listings identify manual and automatic installations.

There is no migration from older installations or reconstruction of the index from existing cached files. An existing store without the index is not automatically imported; files already on disk alone do not establish indexed installed state.

## Main flows

`profile list` shows each profile's Minecraft version and loader (Fabric or Vanilla), and marks the active profile. `profile show [--profile NAME]` displays the selected profile's version, username, and Fabric setting. It marks the shown profile when active, or names the active profile when showing another. Installed Modrinth assets are shown with manual or automatic status in a hierarchy based on persisted project dependency relationships; shared dependencies and cycles are marked. Iris appears among the assets when managed as a Modrinth project.

1. `version list [QUERY] [--all] [--sort newest|oldest|id] [--limit COUNT]` refreshes the v2 manifest, falling back to a parseable cache on refresh failure; matching is case-insensitive. It lists up to 10 releases by default; `--limit COUNT` can show more matches and `--all` includes snapshots and other version types. Results sort by release timestamp (newest first by default), oldest timestamp first, or version ID ascending, then apply the result limit and appear in a compact grid. `version install <VERSION_ID>` resolves the manifest, version metadata, and asset index before creating one deduplicated install-wide plan for libraries, natives, assets, and the client; the index is metadata, not part of the artifact denominator. `src/install.rs` executes the plan with up to 16 blocking workers by default. Set `CRAFTMC_DOWNLOAD_CONCURRENCY` to an integer from 1 to 128 to override the limit; invalid values stop installation with an error. Discovery remains serial. On a download failure no further work is scheduled, in-flight work finishes, and installation fails. Each unique destination counts once, including assets shared by multiple logical names; downloads are size/hash checked when available and atomically renamed after verification. `src/progress.rs` owns the thread-safe terminal panel and aggregate statistics, including active connections, network transfer rate, ETA when known, and indexed artifact reuse. Its current file and server indicate the most recently started artifact, while Last identifies the most recently downloaded or indexed artifact. Unknown sizes keep the run's progress file-based; indexed bytes never count as network traffic. Shared game files remain separate from profile data.
2. `profile create <NAME> <VERSION_ID> --username <USERNAME> [--fabric]` (`-u` is shorthand for `--username`) reuses an indexed installed version or automatically downloads and installs it using the normal verified installation flow. With `--fabric`, it also installs and enables the compatible stable Fabric loader before creating the profile. It creates the five user-facing game subdirectories. Automatically installed versions are retained by their profile dependencies rather than a manual install root. The first created profile becomes active automatically. `profile use <NAME>` selects an existing active profile; `profile show`, `profile set-version`, `profile set-username`, `profile delete`, `profile fabric`, project commands, and `launch` accept `--profile NAME` and use the active profile when it is omitted. `profile set-username <USERNAME>` changes the saved offline username without changing other profile settings. Deleting the active profile clears the selection. `profile set-version` requires an indexed installed version. Managed projects must be removed before changing versions.
3. Fabric resolves the latest stable compatible loader through Fabric Meta and caches its profile plus libraries in the shared store. `project add <PROJECT>... [--profile NAME]` resolves Modrinth project slugs or IDs for the specified profile, or the active profile when `--profile` is omitted, selects a stable release compatible with its Minecraft version (and Fabric for mods), verifies its SHA-1 and available size, and places a managed hard link to the shared store in `mods`, `resourcepacks`, or `shaderpacks`. Required Modrinth mod dependencies are resolved recursively, including pinned versions, and installed into the same profile. `project add --optional <PROJECT>...` also resolves optional dependencies recursively; they are excluded by default. Already installed dependencies are reused when compatible. Fabric must already be enabled for mods. Datapacks are world-specific and are not supported. `project remove <PROJECT>... [--profile NAME]` removes managed roots and their unneeded automatic dependencies from the specified or active profile; modified or unrelated files are protected. Shared files are removed only when no indexed root still needs them. SQLite records each profile's managed projects as well as shared dependencies and roots. Fabric cannot be disabled while managed mods remain. Fabric and Modrinth show the install progress widget while resolving metadata, waiting for responses, and downloading artifacts on interactive terminals.
4. `launch [--profile NAME] [--username USERNAME]` requires an existing profile and its installed base version. It uses the active profile when omitted, and the profile's offline username unless `--username` supplies an override for that launch; neither choice changes the saved profile. It prefers `java` from `PATH` when its major version meets the version metadata's requirement; otherwise it uses an indexed managed runtime or automatically installs an Adoptium JRE. It builds JVM/game args using version metadata, substitutes offline identity and profile-local paths, and resolves every classpath placeholder to the shared client JAR and libraries, including Fabric libraries when enabled. Game argument rules are evaluated against the current platform and disabled optional features, so demo, custom-resolution, and quick-play options are omitted unless supported by the launcher. It sets the profile game directory as the working directory, then executes Java directly (no shell). The returned process status becomes the CLI status. On Windows, `craftmc shortcut` downloads the official Minecraft site icon and creates `Minecraft (craftmc).lnk` on the user's desktop, targeting the current `craftmc.exe` with the `launch` argument; this launches the active profile.

`repair` scans all indexed installations, not just the active profile. It recreates profile game directories and missing managed project links after repairing shared artifacts. Conflicting profile files or links pointing elsewhere are preserved and reported for manual resolution. It cannot recover deleted saves or other user-managed content.

`java install <MAJOR>` explicitly installs and retains an Adoptium JRE, even when a suitable system Java is present. `java list` lists indexed managed runtimes and marks them manual or automatic; system Java is not listed. `java uninstall <MAJOR>` removes the manual root and collects the runtime only when no remaining installation needs it. Minecraft installations can retain automatically installed runtimes as dependencies. Repair restores managed runtimes as well as other indexed artifacts.

## External services

- Adoptium API: `https://api.adoptium.net` for runtime metadata and distribution downloads.

- Mojang metadata: `https://piston-meta.mojang.com/mc/game/version_manifest_v2.json` and per-version URLs from that manifest.
- Minecraft assets: `https://resources.download.minecraft.net/<hash-prefix>/<sha1>`.
- Fabric metadata: `https://meta.fabricmc.net` (including Maven artifacts when the loader profile uses Maven coordinates).
- Modrinth project and version APIs: project metadata and compatible releases for managed content.

The `Client::test` constructor is test-only. It rewrites metadata and asset service hosts to a local fixture; it is not a user-facing base URL setting. Tests should use temporary HOME directories and local fixture servers instead of live services.

## CLI and verification

Run `craftmc --help` or `craftmc help`; nested forms such as `craftmc help version list` and `craftmc help profile fabric` show command-specific usage. On Windows, `craftmc shortcut` creates a desktop shortcut. On Linux, `craftmc shortcut` installs `craftmc.desktop` under the user applications directory and downloads the Minecraft icon into the shared store; activating the entry launches the active profile without opening a terminal. These commands are target-specific and only appear in help for binaries built for their platform. For example, select a profile with `craftmc profile use survival`, enable Fabric with `craftmc profile fabric on`, then manage content with `craftmc project add iris sodium` and `craftmc project remove iris`. Use `craftmc profile fabric off` to disable Fabric. To manage a different profile without changing the active one, use `craftmc project add iris --profile creative` or `craftmc project remove iris --profile creative`.

`craftmc version list` shows up to 10 releases in a compact grid, highlighting indexed installed versions in green; `--limit COUNT` can show more matches, while `--all` also includes snapshots and other version types. `craftmc version list --installed` lists all indexed installed versions offline in ID order with their manual or automatic status; managed-project listings do the same, and the profile list marks the active profile. Both version list modes accept a case-insensitive ID query and `--limit COUNT`. Manifest-only `--all` and `--sort newest|oldest|id` cannot be combined with `--installed`. Use `craftmc version install <VERSION_ID>` to install a version and `craftmc version uninstall <VERSION_ID>` to remove its manual root; cleanup removes only dependencies and shared files that no remaining root references. Add help text to each new Clap command/argument and keep this document current when command semantics or storage responsibilities change.

From the repository root:

```sh
cargo fmt --check
cargo check
cargo test
```

Tests should stay deterministic and cover actual consumer-visible behavior (manifest fallback/filtering, integrity checks, profile isolation, toggle compatibility, and launch arguments) without requiring network access or a real Java runtime.
