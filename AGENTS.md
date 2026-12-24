# Agent guidance

## Project shape

`icraftmc` is a Rust CLI launcher. The current implementation is in `src/main.rs`; package dependencies and test commands are in `Cargo.toml`. Read `docs/ARCHITECTURE.md` before changing storage, installation, profiles, or launch behavior.

## Command changes

- Every new or changed command and argument must have a useful Clap `about`/`help` entry, meaningful value names, and updated examples or architecture docs when behavior changes.
- Keep generated help colored; preserve `icraftmc help` and nested `icraftmc help <COMMAND>` behavior.
- Commands must preserve the shared-store/profile-isolation boundary. Do not add a bare-version launch path.
- Do not add online account authentication or bundle/download Java unless explicitly requested.

## Implementation and verification

- Keep downloads hash/size checked where metadata supplies them; write verified results atomically.
- Use the progress widget for every download path, showing activity while waiting for network responses as well as during transfers.
- Use the project test-only HTTP fixture seam for network behavior; never make tests depend on live Mojang, Fabric, Modrinth, or Java installations.
- After the final edit, run `cargo fmt --check`, `cargo check`, and the narrow relevant tests (`cargo test` for current unit/fixture tests).
- Update `docs/ARCHITECTURE.md` when storage layout, module responsibilities, external APIs, or profile/launch flows change.
- Do not create duplicate plan documents or session/work-log docs.
