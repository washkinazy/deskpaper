%global debug_package %{nil}

Name:           deskpaper
# x-release-please-start-version
Version:        0.6.4
# x-release-please-end
Release:        1%{?dist}
Summary:        Wallpaper chooser and renderer for Wayland
License:        MIT
URL:            https://github.com/washkinazy/deskpaper
Source0:        https://github.com/washkinazy/deskpaper/archive/refs/tags/v%{version}.tar.gz#/%{name}-%{version}.tar.gz

BuildRequires:  rust >= 1.89
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel
BuildRequires:  wayland-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  desktop-file-utils
Requires:       xdg-desktop-portal

%description
Deskpaper is a Wayland wallpaper manager with a GTK 4 gallery and a built-in
wallpaper renderer.

%prep
%autosetup

%build
cargo build --workspace --release --locked

%check
cargo test --workspace --release --locked --offline
test "$(target/release/%{name} --version)" = "%{name} %{version}"
desktop-file-validate assets/io.github.washkinazy.Deskpaper.desktop

%install
install -Dm755 target/release/%{name} %{buildroot}%{_bindir}/%{name}
install -Dm644 assets/io.github.washkinazy.Deskpaper.desktop %{buildroot}%{_datadir}/applications/io.github.washkinazy.Deskpaper.desktop
install -Dm644 assets/deskpaper.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/deskpaper.png

%files
%license LICENSE
%doc README.md CHANGELOG.md
%{_bindir}/%{name}
%{_datadir}/applications/io.github.washkinazy.Deskpaper.desktop
%{_datadir}/icons/hicolor/512x512/apps/deskpaper.png
