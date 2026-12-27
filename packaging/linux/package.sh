#!/usr/bin/env bash
# Run from a Linux build host after the Tauri custom-protocol release build.
set -euo pipefail
cd "$(dirname "$0")/../.."
binary=${1:-target/release/voxtype-desktop}
version=$(awk '/^\[workspace.package\]/{in_package=1; next} in_package && /^version = /{gsub(/"/,"",$3); print $3; exit}' Cargo.toml)
test -n "$version"
file "$binary" | grep -q 'ELF 64-bit.*x86-64' || { echo "Expected a Linux x86-64 build" >&2; exit 1; }
out="$PWD/target/release/bundle/linux"
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stage="$work/root"
install -Dm755 "$binary" "$stage/usr/bin/voxtype-desktop"
install -Dm644 LICENSE "$stage/usr/share/licenses/voxtype/LICENSE"
install -Dm644 apps/desktop/src-tauri/icons/icon-512.png \
  "$stage/usr/share/icons/hicolor/512x512/apps/voxtype.png"
desktop="$stage/usr/share/applications/voxtype.desktop"
mkdir -p "$(dirname "$desktop")"
cat > "$desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=VoxType
Comment=Transcribe speech locally and dictate into text fields
Exec=voxtype-desktop
Icon=voxtype
Terminal=false
Categories=Utility;Accessibility;
StartupWMClass=voxtype-desktop
EOF
desktop-file-validate "$desktop"

# Build the RPM from the same staged files as the DEB. Let RPM generate ELF
# requirements including versioned glibc symbols, even when cross-packaging.
cat > "$work/voxtype.spec" <<EOF
Name: voxtype
Version: $version
Release: 1
Summary: Local desktop voice typing
License: GPL-3.0-or-later
Requires: gtk3, webkit2gtk4.1, alsa-lib, openssl-libs, ca-certificates
Requires: libayatana-appindicator3.so.1()(64bit), xdotool, xsel, xdg-utils
%description
Local speech recognition with X11 clipboard insertion and manual copying on Wayland.
%install
mkdir -p %{buildroot}
cp -a "$stage/usr" %{buildroot}/
%files
%attr(0755,root,root) /usr/bin/voxtype-desktop
/usr/share/applications/voxtype.desktop
/usr/share/icons/hicolor/512x512/apps/voxtype.png
%license /usr/share/licenses/voxtype/LICENSE
EOF
rpmbuild -bb --target x86_64 --define "_topdir $work/rpmbuild" \
  --define "_rpmdir $out" --define "_rpmfilename %{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}.rpm" \
  --define "__strip ${STRIP:-strip}" "$work/voxtype.spec"

mkdir -p "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<EOF
Package: voxtype
Version: $version
Architecture: amd64
Maintainer: VoxType maintainers <alifirozjaei@users.noreply.github.com>
Section: utils
Priority: optional
Installed-Size: $(du -sk "$stage/usr" | cut -f1)
Depends: libc6 (>= 2.34), libgcc-s1, libgtk-3-0 | libgtk-3-0t64, libwebkit2gtk-4.1-0, libasound2 | libasound2t64, libssl3 | libssl3t64, libayatana-appindicator3-1, ca-certificates, xdotool, xsel, xdg-utils
Description: Local desktop voice typing
 Dictate into text fields on X11 or copy a local transcript on Wayland.
EOF
dpkg-deb --root-owner-group --build "$stage" "$out/voxtype_${version}_amd64.deb"
cd "$out"
rpm -K "voxtype-$version-1.x86_64.rpm"
dpkg-deb --contents "voxtype_${version}_amd64.deb" > /dev/null
sha256sum "voxtype_${version}_amd64.deb" "voxtype-$version-1.x86_64.rpm" > SHA256SUMS
