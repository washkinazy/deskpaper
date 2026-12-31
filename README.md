# Veil

Veil is a Wayland wallpaper manager with a GTK 4 gallery and a built-in
wallpaper renderer.

## Wallpaper gallery

Run `veil` or open **Veil** from the application launcher. Choose a wallpaper
folder and scroll through its PNG and JPEG images. The gallery remembers that
folder. The gallery follows the session’s GTK 4 settings, including the
desktop settings portal on Wayland and your GTK 4 files under
`${XDG_CONFIG_HOME:-$HOME/.config}/gtk-4.0`.

Search by filename, sort by name or modification date, and use **Refresh** to
rescan after adding or replacing images. **Random** applies an image from the
current search results. Clicking a thumbnail applies it immediately and
highlights the current wallpaper.

Use **Scaling** to choose how Veil lays out the same image on each display.

- **Crop** fills the display and trims the outer edges as needed. This is the default.
- **Fit** preserves the full image and its aspect ratio.
- **Center** keeps the image at its original pixel size and clips any overflow.

Use **Background…** to choose the color for uncovered areas and transparent
pixels. Enter a `#RRGGBB` value or adjust the color sliders. **Apply settings**
updates the current wallpaper. Choosing a thumbnail or **Random** applies the
selected options with the new image.

Veil saves the wallpaper, scaling, and background color in
`${XDG_CONFIG_HOME:-$HOME/.config}/veil/config.toml` after a successful apply.
Existing configurations with just a wallpaper path use Crop and black.
The gallery stores its folder in `gallery.toml` in the same directory. If no
folder is saved, the gallery opens the current wallpaper's folder when available.

`veil restore` loads the saved selection and runs the renderer in the
foreground. If Veil is already rendering, it reloads the configuration.

## Local installation

Build and install with Rust and Just. Veil needs a Wayland session with
layer-shell support, GTK 4.10 or newer, the Wayland and xkbcommon libraries,
and an XDG Desktop Portal file chooser for selecting folders. On Fedora,
install the `gtk4-devel`, `wayland-devel`, and `libxkbcommon-devel` packages
before building.

```sh
just install
```

To restore the saved wallpaper at login, add this line to your Niri config
when switching to Veil as your wallpaper renderer.

```kdl
spawn-at-startup "~/.local/bin/veil" "restore"
```

Run `just uninstall` to remove the installed binary and application launcher.

## Fedora RPM

```sh
sudo dnf copr enable washkinazy/vShell
sudo dnf install veil
```

The RPM installs `/usr/bin/veil`. Update a session command that points directly
to a local build before switching it to the packaged executable.

See [release and COPR setup](packaging/COPR.md).
