# Veil

Veil is a wallpaper manager for Wayland. It opens a chooser and renders the selected image on the desktop.

## Prototype

- `veil` opens the wallpaper chooser through XDG Desktop Portal. Choosing an image applies it and saves the configuration. If the renderer is absent, Veil starts it.
- `veil restore` reads the saved configuration and runs the renderer in the foreground without opening the chooser. If a renderer is already running, it reloads the configuration.
- The renderer uses Wayland background layer surfaces. The first version supports PNG and JPEG with center-crop scaling and one image across all outputs.
- Configuration lives at `${XDG_CONFIG_HOME:-$HOME/.config}/veil/config.toml`. Veil keeps the previous selection if the new image cannot be loaded.

## Local installation

Build and install the binary with Rust and Just.

```sh
just install
```

Open **Veil** from your application launcher or run `~/.local/bin/veil` to
choose the first image. The chooser needs a working
XDG Desktop Portal file-picker backend.

To restore the saved wallpaper at login, add the following to your Niri config
and remove the startup entry for your previous wallpaper renderer.

Run `just uninstall` to remove the installed binary and application launcher.

```kdl
spawn-at-startup "~/.local/bin/veil" "restore"
```
