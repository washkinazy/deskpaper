set positional-arguments

build:
    cargo build --release --locked --target-dir target

install: build
    install -Dm755 target/release/veil "$HOME/.local/bin/veil"
