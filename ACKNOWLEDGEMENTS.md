# Acknowledgements

myXstream is its own design and its own code. It also builds on the work of
many others: the platform it runs on, the public formats it implements, the
open-source projects whose behaviour we studied, and the tools it was made
with.

Nothing listed here is copied into myXstream unless `THIRD_PARTY_NOTICES.md`
says so: that file records every third-party file the source carries and
how the dependencies are licensed. Studying a product's public behaviour or
documentation does not make any of its code, artwork, audio or private
protocol part of myXstream. Product names and trademarks belong to their
owners; compatibility is described, not endorsed, and implies no
affiliation.

## How compatibility was built

No part of myXstream was reverse engineered from proprietary software. No
closed-source program, firmware or plugin, the Elgato Stream Deck app
included, was decompiled, disassembled, unpacked or traced, and its device
traffic was never captured. Instead:

- the device protocol comes from Elgato's published HID documentation and the
  open-source device libraries listed below, checked against myXstream's own
  traffic to its own devices;
- the plugin formats come from the published Stream Deck SDK and OpenAction
  documentation, checked against the traffic of open-source plugins run
  unmodified;
- where the public source or a published build of an open-source project was
  examined, it was to understand behaviour, under that project's licence, and
  none of its code was copied.

## Made with

- [Claude Code](https://www.anthropic.com/claude-code) (Anthropic) and
  [Codex](https://openai.com/codex/) (OpenAI), which wrote and reviewed the
  code under the project's direction.
- [ElevenLabs](https://elevenlabs.io/), which generated the built-in sound
  effects (see `THIRD_PARTY_NOTICES.md`).
- AI image tools, for the artwork. Where the tools added content credentials,
  the shipped images keep them.

## The platform

- [PipeWire](https://pipewire.org/) and
  [WirePlumber](https://pipewire.pages.freedesktop.org/wireplumber/): the
  audio graph the Audio Desk builds on. Their documentation for filter
  chains, loopbacks, stream properties and node keys defines how myXstream
  routes and meters audio.
- The LV2 and LADSPA plugins the effects load at run time, installed
  separately: [LSP Plugins](https://lsp-plug.in/) (compressor and de-esser),
  [x42 plugins](https://x42-plugins.com/) by Robin Gareus (peak limiter) and
  the CMT plugin collection (filters).
- [Omarchy](https://omarchy.org/): the desktop myXstream is made for. Its
  design language, components, themes and commands shaped the look and the
  desktop integration. The theme colours are read from the user's installed
  Omarchy theme. The bundled screensaver and touch-strip artwork is drawn in
  the Tokyo Night colours and retinted for other themes.
- [Hyprland](https://hypr.land/) and its wiki (IPC, `hyprctl` and
  dispatchers), and [Quickshell](https://quickshell.org/), which hosts the bar
  plugin.
- freedesktop.org's [MPRIS](https://specifications.freedesktop.org/mpris-spec/latest/)
  specification, the
  [XDG Desktop Portal](https://flatpak.github.io/xdg-desktop-portal/) and
  [wtype](https://github.com/atx/wtype), for media control, desktop
  permissions and typed text.

## Stream Deck devices and plugins

- **Elgato**, for its public documentation:
  - the [HID protocol pages](https://docs.elgato.com/streamdeck/hid/intro/)
    and the device pixel layouts, the only source of the device geometry;
  - the [Stream Deck SDK](https://docs.elgato.com/streamdeck/sdk/) guides and
    references (manifest, plugin and settings-page WebSocket, dials, touch-strip
    layouts, resources and profiles), which define the plugin format
    myXstream hosts;
  - its open-source [SDK](https://github.com/elgatosf/streamdeck),
    [schemas](https://github.com/elgatosf/schemas) and
    [plugin samples](https://github.com/elgatosf/streamdeck-plugin-samples);
  - its help-centre guides to the Stream Deck app and Wave Link (Multi
    Actions, Pages, Soundboard, System Actions, screensavers, the touch strip
    and mixes), which were the behaviour reference for some of the built-in actions.
- **OpenAction**: the [OpenAction API](https://openactionapi.github.io/plugins/)
  documentation, its [Rust client](https://github.com/OpenActionAPI/rust)
  and [settings-page helper](https://github.com/OpenActionAPI/svelte-pi),
  which define the second plugin format myXstream hosts.
- [sdpi-components](https://github.com/GeekyEggo/sdpi-components) (Corsair
  Memory Inc. and contributors): the component set many plugin settings pages
  use. myXstream themes its class names and does not carry its code.
- Open-source Stream Deck device libraries, studied for device behaviour:
  [python-elgato-streamdeck](https://github.com/abcminiuser/python-elgato-streamdeck)
  (Dean Camera and contributors);
  [node-elgato-stream-deck](https://github.com/Julusian/node-elgato-stream-deck)
  (Julusian and contributors);
  [rust-elgato-streamdeck](https://github.com/OpenActionAPI/rust-elgato-streamdeck)
  and [streamdeck-cora-rs](https://github.com/FlowingSPDG/streamdeck-cora-rs).
- Other Stream Deck applications, studied for comparison only:
  [OpenDeck](https://github.com/nekename/OpenDeck) (plugin hosting on Linux),
  [StreamController](https://github.com/StreamController/StreamController),
  [Bitfocus Companion](https://bitfocus.io/companion) and Boatswain.
- The third-party plugins used to prove compatibility remain their authors'
  work and are run unmodified. myXstream does not distribute them.

## Audio meters and effects

- [Ardour](https://ardour.org/): its meter scale (`log_meter0dB`) is the
  display scale of every level meter, and its meter ballistics were
  consulted for peak hold and falloff.
- [x42-meters](https://x42-plugins.com/x42/x42-meters) and the JACK meters
  of Fons Adriaensen, for meter types and ballistics.
- [EBU R 128](https://tech.ebu.ch/publications/r128) and ITU-R BS.1770 for
  loudness, and the VU and peak programme meter standards.
- Meter and effect presentation in FabFilter, iZotope Ozone, Tokyo Dawn
  Records, Logic Pro, Ableton Live, Universal Audio, Rogue Amoeba and
  Kilohearts products, surveyed for conventions only.
- [cliamp](https://github.com/bjarneo/cliamp), for separating the analysis
  rate from time-based meter easing.

## The Rust ecosystem

myXstream is written in Rust and stands on its crates, among them
[iced](https://iced.rs/) (the GUI), [pipewire-rs](https://crates.io/crates/pipewire),
[hidapi](https://github.com/ruabmbua/hidapi-rs), [resvg](https://github.com/linebender/resvg),
[ebur128](https://github.com/sdroege/ebur128), [tokio](https://tokio.rs/) and
[zbus](https://github.com/z-galaxy/zbus). `Cargo.lock` names every crate and
version. The package build generates `THIRD_PARTY_CRATES.html`, which lists
each crate in a package's binaries with its licence text, and installs it at
`/usr/share/licenses/<package>/`. The file is generated, so it is not in the
source repository.

## Fonts

- [Aileron](https://dotcolon.net/font/aileron/) by Sora Sagano (dotcolon),
  CC0 1.0, bundled for the deck faces.
- The GUI draws with the desktop's own fonts.
