%global debug_package %{nil}

Name:           veil
# x-release-please-start-version
Version:        0.2.0
# x-release-please-end
Release:        1%{?dist}
Summary:        Wallpaper chooser and renderer for Wayland
License:        MIT
URL:            https://github.com/washkinazy/veil
Source0:        https://github.com/washkinazy/veil/archive/refs/tags/v%{version}.tar.gz#/%{name}-%{version}.tar.gz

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
Veil is a Wayland wallpaper manager with a GTK 4 gallery and a built-in
wallpaper renderer.

%prep
%autosetup

%build
cargo build --workspace --release --locked

%check
cargo test --workspace --release --locked --offline
test "$(target/release/%{name} --version)" = "%{name} %{version}"
desktop-file-validate veil.desktop

%install
install -Dm755 target/release/%{name} %{buildroot}%{_bindir}/%{name}
install -Dm644 veil.desktop %{buildroot}%{_datadir}/applications/veil.desktop

%files
%license LICENSE
%doc README.md CHANGELOG.md
%{_bindir}/%{name}
%{_datadir}/applications/veil.desktop
