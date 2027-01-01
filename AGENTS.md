# Working on Deskpaper

Deskpaper is a Rust wallpaper manager for Wayland. Target Fedora and standalone Niri
first. Read [README.md](README.md) for the agreed prototype scope and command
behavior. Use the same branch, review, and validation pattern as Vigil. Adapt
the application-specific guidance when starting the other desktop utilities.

- Keep application code here and session startup and personal preferences in
  the dotfiles repository. Preserve unrelated work.
- Use `just install` to install a local development build. End users can install
  the Fedora RPM from the COPR listed in the README.
- Do not select a license or claim compatibility with untested compositors.

## README pattern

Use [Deskpaper's README](README.md) as the example. Other repos can reference
this section and adapt the headings, commands, and requirements to their app.

- Start with one sentence that names the app's job and any platform or desktop
  integration that matters to a user. For a GTK 4 app, describe how it follows
  the user's theme. Put toolkit internals in developer documentation when needed.
- Put day-to-day usage first. Show how to open the app and explain controls and
  commands in the order users encounter them. Document saved settings, config
  paths, and startup behavior when users need that information to take action.
  Leave out routine UI state such as the last folder and where it is stored.
- Keep local development, local installation, and distro packages in separate
  sections when the project supports them. Show the host tools and commands
  needed for the local dev loop. Keep the native build dependency list in the
  Containerfile or Dockerfile for container builds. Call out host runtime
  requirements that matter when running the result.
- Show the package repository and install command in the distro section. Link
  to separate release automation guidance. Keep existing development and
  install sections intact when editing the app overview or usage. Update those
  sections when the commands or requirements they document change.

## Branch and review workflow

1. Work on a feature branch. Use `codex/` for agent-created branches unless the
   user requests another prefix. Keep fixes on the same branch.
2. Read the affected code and define scope, assumptions, and acceptance checks.
   For substantial changes headed to a PR, assign planning and implementation
   to separate agents where available.
3. Test and review the diff for correctness, security, and maintainability.
   Assign testing and final audit to separate agents where available. Address
   findings and rerun the affected checks.
4. Open a regular PR against `main` with a Conventional Commit title, a change
   summary, and validation results. Use a draft only when explicitly requested.
   Verify that required checks pass on the reviewed head. If the base advances,
   update the branch and rerun validation. Confirm the merge and sync local
   `main` before calling the PR complete.

The main ruleset requires the `CI` check. Markdown-only changes run a
lightweight gate and skip builds, tests, and Release Please. Mixed changes
retain normal validation. Owner-authored PRs and Cargo-only Dependabot PRs
can auto-merge after validation. Release Please owns version bumps.

## Architecture and implementation

- Keep image layout and configuration logic independent of Wayland and portal
  I/O. Keep the chooser and renderer in the same binary for the prototype.
- Use Wayland background layer surfaces for rendering and keep them independent
  of the picker window. Prefer compositor events to polling and verify protocol
  support on each target compositor.
- Treat paths, image metadata, configuration, and IPC as external input. Bound
  resource use, scope runtime sockets to the user session, and return contextual
  errors from renderer paths.
- Save the chosen wallpaper under
  `${XDG_CONFIG_HOME:-$HOME/.config}/deskpaper/config.toml` only after it can be loaded.
  Keep the last valid selection when a change fails or the picker is canceled.
  Keep user documentation and configuration examples aligned.
- Keep `Cargo.lock` and declare native build dependencies in the Containerfile.
  Use typed argument lists for subprocesses. Keep first-party Rust free of unsafe
  code unless an integration needs a narrowly scoped, reviewed exception with
  documented invariants.

## Validation

Run the checks appropriate to the change once the Rust project exists:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
cargo build --workspace --locked --offline
cargo doc --workspace --no-deps --locked --offline
```

- Report missing tools, unavailable dependencies, and blocked checks. Run
  `cargo audit --deny unsound --deny yanked` after dependency updates. Keep
  RustSec auditing in CI when the hosted workflow is added.
- Use fixtures to check image layout, invalid images, and configuration
  persistence. Smoke-test picker cancellation, applying a new image, restore,
  and output changes without collecting the user's paths or images.
- Use private runtime directories and an isolated compositor for integration
  checks. Switch the live wallpaper startup only after the prototype is
  validated and the user requests the migration.
