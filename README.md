# Veil

Veil is a Wayland wallpaper manager with an Iced gallery and a built-in
wallpaper renderer.

## Veil 0.1.0

Run `veil` or open **Veil** from the application launcher. Choose a wallpaper
folder to see its PNG and JPEG images. The gallery remembers that folder.
Search by filename, sort by name or modification date, and use **Refresh** to
rescan after adding or replacing images. **Random** applies an image from the
current search results. Clicking a thumbnail applies it immediately and
highlights the current wallpaper.

Veil displays one center-cropped image across all outputs using Wayland
background layer surfaces. It saves the selection to
`${XDG_CONFIG_HOME:-$HOME/.config}/veil/config.toml` after loading it successfully.
The gallery stores its folder in `gallery.toml` in the same directory. If no
folder is saved, the gallery opens the current wallpaper's folder when available.

`veil restore` loads the saved selection and runs the renderer in the
foreground. If Veil is already rendering, it reloads the configuration.

## Local installation

Build and install with Rust and Just. Veil needs a Wayland session with
layer-shell support, the Wayland and xkbcommon libraries, and an XDG Desktop
Portal file chooser for selecting folders.

```sh
just install
```

To restore the saved wallpaper at login, add this line to your Niri config
when switching to Veil as your wallpaper renderer.

```kdl
spawn-at-startup "~/.local/bin/veil" "restore"
```

Run `just uninstall` to remove the installed binary and application launcher.
