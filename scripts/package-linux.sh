#!/usr/bin/env bash
# Run after package-release.py on the Linux x64 runner.
set -euo pipefail
name=Rustable-linux-x86_64
bundle="target/packages/$name"
RUSTABLE_VERSION=$(python -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')
export RUSTABLE_VERSION

desktop-file-validate packaging/linux/rustable.desktop
work=$(mktemp -d dist/.linux-XXXXXXXX)
trap 'rm -rf "$work"' EXIT

for format in deb rpm; do
  package="$work/$name.$format"
  nfpm package --config packaging/linux/nfpm.yaml --packager "$format" --target "$package"
  root="$work/$format"
  mkdir "$root"
  if [[ $format == deb ]]; then
    test "$(dpkg-deb -f "$package" Package)" = rustable
    test "$(dpkg-deb -f "$package" Version)" = "$RUSTABLE_VERSION-1"
    test "$(dpkg-deb -f "$package" Architecture)" = amd64
    dpkg-deb -x "$package" "$root"
  else
    rpm -K --nosignature "$package"
    test "$(rpm -qp --qf '%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}' "$package")" = "rustable-$RUSTABLE_VERSION-1.x86_64"
    bsdtar -xf "$package" -C "$root"
  fi
  diff -qr "$bundle" "$root/opt/rustable"
  for binary in rustable syntaqlite rustable-postgres-language-server jdbc/runtime/bin/java; do
    test -x "$root/opt/rustable/$binary"
  done
  test "$(readlink "$root/usr/bin/rustable")" = /opt/rustable/rustable
  cmp packaging/linux/rustable.desktop "$root/usr/share/applications/rustable.desktop"
  cmp assets/rustable-logo-1024.png "$root/usr/share/icons/hicolor/1024x1024/apps/rustable.png"
done
mv "$work/$name.deb" "$work/$name.rpm" dist/
