set positional-arguments

build:
    cargo build --release --locked --target-dir target

install: build
    install -Dm755 target/release/veil "$HOME/.local/bin/veil"
    install -Dm644 veil.desktop "${XDG_DATA_HOME:-$HOME/.local/share}/applications/veil.desktop"

uninstall:
    rm -f -- "$HOME/.local/bin/veil" "${XDG_DATA_HOME:-$HOME/.local/share}/applications/veil.desktop"
