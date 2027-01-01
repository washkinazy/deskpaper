set positional-arguments

build_dir := if env("GITHUB_ACTIONS", "") == "true" { "target" } else { "target/podman/build" }

build: (_cargo "build" "--release" "--locked")

install: build
    install -Dm755 "{{build_dir}}/release/deskpaper" "$HOME/.local/bin/deskpaper"
    install -Dm644 assets/io.github.washkinazy.Deskpaper.desktop "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.washkinazy.Deskpaper.desktop"
    install -Dm644 assets/deskpaper.png "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/512x512/apps/deskpaper.png"
    just _remove_previous_entry

uninstall: _remove_previous_entry
    rm -f -- "$HOME/.local/bin/deskpaper" "${XDG_DATA_HOME:-$HOME/.local/share}/applications/io.github.washkinazy.Deskpaper.desktop"
    rm -f -- "${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/512x512/apps/deskpaper.png"

[private]
_remove_previous_entry:
    old_entry="${XDG_DATA_HOME:-$HOME/.local/share}/applications/deskpaper.desktop"; \
        if cmp -s -- assets/io.github.washkinazy.Deskpaper.desktop "$old_entry"; then rm -f -- "$old_entry"; fi

check: (_cargo "check" "--all-targets" "--locked")

test: (_cargo "test" "--locked")

run: (_cargo "build" "--locked")
    "./{{build_dir}}/debug/deskpaper"

[private]
_cargo *args:
    #!/usr/bin/env bash
    set -euo pipefail
    # GitHub Actions already runs the install check in a Fedora build container.
    if [[ "${GITHUB_ACTIONS:-}" == true ]]; then
        CARGO_TARGET_DIR="$PWD/{{build_dir}}" exec cargo "$@"
    fi
    cache_dir="$PWD/target/podman"
    mkdir -p "$cache_dir/cargo" "$cache_dir/build"
    image=$(podman build --layers --quiet --tag localhost/deskpaper-dev:fedora45 .)
    exec podman run --rm --userns=keep-id \
        --volume "$PWD:/workspace:ro,z" \
        --volume "$cache_dir/cargo:/cargo:rw,z" \
        --volume "$cache_dir/build:/build:rw,z" \
        --workdir /workspace \
        --env CARGO_HOME=/cargo \
        --env CARGO_TARGET_DIR=/build \
        "$image" cargo "$@"
