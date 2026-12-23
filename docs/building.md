# Building from source

myXstream builds on Omarchy and on Arch Linux, on 64-bit x86. Other platforms are not supported yet.

A build from source installs as pacman packages, the same set the installer brings, so pacman can list and remove everything it installed. This guide is one flow: clone, build, install, update and uninstall. Stop after any step.

## 1. Clone

```sh
sudo pacman -S --needed git
git clone https://github.com/myxstream-dev/myxstream.git
cd myxstream
```

The `main` branch is the latest release. Each release also has a tag named after its version.

## 2. Build

Install what the build needs:

```sh
sudo pacman -S --needed base-devel rustup clang hidapi libjpeg-turbo libpipewire libxkbcommon pipewire pipewire-audio pkgconf qt6-declarative quickshell systemd ttf-jetbrains-mono-nerd webkit2gtk-4.1 wireplumber
```

Build the packages in the checkout, as an ordinary user, not as root:

```sh
packaging/arch/build-from-checkout.sh
```

The script packages the checkout's current commit. Uncommitted changes are left out, and the script says so when there are any. It builds in a new folder, `myxstream-packages`, beside the checkout. To build in another folder, name a new or empty one after the command.

The build needs a network connection and about 4 GB of free space. The first build downloads the Rust version pinned in `rust-toolchain.toml` and every crate in `Cargo.lock`, and compiles `cargo-about`, which lists the crates' licences for the packages. The crates stay in Cargo's download cache, `~/.cargo/registry`, so a later build downloads only crates it has not seen.

The script installs nothing and never asks for a password. It ends by listing the seven packages it built and the `sudo pacman -U` command that installs them. `packaging/arch/README.md` describes each package.

When a build fails, fix the cause, delete the output folder and run the script again. It refuses to build in a folder that is not empty.

## 3. Install

Run the `sudo pacman -U` command that the script printed. It installs all seven packages, including the optional `myxstream-pi`. Pacman resolves their dependencies from the Arch repositories.

RTKit is optional and lets the audio processes run with realtime priority:

```sh
sudo pacman -S --needed rtkit
```

The packages start nothing by themselves. Start the services, register the bar panel and check the installation:

```sh
systemctl --user enable --now myxstream.target
myxstream bar start
myxstream doctor
```

## 4. Update

A build from source does not add the myXstream package repository, so `pacman -Syu` does not update it. In the checkout, fetch the latest release and build it:

```sh
git pull
rm -r ../myxstream-packages
packaging/arch/build-from-checkout.sh
```

Run the `sudo pacman -U` command that the script printed. A running service keeps using the old version until it restarts. Restart the deck service with `systemctl --user restart myxstream-deckd`. Restarting `myxstream-audiod` interrupts audio for a moment, so pick a quiet time. Close the app and open it again.

## 5. Uninstall

Close the app. If the bar panel was registered, remove it:

```sh
myxstream bar stop
omarchy plugin remove app.myxstream --yes
```

Then stop the services and remove the packages:

```sh
systemctl --user disable --now myxstream.target myxstream-audiod.service myxstream-deckd.service
sudo pacman -R $(pacman -Qq | grep '^myxstream')
```

Settings and data stay in `~/.config/myxstream`, `~/.local/share/myxstream` and `~/.local/state/myxstream`. Delete those folders to leave nothing behind. The checkout and the `myxstream-packages` folder can be deleted too, and `~/.cargo/registry` when no other Rust build uses it.
