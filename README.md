# Deskpaper

Deskpaper is a Wayland wallpaper manager with a GTK 4 gallery and a built-in
wallpaper renderer.

## Wallpaper gallery

Run `deskpaper` or open **Deskpaper** from the application launcher. Choose a wallpaper
folder and scroll through its PNG and JPEG images. The gallery remembers that
folder. The gallery follows the session’s GTK 4 settings, including the
desktop settings portal on Wayland and your GTK 4 files under
`${XDG_CONFIG_HOME:-$HOME/.config}/gtk-4.0`.

Search by filename, sort by name or modification date, and use **Refresh** to
rescan after adding or replacing images. Check **Sub-folders** to include
wallpapers from immediate subfolders in the gallery. Select a thumbnail or use
**Random** to choose an image from the current search results. The gallery
highlights your selection and shows its filename in the footer.

Choose **Default** in **Display** to edit the wallpaper shared by displays
without their own settings. Choose a display to give it a separate image,
scaling mode, and background color. **Use Default** clears that display's
override. Deskpaper remembers overrides by display connector, such as `DP-1`,
including when the display is disconnected.

Use **Scaling** to choose how Deskpaper lays out the image.

- **Crop** fills the display and trims the outer edges as needed. This is the default.
- **Fit** preserves the full image and its aspect ratio.
- **Center** keeps the image at its original pixel size and clips any overflow.

Use **Background…** to choose the color for uncovered areas and transparent
pixels. Enter a `#RRGGBB` value or adjust the color sliders. You can switch
displays and browse other folders while making changes. **Apply** saves all
pending changes together. Closing the gallery discards changes you haven't
applied.

Deskpaper saves the wallpaper, scaling, and background color in
`${XDG_CONFIG_HOME:-$HOME/.config}/deskpaper/config.toml` after a successful apply.
Existing configurations with just a wallpaper path use Crop and black.
The gallery stores its folder and **Sub-folders** setting in `gallery.toml` in
the same directory. If no folder is saved, the gallery opens the current
wallpaper's folder when available.

`deskpaper restore` loads the saved selection and runs the renderer in the
foreground. If Deskpaper is already rendering, it reloads the configuration.

## Local development with Podman

Install Just and Podman on the host. The Fedora 45 development image supplies
Rust and the GTK 4, Wayland, and xkbcommon development libraries.

```sh
just check
just test
just run
```

The recipes reuse the image layers and keep Cargo downloads and build outputs
in `target/podman/`. `just run` builds a debug executable in Podman and runs
it in your desktop session. Run the executable on Fedora 45 or a host with
compatible GTK 4, Wayland, and xkbcommon runtime libraries. Deskpaper also needs a
compositor with layer-shell support and an XDG Desktop Portal file chooser for
selecting folders.

## Local installation

`just install` builds the release in Podman and installs the executable, desktop
entry, and launcher icon on the host.

```sh
just install
```

To restore the saved wallpaper at login, add this line to your Niri config
when switching to Deskpaper as your wallpaper renderer.

```kdl
spawn-at-startup "~/.local/bin/deskpaper" "restore"
```

Run `just uninstall` to remove the installed executable, desktop entry, and icon.

## Fedora RPM

```sh
sudo dnf copr enable washkinazy/wayland-utils
sudo dnf install deskpaper
```

The RPM installs `/usr/bin/deskpaper`. Update a session command that points directly
to a local build before switching it to the packaged executable.

See [release and COPR setup](packaging/COPR.md).
