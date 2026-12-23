# Command line

`myxstream` controls the mixer and your decks from a terminal or a script.
Everything the command line does is described by its own help: run
`myxstream --help`, then `--help` on any command or group for its arguments
and examples. This page gives the outline and a few common tasks.

## How it fits together

myXstream runs two background services for your account. The command line
is a client of both.

| Service | What it manages | Commands |
|---|---|---|
| `myxstream-audiod` | The mixer | `channel`, `mix`, `route`, `app`, `profile`, `output`, `level`, `mute`, `status`, `settings` |
| `myxstream-deckd` | Stream Decks and virtual decks | `deck`, `virtual-deck` |

`doctor`, `config`, `diagnostics`, `gui` and `bar` check or control the
installation itself.

Start here:

```sh
myxstream status        # is the mixer running, and what is it doing
myxstream doctor        # are the required programs and settings in place
myxstream channel list  # the mixer's Input Channels
myxstream deck list     # connected decks
```

If a service is not running, the command says so, tells you how to start it
and exits with status 3.

## Terminology

| In the app | Command | What it is |
|---|---|---|
| Input Channel | `channel` | Audio from applications or a capture device |
| Output Channel | `mix` | A mix that applications can record from and that can also be sent to a physical device |
| Mix Channel | `route` | One Input Channel's send to one Output Channel |
| Mixer profile | `profile` | A saved audio setup |

A deck profile (`deck profile`) saves a deck's pages and controls.

## Finding ids

Commands take ids, not display names. Each command's help says where its
ids come from. The usual sources:

| You need | Read it from |
|---|---|
| Input Channel id | `myxstream channel list --json`, `channels[].id` |
| Output Channel id | `myxstream mix list --json`, `mixes[].id` |
| Application key | `myxstream app list --json`, `streams[].app` |
| Output device name | `myxstream output list --json`, `outputs[].name` |
| Deck serial | `myxstream deck list --json`, `devices[].serial` |
| Deck profile id | `myxstream deck profile list --json`, `profiles[].id` |
| Page id | `myxstream deck authoring show SERIAL --json` |
| Plugin id | `myxstream deck package list --json` |

Deck profile and page ids are generated. A profile's name, such as
"Default", is only a label.

## Mixer tasks

Set a channel's level, or nudge it:

```sh
myxstream level music 75
myxstream level music -5
myxstream mute toggle music
```

Create an Input Channel, send it to an Output Channel and put an
application on it:

```sh
myxstream channel add Music --id music
myxstream route set music stream
myxstream app list
myxstream app assign example-app music
```

`route mute on|off|toggle` requires an existing Mix Channel. Use `route set`
to create it first. Application pins on `channel add` and `channel set` are
trimmed and lowercased. Pinning an application to a new Input Channel moves
its pin from the former channel.

Save the current setup as a mixer profile, and load it later:

```sh
myxstream profile save Streaming --id streaming
myxstream profile load streaming
```

`myxstream config restore-backup mixer.toml` brings back the previous
saved mixer file, undoing the last batch of changes saved together after
about one second of quiet.

Add an effect to a channel. `myxstream channel effects --help` lists every
effect with its settings, ranges and defaults:

```sh
myxstream channel effects add music high_pass --frequency 100
```

## Deck tasks

Set a deck's brightness:

```sh
myxstream deck brightness DECK1 60
```

Create a deck profile with a mute key and a volume dial for each audio
target, and put it on the deck:

```sh
myxstream deck status --json    # read catalogRevision
myxstream deck profile audio-starter DECK1 Audio \
  --target input:music --target output:stream --revision 42
```

### Editing a profile

A deck profile has three states. The **draft** is the copy being edited.
The **published** profile is the saved layout. **Live** is what the deck is
showing. The app's Control Desk shows the published layout and applies edits
live, so a draft does not appear on the canvas. In **Settings → Deck Profiles**,
the chosen profile carries a **Live** badge, and **Auto** marks the profile
from the last Profile Autoswitch decision.

Most edits change the draft, and `deck draft publish` saves it.
`deck key set`, `deck key clear`, `deck dial set`, `deck dial clear` and
`deck live edit` change the live deck at once.

Commands that change a deck's saved data take `--revision`. It protects
against overwriting a change made since you last looked: read
`catalogRevision` from `myxstream deck status --json`, pass it, and use the
new value from the reply for the next command. A stale value is refused
with "Deck configuration changed; refresh and retry."

