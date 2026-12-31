set positional-arguments

build_dir := if env("GITHUB_ACTIONS", "") == "true" { "target" } else { "target/podman/build" }

build: (_cargo "build" "--release" "--locked")

install: build
    install -Dm755 "{{build_dir}}/release/veil" "$HOME/.local/bin/veil"
    install -Dm644 veil.desktop "${XDG_DATA_HOME:-$HOME/.local/share}/applications/veil.desktop"

uninstall:
    rm -f -- "$HOME/.local/bin/veil" "${XDG_DATA_HOME:-$HOME/.local/share}/applications/veil.desktop"

check: (_cargo "check" "--all-targets" "--locked")

test: (_cargo "test" "--locked")

run: (_cargo "build" "--locked")
    "./{{build_dir}}/debug/veil"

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
    image=$(podman build --layers --quiet --tag localhost/veil-dev:fedora45 .)
    exec podman run --rm --userns=keep-id \
        --volume "$PWD:/workspace:ro,z" \
        --volume "$cache_dir/cargo:/cargo:rw,z" \
        --volume "$cache_dir/build:/build:rw,z" \
        --workdir /workspace \
        --env CARGO_HOME=/cargo \
        --env CARGO_TARGET_DIR=/build \
        "$image" cargo "$@"
