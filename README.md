# kago

Kago turns a small text file, the `Kagofile`, into a Windows setup program, and on a Mac into `.app` bundles in a disk image. Installs keep a receipt: uninstall removes exactly what was put there, a failed install undoes itself, and repair and upgrade work in place.

The setup comes in two looks, **modern** and **native** (NSIS-style), in English, Korean and Japanese.

<p>
  <img src="assets/setup-welcome.png" width="420" alt="Setup welcome page with install folder and components">
  <img src="assets/setup-page.png" width="420" alt="A setup page asking for a sync server">
</p>
<p>
  <img src="assets/setup-license.png" width="420" alt="License to accept before installing">
  <img src="assets/uninstall.png" width="420" alt="The uninstaller, with a tick to remove settings and data too">
</p>

## Install

Rust 1.90 or newer:

```sh
cargo install --git https://github.com/SkuldNorniern/kago
```

## Quick start

```sh
kago init     # starter Kagofile, filled in from Cargo.toml, pyproject.toml or package.json
kago check    # errors point at line and column
kago build    # runs the build lines, writes dist/<Name>-<version>-setup-windows-x86_64.exe
```

Set your package id and `publisher` in the Kagofile before the first build. `kago status` lists installs; `kago uninstall <package-id>` removes one.

## A Kagofile

```
package dev.eira.ozone
  name Ozone
  version from cargo
  publisher Eira

license LICENSE

build cargo build --release

app ozone
  windows target/release/ozone.exe
  macos target/release/ozone
  icon windows packaging/ozone.ico

shortcut
path optional "Add ozone to PATH"

component desktop "Desktop shortcut" off
  shortcut desktop
```

It can also do components, suites (one setup per group of components), downloads pinned by sha256, prerequisites, setup pages that ask for input, JSON, registry and environment settings, services, firewall rules, drivers, file types, updates from GitHub or a feed, branding and Authenticode signing. See the [Kagofile reference](docs/kagofile.md).

## Commands

```
kago init [dir] [--id <package-id>] [--force]   starter Kagofile
kago check [--target <t>]... [--json]           validate and resolve
kago build [--target <t>] [--out <dir>] [--components a,b] [--no-sign] [--no-build]
kago inspect <setup.exe> [--plan] [--json]      what a built setup holds
kago install [--components a,b] [--location <dir>] [--set field=value]
kago uninstall <package-id> [--purge]           --purge also removes settings and data
kago verify <package-id>                        compare installed files with the receipt
kago status [--json]                            what is installed
kago update [<package-id>] [--check] [--silent]
kago version
```

A built setup runs silently with `--silent` (or `/S`); see [setup command line](docs/kagofile.md#setup-command-line).

## Not supported yet

- Linux setups, MSI, AppImage, DEB, RPM and macOS `pkg`
- building for another OS or architecture than the host
- scheduled, signed or delta updates
- Homebrew and winget manifests
