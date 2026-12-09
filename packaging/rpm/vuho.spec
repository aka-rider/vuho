# Vuho RPM. Build with scripts/build-rpm.sh VERSION, which supplies:
#   vuho_version     (required) the git tag without its "v"; Cargo.toml stays at
#                    its 0.0.0-dev sentinel, the tag is the one version.
#   vuho_target_dir  (optional) where cargo puts its artifacts; defaults to
#                    target/ inside the build tree. build-rpm.sh points it at a
#                    cache volume so local rebuilds are incremental.
%{!?vuho_version:%{error:vuho_version is required, e.g. --define "vuho_version 1.1.0"}}
# (Defined lazily, so Name and Version, which come later, exist when it expands.
# No percent signs in comments: rpm expands macros there too.)
%{!?vuho_target_dir:%define vuho_target_dir %{_builddir}/%{name}-%{version}/target}

Name:           vuho
Version:        %{vuho_version}
Release:        1%{?dist}
Summary:        Private, on-device speech-to-text dictation

# The workspace's own licence. The binary also statically links its Rust
# dependencies (Apache-2.0, MIT, ...); the aggregate tag is a TODO.md item.
License:        MIT
URL:            https://github.com/aka-rider/vuho
Source0:        vuho-%{version}.tar.gz

# Only x86_64 has been built and run (ADR-024). aarch64 is a TODO.md item.
ExclusiveArch:  x86_64

# Build tools. `rust` and `cargo` are Fedora's own (>= the workspace's
# rust-version); system cargo does not read rust-toolchain.toml, so no rustup is
# involved.
BuildRequires:  rust
BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  gcc-c++
BuildRequires:  clang
BuildRequires:  cmake
BuildRequires:  desktop-file-utils
BuildRequires:  systemd-rpm-macros
# -sys crates that locate their library through pkg-config (checked against
# the gpui-pre 0.3.16 dependency tree in Cargo.lock):
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(openssl)
BuildRequires:  pkgconfig(fontconfig)
BuildRequires:  pkgconfig(freetype2)
# GUESS: gpui-pre-linux loads libwayland-client with dlopen (wayland-backend's
# `dlopen` feature), so the header package may be unnecessary. Kept until a
# real build shows it can go.
BuildRequires:  pkgconfig(wayland-client)
# Not listed on purpose: libxkbcommon-devel (the `xkbcommon` crate 0.8.0 depends
# only on libc, memmap2 and xkeysym) and vulkan-loader-devel (wgpu's `ash` loads
# libvulkan with dlopen). If the build disagrees, add them here.

# Loaded with dlopen at run time, so rpm's ELF scan cannot see them. Linked
# libraries (alsa, openssl, fontconfig, ...) are added automatically.
Requires:       vulkan-loader
Requires:       mesa-vulkan-drivers
Requires:       libwayland-client
# xkeyboard-config's evdev.xml maps the Sway layout name to a language. (The
# paste chord needs no helper: Vuho speaks the virtual keyboard protocol itself.)
Requires:       xkeyboard-config

%description
Vuho turns speech into text in whatever window has the focus. Press a key, speak
while an overlay shows the partial transcript, press the key again, and the
cleaned-up text is pasted at the cursor. Recognition runs locally on the CPU
(Parakeet TDT through ONNX Runtime); the model is downloaded on first run from
the Settings tab and nothing leaves the machine afterwards.

%prep
%autosetup -n %{name}-%{version}

%build
# Network is needed: `ort`'s download-binaries fetches ONNX Runtime here. A COPR
# (offline) build would need `cargo vendor` plus Fedora's onnxruntime-devel
# through ORT_LIB_LOCATION; see TODO.md.
cargo build --release --locked -p vuho-ui --target-dir %{vuho_target_dir}

%install
install -Dm755 %{vuho_target_dir}/release/vuho %{buildroot}%{_bindir}/vuho
install -Dm644 packaging/linux/vuho.desktop %{buildroot}%{_datadir}/applications/vuho.desktop
install -Dm644 packaging/linux/vuho.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/vuho.svg
install -Dm644 packaging/linux/sway.conf %{buildroot}%{_datadir}/vuho/sway.conf
install -Dm644 packaging/linux/vuho.service %{buildroot}%{_userunitdir}/vuho.service

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/vuho.desktop

# The unit is not enabled for anyone (no preset); each user opts in with
# systemctl --user enable --now vuho.service
%post
%systemd_user_post vuho.service

%preun
%systemd_user_preun vuho.service

%files
%license LICENSE
%license packaging/ATTRIBUTION.txt
%doc README.md
%{_bindir}/vuho
%{_datadir}/applications/vuho.desktop
%{_datadir}/icons/hicolor/scalable/apps/vuho.svg
%{_datadir}/vuho/
%{_userunitdir}/vuho.service

%changelog
* Wed Dec 09 2026 Iurii Krasnoshchok <github@iurii.net> - %{version}-1
- Release built from the v%{version} git tag
