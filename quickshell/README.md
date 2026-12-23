# myXstream for the Omarchy bar

[![myXstream: the Audio Desk mixer with a Stream Deck+ in front of it](https://myxstream.app/brand/og-image.png)](https://myxstream.app)

The myXstream bar plugin (`app.myxstream`) puts day-to-day audio mixing
in the Omarchy bar. The segment shows the selected Output Channel and its
live level. The popup gives access to output selection, levels and mute.

## Requirements

Developed and tested on Omarchy 4.6.

The plugin needs Omarchy, Quickshell and the myXstream packages. On Arch,
`myxstream-bar` ships the plugin, `myxstream-audio` ships the
`myxstream-audiod` audio daemon, and `myxstream-common` ships the
`myxstream` command. The default Open action also needs `myxstream-gui`.

## Install

Follow the [myXstream install guide](https://myxstream.app/docs/getting-started/install/)
to install the packages. Register and enable the plugin for the current user.

```bash
myxstream bar start
```

myXstream creates only the plugin's registration symlink and leaves any
existing entry at that path intact. Omarchy saves the enabled state.

## Use

The widget appears in the bar's `right` section by default.

Pointer controls on the bar segment:

| Input | Effect |
|---|---|
| Left click | Toggle the popup, including while disconnected or unavailable |
| Right click | Select the next Output Channel, wrapping at the end |
| Middle click | Toggle mute for the selected Output Channel |
| Wheel | Adjust the selected Output Channel by 5% per normalised notch |
| Hover | No action |

Right click, middle click, and wheel require a connected daemon and an
available selected output.

Pointer controls in the expanded panel:

| Input | Effect |
|---|---|
| Click an output-device row | Select that Output Channel; its fader and the bar segment follow |
| Click a channel block | Focus that output or input row |
| Click or drag a fader | Set the row level immediately |
| Wheel over a fader | Adjust by 5% per normalised notch |
| Right-click a fader or label row | Toggle mute. The row shows `Muted` immediately when muting |
| Header Open icon | Run `myxstream gui` by default and close the panel |
| Start button while waiting | Run `systemctl --user start myxstream-audiod` |

There are no per-row `M` buttons. Device rows select the controlled output;
the right-aligned meta reads `Unavailable` when the Output Channel's bound
device is absent. A present bound device
shows no meta.

Keyboard controls while the popup is open:

| Key | Effect |
|---|---|
| Escape | Close the popup |
| Tab / Shift+Tab | Move to the adjacent bar popup when one is available |
| Down / `j` | Move the cursor to the next row |
| Up / `k` | Move the cursor to the previous row |
| Right / `l` | Raise the cursor row level by 5% |
| Left / `h` | Lower the cursor row level by 5% |
| Return / Enter / Space | Toggle mute for the cursor row |
| `m` / `M` | Toggle mute for the cursor row |
| `x` / `X` | No action |

In right-to-left layouts, the raise and lower level bindings are reversed.

## Remove

Disable the plugin and remove its registration.

```bash
myxstream bar stop
omarchy plugin remove app.myxstream --yes
```

To remove myXstream itself, follow
[Uninstall](https://myxstream.app/docs/getting-started/install/#uninstall) in
the install guide. It removes the packages, the package repository and its
signing key, and keeps your settings.

## Privilege boundary

The QML runs unsandboxed inside `omarchy-shell` with the user's permissions.
It connects to the local Unix socket at `$XDG_RUNTIME_DIR/myxstream-audio.sock`
and reads the active theme's `omarchy/current/theme/colors.toml` in the user's
state directory (`$XDG_STATE_HOME`, default `~/.local/state`).

- **Skin override** is a development aid. The plugin loads `PanelSkin.qml` and
  `PanelTheme.qml` from an external directory only when the shell environment
  sets both `MYXSTREAM_DEV_HARNESS_DIR` to a non-empty string and
  `MYXSTREAM_BAR_SKIN=<id>@<absolute-directory>`. The external QML runs inside
  `omarchy-shell` with the user's permissions. No myXstream package sets either
  variable.

With the bundled skin, the plugin starts a process only when the user activates
Open or Start.

- **Open** runs `myxstream gui`.
- **Start myxstream-audiod** runs `systemctl --user start myxstream-audiod`
  when the user presses the Start button.

The Omarchy marketplace classifies the Start action as `service-management`.

## Reporting a problem

Open an issue in the
[myXstream repository](https://github.com/myxstream-dev/myxstream/issues).
Include the myXstream version, the Omarchy version, the steps taken, what
happened and what was expected. Do not report a vulnerability in a public
issue: follow the
[security note](https://github.com/myxstream-dev/myxstream/blob/main/SECURITY.md).

## Licence

Licence - GPL-3.0-or-later. The licence does not cover the name or logo.
See `NOTICE`.
