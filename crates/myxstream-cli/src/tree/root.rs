//! The root parser. The `config` group sits between `diagnostics` and
//! `deck`.

use super::{Arg, Node};

pub(crate) const DESCRIPTION: &str = "\
myXstream mixes desktop audio and controls Stream Decks. This CLI is a client of two per-user daemons.

  myxstream-audiod manages the mixer. Its commands are channel, mix, route, app,
  profile, output, level, mute, status and settings.
  The deck daemon manages decks. Its commands are deck and virtual-deck.
  Some deck commands also read audio targets. virtual-deck stop uses the user service manager.
  diagnostics samples both daemons. config check, doctor, gui and bar use neither daemon socket.
  config restore-backup uses the daemon that owns the file, or restores offline when it is stopped.

Start with myxstream status and myxstream doctor, then run myxstream channel list or myxstream deck list.

Results normally go to stdout. Many changes are silent on success.
With --json before the command or on a leaf, results use two-space JSON and a final newline.
Desktop lifecycle success messages are plain text. gui status and bar status return JSON when requested.
A failed doctor or config check writes its report to stderr in the selected format.
Diagnostics can return a report on stdout with a non-zero exit.
Ordinary failures leave stdout empty. With --json, stderr carries a JSON error with
error.message, error.kind and optional error.data. Without --json, the error is plain text.
Grammar errors use plain text. A live package consent prompt also prints to stderr.
Use --debug before the command to mirror live diagnostic text to stderr, including with --json.
For a single error document, omit --debug and use unattended commands.

Branch on error.kind and error.data with the command that ran. error.message is for display.
With conflict and error.data.currentRevision, refresh the preview for deck package remove,
review the changed impact for profile.remove, or refresh state for another revision-checked write.
A stale draft uses invalid_state with error.data.state set to draft_stale.
A failed connection or lost daemon uses daemon_unavailable (exit 3).

Exit status
  0  Success.
  1  The command failed, a daemon refused the request, or a check found a problem.
  2  The command line was invalid. Stderr includes usage and the relevant help command.
  3  A daemon could not be reached, went away or timed out.
     myxstream: the audio daemon is not running (start it with: systemctl --user start myxstream-audiod)
     myxstream: the deck daemon is not running (start it with: systemctl --user start myxstream-deckd)

Terms
  Audio Desk means the mixer and its settings. Control Desk means decks and their settings.
  Input Channel (channel): audio from applications or a capture device.
  Output Channel (mix): a mix that applications can record from as a virtual source, optionally also sent to a physical device.
  Mix Channel (route): one Input Channel's send to one Output Channel.
  A mixer profile (profile) saves the audio setup. A deck profile (deck profile) saves controls and pages.
  Audio reply revision identifies the mixer daemon's model version. Compare revisions within
  the same daemon session to order replies. The counter starts again at 0 on restart.
  Deck writes use their own catalogue revision.

Pass negative numbers directly, as in level music -5, channel set music --volume -5,
or route ducking set music stream --trigger voice --threshold -30.
An option also accepts --volume=-5. To pass dash-prefixed text, use --option=value for an option
or put -- before the remaining positional arguments.

Every command and group has its own --help with examples.";

pub(crate) static ROOT: Node = Node::group(
    "root",
    "myxstream",
    None,
    "group",
    &[
        &super::audio::CHANNEL,
        &super::audio::MIX,
        &super::audio::ROUTE,
        &super::audio::APP,
        &super::audio::PROFILE,
        &super::audio::OUTPUT,
        &super::audio::LEVEL,
        &super::audio::MUTE,
        &super::audio::STATUS,
        &super::audio::SETTINGS,
        &super::surfaces::DOCTOR,
        &super::surfaces::GUI,
        &super::surfaces::BAR,
        &super::surfaces::VIRTUAL_DECK,
        &super::surfaces::DIAGNOSTICS,
        &super::surfaces::CONFIG,
        &super::deck_core::DECK,
    ],
)
.described(DESCRIPTION)
.examples(&[
    "myxstream status",
    "myxstream doctor",
    "myxstream channel list",
    "myxstream deck list",
])
.with_args(&[
    Arg::flag(&["--json"], "json").help("Print the result as JSON on stdout"),
    Arg::flag(&["--debug"], "debug").help("Mirror CLI logs to stderr and include debug records"),
    Arg::version(),
]);
