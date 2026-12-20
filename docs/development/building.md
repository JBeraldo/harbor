# Build and package Harbor

[Documentation home](../README.md)

## Run from source

Install [Rust and Cargo](https://rustup.rs/) using stable Rust 1.100 or later.
On macOS, install the Xcode Command Line Tools.

On Linux, Harbor requires a Wayland session. Install a C compiler, `pkg-config`,
and the development packages for FreeType, Fontconfig, Wayland, and xkbcommon.
Blur depends on compositor support. For example:

```sh
# Debian / Ubuntu
sudo apt install build-essential pkg-config libfreetype6-dev libfontconfig1-dev libwayland-dev libxkbcommon-dev

# Fedora
sudo dnf install gcc gcc-c++ pkgconf-pkg-config freetype-devel fontconfig-devel wayland-devel libxkbcommon-devel
```

```sh
git clone https://github.com/JBeraldo/harbor.git
cd harbor
cargo run --locked
```

For an optimized build, run `cargo build --release --locked`. The executable
is `target/release/harbor-gpui`; release builds strip symbols. The `fast`
profile uses the same optimizations without stripping symbols. Build it with
`cargo build --profile fast --locked`; its executable is
`target/fast/harbor-gpui`.

To create a macOS application bundle and DMG, run `./scripts/package-macos.sh`.
The bundle and versioned disk image are written to `target/`. The build is
unsigned and is not notarized.

On Linux, install [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) and
run `./scripts/package-linux.sh` to create a versioned AppImage in `target/`.
Set `LINUXDEPLOY` to its executable path if it is not on your `PATH`. The
AppImage is built for the current architecture and requires a Wayland session.
Build on an older supported Linux distribution for broader compatibility.

The **Build desktop packages** GitHub Actions workflow can also be run manually
to download macOS ARM64 and Linux x86-64 packages as workflow artifacts.

On Linux, install the desktop entry and its scalable icon for the current user:

```sh
install -Dm644 packaging/icons/harbor.svg ~/.local/share/icons/hicolor/scalable/apps/com.example.harbor.svg
install -Dm644 packaging/com.example.harbor.desktop ~/.local/share/applications/com.example.harbor.desktop
install -Dm755 target/release/harbor-gpui ~/.local/bin/harbor-gpui
```

Make sure `~/.local/bin` is on your desktop session's `PATH`.