Put a web address on the first key of a new profile and make it live:

```sh
myxstream deck profile create DECK1 Work --json
myxstream deck key url DECK1 PROFILE_ID PAGE_ID 0 https://example.invalid \
  --title Docs --revision 42 --json
myxstream deck draft publish DECK1 PROFILE_ID --revision 43 --activate
```

The first command's reply carries the new profile id, its first page id and
the revision. Use `deck key text --press-enter` to press Enter after the text.
`myxstream deck --help` walks through the same steps in full,
and `myxstream deck key --help` lists every built-in action and how to
assign it. `myxstream deck action --help` lists each built-in action's
settings.

Renaming, duplicating and deleting a deck profile are operations of
`myxstream deck draft edit`; `myxstream deck profile --help` shows them.

Use `myxstream config check` to find invalid saved records and
`myxstream deck --help` for recovery examples. Remove an invalid page with
`deck draft edit` using `page.remove`, then publish the draft. Remove an
invalid switching rule with `deck context rule remove`, or use
`deck context default` to choose a valid fallback profile. Remove an
invalid profile with the `profile.remove` draft edit. To clear an invalid
collection on a connected, supported deck, use confirmed `deck device reset`
with the device id to keep the device record and return the deck to setup.
With no connected deck, use confirmed `deck device remove` with the device
id to delete the saved record, profiles and settings.

`deck history list` shows session undo and redo entries and marks each
`draft` or `live`. A publish that changes the saved layout adds one live
undo step. Use `deck live edit` with `draft.undo` or `draft.redo` on the live
profile once its draft is closed.
Use `deck history restore --confirm` to bring a live or draft entry back as
a draft based on the current published revision. Publish it to apply the
change.

`deck context show DECK1` shows the Profile Autoswitch policy and current
decision. While Autoswitch is enabled, plain output shows the latest
recorded transition and `--json` includes up to ten. With Autoswitch
disabled, the focus fields are empty and the history is cleared. Device
rows carry the current decision. Use the context command for history.

## Plugins

```sh
myxstream deck package install ~/Downloads/example.streamDeckPlugin
myxstream deck package list
myxstream deck package restart PLUGIN_ID
```

Installing asks you to confirm the access notice; `--yes` confirms it in a
script. See [Plugins](plugins.md) for what a plugin can do and how to
remove one.

The package list includes failure text when the daemon has recorded it,
including when a plugin exits before registering.

## Scripts and agents

- Add `--json` to get a JSON success document on standard output.
  Without `--json`, many commands that change something succeed silently.
- Plain values use `true` and `false`, empty fields such as `icon=`, decimal
  numbers such as `1` and `0.00001`, and compact JSON for nested lists and
  objects. Plain control and page indexes start at 0, as in the command
  arguments. Removal previews, profile export disclosures and virtual
  reshape refusals use one-based positions in their JSON fields.
- With `--json`, ordinary failures write `error.message`, `error.kind`
  and optional `error.data` in one JSON document on standard error.
  Grammar errors stay plain. Diagnostic reports keep their usual streams.
  `--debug` mirrors live plain-text logs alongside the document. Interactive
  package installs can also print consent notices and a prompt.
- Branch on kind and data for the command that ran. `daemon_unavailable`
  means the connection failed. `invalid_state` with `data.state` set to
  `draft_stale` means the draft is stale. A `conflict` with
  `data.currentRevision` means refresh the preview for `deck package remove`,
  review the removal impact for `profile.remove`, or re-read state before
  retrying another revision-checked write. Use the message for display.
- Exit status: `0` success; `1` the command failed or was refused; `2` the
  command line was wrong (the message names the help to read); `3` a
  service could not be reached.
- A value that starts with a minus sign is passed as written:
  `myxstream level music -5`, or `--volume=-5` for an option.
- Commands that delete something say so in their help. Some require
  `--confirm`; without it they refuse and change nothing.
- `myxstream --version` prints the version.

`diagnostics certify` checks display queue depth in samples that include
both pending work and capacity. If the deck daemon reports no paired
measurements, that check is marked `not-run`. Certification can still pass.

The built-in help is written so that a coding agent can work from it alone:
every argument says what it accepts and where its value comes from, and
every command has examples.

## Not available from the command line

The Output Channel limiter, loudness, output mute, output alignment and
test click, and effect undo and redo, are in the app. Plugin logs open from
the app; `myxstream deck package list` prints each plugin's log path.
