# Build myXstream packages for Arch Linux

One recipe builds seven x86-64 packages from the myXstream public preview
source archive. All dependencies between these packages use the exact same
package version. These packages install on stock Arch Linux. Omarchy hosts
the optional bar integration.

| Package | Contents and requirements |
| --- | --- |
| `myxstream-common` | The CLI, user target and documentation. Uses glibc and libgcc for the runtime and systemd for user-unit commands. Omarchy is optional for bar registration and desktop integration. |
| `myxstream-audio` | The audio daemon and its user unit. Requires common, PipeWire and its audio tools for routing, playback and effect hosting, and WirePlumber for device controls. The LSP, CMT and x42 effect bundles are optional. RTKit is optional for scoped realtime scheduling, and Lua is optional for checking the Omarchy volume-key include. |
| `myxstream-deck` | The deck daemon, its private helper, user unit and Stream Deck seat-access rule. Requires common for the systemd commands, hidapi for hardware, libjpeg-turbo for deck images, glib2 for media and open actions, libxkbcommon and Wayland for input, PipeWire and its audio tools for deck sounds, and the system CA certificates for HTTPS. Fontconfig, Node.js 20 or later, wl-clipboard, wtype, GTK 3, uwsm, Hyprland and Omarchy enable system-font lookup, JavaScript plugins, paste, typing, desktop launch, app placement, context detection and desktop actions respectively. |
| `myxstream-gui` | Audio Desk, Control Desk, the launcher and the on-demand virtual deck. Requires common for user-unit commands, JetBrains Mono Nerd Font for the interface, Wayland and libxkbcommon for display and input, and the Vulkan loader for graphics. Hyprland and Omarchy integrations, xdg-utils for help links, and the EGL and X11 fallback libraries are optional. |
| `myxstream-pi` | The Property Inspector helper and its window-rule example. Requires the GUI and WebKitGTK 4.1 with WebKit 2.40 or later. The helper also links GTK 3, GLib, GdkPixbuf, Cairo and libsoup 3 directly. |
| `myxstream-bar` | The bar plugin files. Requires common for CLI integration, Qt Quick and Quickshell. Omarchy provides bar registration and desktop integration. |
| `myxstream` | The umbrella package for audio, deck, GUI and bar. The Property Inspector is optional. |

The packages install service files under `/usr/lib/systemd/user/` and the
seat-access rule under `/usr/lib/udev/rules.d/`. They leave activation and bar
registration to the user. They do not start, enable or restart units, install
RTKit, or change PipeWire, polkit, Hyprland or Omarchy configuration. The window
rules are examples under `/usr/share/myxstream/omarchy/apps/`.

## Build from the published source

From a git checkout, run `packaging/arch/build-from-checkout.sh` to build
the packages from the current commit. It leaves the packages in
`myxstream-packages` beside the checkout by default and prints the pacman
command to install them. Pass an output folder as the argument to use a
different location. The recipe's Cargo folder starts from the crates in the
user's Cargo download cache, and the crates the build downloads are added
back to that cache, so a rebuild downloads only crates it has not seen.

Use an unprivileged account with Arch's `base-devel` tools and the recipe's
`makedepends` available. Rustup honours the toolchain pin in
`rust-toolchain.toml`. Arch's `rust` package uses the compiler version it
ships, which must be at least Rust 1.98.

Use a source archive named `myxstream-0.9.10.tar.gz` with the single top-level
directory `myxstream-0.9.10`. In a separate build directory, place the archive
beside a copy of `PKGBUILD` from this directory. Set `_archive_location` to the
archive filename, or to its public URL for a release recipe. Verify its SHA-256
digest and put the digest in `sha256sums` in the build copy. Run
`makepkg --check --nosign` to build and `makepkg --printsrcinfo > .SRCINFO` to
generate package metadata. The smoke check verifies that the six programs were
built and confirms the expected CLI version.

Each package includes the generated Rust crate notices beside its licence.
The recipe builds a pinned `cargo-about` for this in its prepare step, which
needs network access, and checks the notices against Cargo's release build
graph. The distribution's older `cargo-about` can silently omit crates.

`namcap` checks the recipe and packages. Keep the font, CA certificates,
desktop integrations, Quickshell and the runtime commands named in the table.
Those resources are loaded or called by name, so an ELF dependency scan
cannot account for them. The graphics and display fallback libraries are
loaded at runtime. The umbrella package declares the component set and
version even though it contains no executable. The bar imports `qs.Ui` and
`qs.Commons` from the Omarchy shell. The split recipe covers runtime
dependencies in the build environment and declares each component's
requirements for installation. The bar and umbrella share the binary
components' x86-64 architecture and version.

## Signed repository and installer

The signed repository also includes `myxstream-keyring`. Its separate recipe
uses the release's public certificates and trusted and revoked fingerprint
lists. The package applies those lists to an initialised pacman keyring and
receives signing-key updates through pacman. The installer requests it
alongside `myxstream`.

Build distribution packages in a clean Arch `devtools` chroot. Compare each
package's `.BUILDINFO` with the chroot inventory and record the package file
names and their SHA-256 digests in `CLEAN-BUILD.sha256`. Use host builds for
local testing.

The `myxstream` repository contains the package archives, their detached
signatures, `myxstream.db`, `myxstream.files`, signatures for both databases
and the armoured public key `myxstream.gpg`. Verify the signatures before
publishing the files as assets of the GitHub release on the source tag.

The installer sets `SigLevel = PackageRequired DatabaseNever` for the
repository. Pacman requires a valid package signature from a trusted key.
The database signature is for packagers to verify: pacman would
also check it in queries run without root, which fail where the pacman
keyring is readable by root only.

The published source tree includes the installer template at
`packaging/install.sh`. At release, stamp it with the repository's
latest-download address, the public key and its fingerprint. Serve the stamped
copy at `https://myxstream.app/install.sh`. The installer previews the
package transaction and offers RTKit, user service activation and bar
registration.
