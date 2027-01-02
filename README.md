# Deskpaper

Deskpaper is a Wayland wallpaper manager that follows your GTK 4 theme.

## Wallpaper gallery

Run `deskpaper` or open **Deskpaper** from the application launcher. Launching it
again asks the compositor to bring the existing gallery window forward. Choose
a wallpaper folder to browse its PNG and JPEG images.

Search by filename, sort by name or modification date, and use **Refresh** to
rescan after adding or replacing images. Check **Sub-folders** to include
wallpapers from immediate subfolders in the gallery. Select a thumbnail or use
**Random** to choose an image from the current search results. The gallery
highlights your selection and shows its filename in the footer.

Choose **Default** in **Display** to edit the wallpaper shared by displays
without their own settings. Choose a display to give it a separate image,
scaling mode, and background color. **Use Default** clears that display's
override. Deskpaper remembers overrides by display connector, such as `DP-1`,
including when the display is disconnected. If the compositor reports the
display under a new connector name, it uses Default until you set an override
for that name.

Use **Scaling** to choose how Deskpaper lays out the image.

- **Crop** fills the display and trims the outer edges as needed. This is the default.
- **Fit** preserves the full image and its aspect ratio.
- **Center** keeps the image at its original pixel size and clips any overflow.

Use **Background…** to choose the color for uncovered areas and transparent
pixels. Enter a `#RRGGBB` value or adjust the color sliders. You can switch
displays and browse other folders while making changes. **Apply** saves all
pending changes together. Closing the gallery discards changes you haven't
applied.

Deskpaper saves wallpaper paths, scaling, and background colors in
`${XDG_CONFIG_HOME:-$HOME/.config}/deskpaper/config.toml` after a successful apply.
The file requires `version = 1` at the top level. A wallpaper path without
appearance settings uses Crop and black. If a file is unversioned, uses another
version, or has invalid settings, the gallery shows an error and disables
Apply. Run Deskpaper from a terminal to see the path and the specific error.
Fix the file or move it aside, then reopen the gallery.

`deskpaper restore` loads the saved selection and runs the renderer in the
foreground. If Deskpaper is already rendering, it reloads the configuration.

## Restore wallpaper at login

Use one wallpaper renderer per session. Disable the wallpaper component of
your desktop shell or stop starting another renderer such as `hyprpaper` when
switching to Deskpaper.

These examples use `deskpaper` from the session's `PATH`. If your session does
not include the install directory, use the full executable path. The default
local install is `$HOME/.local/bin/deskpaper`. The Fedora RPM uses
`/usr/bin/deskpaper`.

**Niri**

Add a startup entry to your Niri configuration.

```kdl
spawn-at-startup "deskpaper" "restore"
```

**Umbriel 1.1**

Add `"deskpaper restore"` to the existing `autostart` list under `[general]`
in `~/.config/umbriel/config.toml` or the file that defines your startup commands.

```toml
[general]
autostart = ["deskpaper restore"]
```

If Umbriel leaves the existing gallery in the background when you relaunch it,
`focus_on_activate = true` under `[general]` lets applications request focus.
This setting applies to the whole session. [Umbriel 1.1 configuration][umbriel-config]

**Hyprland 0.57 (Lua)**

Add `hl.exec_cmd("deskpaper restore")` to your `hyprland.start` handler in
`~/.config/hypr/hyprland.lua`, or add a handler if you don't already have one.

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("deskpaper restore")
end)
```

## Troubleshooting

**The wallpaper folder picker does not open.** The gallery needs XDG Desktop
Portal and a FileChooser backend running on the graphical session's D-Bus.
On Fedora, `xdg-desktop-portal-gtk` supplies a FileChooser for either compositor.
Hyprland's portal configuration falls back to GTK for the file chooser. Umbriel's
packaged portal configuration prefers Luciole when installed, with GTK as a
fallback. If you use a custom portal configuration, select a FileChooser backend
you have installed. [Hyprland portal setup][hyprland-portal]

**The wallpaper does not appear.** Run `deskpaper restore` from a terminal in
your Wayland session to see renderer errors. Check that the compositor supports
layer shell and the saved PNG or JPEG is still readable. If an image has moved,
reopen the gallery and apply its new location. If a display-specific image
cannot be read, Deskpaper tries the default wallpaper for that display. If the
gallery reports an unsupported renderer request after an upgrade, restart the
Deskpaper renderer and reopen the gallery.

[umbriel-config]: https://github.com/noctalia-dev/umbriel/blob/v1.1.0/docs/user/configuration.md
[hyprland-portal]: https://wiki.hypr.land/hypr-ecosystem/user/xdg-desktop-portal-hyprland/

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
compositor with layer-shell support.

## Local installation

`just install` builds the release in Podman and installs the executable, desktop
entry, and launcher icon on the host.

```sh
just install
```

Run `just uninstall` to remove the installed executable, desktop entry, and icon.

## Fedora RPM

```sh
sudo dnf copr enable washkinazy/wayland-utils
sudo dnf install deskpaper
```

See [release and COPR setup](packaging/COPR.md).
