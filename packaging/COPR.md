# Releases and COPR

Release Please updates `VERSION`, Cargo metadata, the release manifest, and
`packaging/deskpaper.spec`. Merging the generated release PR creates a `vX.Y.Z`
tag. Automatic COPR builds and manual rebuilds require the repository variable
`COPR_PUBLISH_ENABLED` to be set to `true`.

Release Please uses `RELEASE_PLEASE_TOKEN`. When COPR publishing is enabled, the
`COPR_CONFIG` Actions secret must contain credentials for an account with
permission to build in `washkinazy/vShell`. The workflow checks that the tag
points to a commit on `main` and that the package version matches the tag. It
submits the checked-out commit hash to COPR for an rpkg build with network access
to fetch locked crates.

Cargo, code, and packaging changes run the Fedora build matrix, including RPM
build and package tests. Generated version-only PRs still validate release
metadata. Markdown-only changes use the fast check and skip release automation.

With COPR publishing enabled, run **Actions → Build COPR release** from `main`
and enter an existing release tag that contains the package spec. Check COPR
for build completion and published artifacts.
