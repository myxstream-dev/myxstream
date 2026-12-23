# myXstream

[![myXstream: the Audio Desk mixer with a Stream Deck+ in front of it](https://myxstream.app/brand/og-image.png)](https://myxstream.app)

An Audio Mixer and Deck control application for the Omarchy desktop. Proudly developed using AI tooling including Claude Code, Codex and ElevenLabs.

- The **Audio Desk** is a PipeWire mixer. Multiple input channels allowing pinning of application and system audio to be then routed through physical and virtual output channels. Input, Mix and Output channels support a variety of effects, ducking and routing which can be saved as mixer profiles.
- The **Control Desk** drives a variety of Stream Deck devices. Actions are placed on keys, dials, pedals and touch strips, arranged in pages and saved as deck profiles. myXstream ships with a set of standard built-in actions which can be extended using compatible plugins.

Website and documentation: <https://myxstream.app>

## Status

Currently in Preview. myXstream is developed and tested on Omarchy on 64-bit x86. Other distributions and other architectures are not supported yet.

## Install

```sh
curl -fsSL https://myxstream.app/install.sh | sh
```

The installer adds the signed myXstream package repository to pacman, installs the packages, and asks before it installs RTKit, enables the user services or registers the top bar panel. The [install guide](https://myxstream.app/docs/getting-started/install/) describes every step, the options and how to remove everything again.

## Uninstall

```sh
curl -fsSL https://myxstream.app/install.sh | sh -s -- --uninstall
```

This reverses what the installer did: it removes the packages, the package repository and its signing key. Your settings stay in `~/.config/myxstream`, `~/.local/share/myxstream` and `~/.local/state/myxstream`; delete those folders yourself to leave nothing behind. The [install guide](https://myxstream.app/docs/getting-started/install/#uninstall) has the details.

## What is in this repository

| Path | Contents |
|---|---|
| `crates/` | The Rust source: the audio service, the deck service, the app, the `myxstream` command and their libraries |
| `quickshell/` | The Omarchy top bar panel |
| `packaging/arch/` | The pacman package recipe, the systemd user units and the udev rule |
| `docs/` | Build instructions and guides for the command line and plugins |

This repository holds the source of each release. The test suite and the development tooling are not published: every release is tested before it is published here.

The parts that run on a machine:

| Part | What it does |
|---|---|
| Audio service (`myxstream-audiod`) | Builds and runs the mixer in PipeWire. Audio keeps flowing when the app is closed. |
| Deck service (`myxstream-deckd`) | Talks to the decks, draws their keys and runs their actions. |
| The app (`myxstream-gui`) | One window with the Audio Desk, the Control Desk and Settings. |
| `myxstream` command | Controls both services from a terminal, a script or a coding agent. |
| Top bar panel | A widget in the Omarchy bar with faders for the selected output and every input. |

Both services run for the user account under systemd. Nothing runs as root.

## Build from source

See [docs/building.md](docs/building.md).

## Documentation

- [Command line](docs/cli.md)
- [Plugins](docs/plugins.md) and [what plugin features are supported](docs/plugin-support.md)

## Reporting a problem

Open an issue in this repository. Security reports go to the address in [SECURITY.md](SECURITY.md). [CONTRIBUTING.md](CONTRIBUTING.md) says what is and is not accepted.

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE), [NOTICE](NOTICE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). The licence does not cover the myXstream name or logo.

myXstream is an independent project. It is not affiliated with, endorsed by or supported by the maker of any device or desktop it works with. Product names belong to their owners.
