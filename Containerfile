FROM registry.fedoraproject.org/fedora@sha256:80453254a458db9618307b3cc5148d5ecc80cc900d5f666d2a9de3590718e18e

RUN dnf -y --setopt=install_weak_deps=False install \
      cargo rust gcc pkgconf-pkg-config gtk4-devel wayland-devel libxkbcommon-devel \
    && dnf clean all
