# Veil

Veil is a wallpaper manager for Wayland. It opens a chooser and renders the selected image on the desktop.

## Prototype

- `veil` opens the wallpaper chooser through XDG Desktop Portal. Choosing an image applies it and saves the configuration.
- `veil restore` reads the saved configuration and runs the renderer without opening the chooser.
- The renderer uses Wayland background layer surfaces. The first version supports PNG and JPEG with center-crop scaling and one image across all outputs.
- Configuration lives at `${XDG_CONFIG_HOME:-$HOME/.config}/veil/config.toml`. Veil keeps the previous selection if the new image cannot be loaded.

## Local installation

The prototype will use `just install` to build and install `veil` to `~/.local/bin`. Once the renderer is verified, start `veil restore` from the Niri session.
