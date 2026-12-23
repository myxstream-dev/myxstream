//! The audio groups and leaves: `channel`, `mix`, `route`, `app`, `profile`, `output`, `level`, `mute`, `status`, `settings`.

use super::{Arg, DesktopText, Node};

const INPUT_CHANNEL_ID: &str = "Input Channel id from channels[].id in channel list --json";
const OUTPUT_CHANNEL_ID: &str = "Output Channel id from mixes[].id in mix list --json";
const PROFILE_ID: &str = "Mixer profile id from profiles[].id in profile list --json";
const EFFECT_ID: &str = "Effect id from chains[].effects[].id in channel effects list --json";
const DISPLAY_NAME: &str =
    "Display name, up to 256 characters on one line. Must contain text after trimming";
const PROFILE_NAME: &str =
    "Mixer profile name, up to 80 characters on one line. Must contain text after trimming";
const FADER_LEVEL: &str = "Fader position in percent. 0 is silent and 100 is full level. Values above 100 are capped at 100. Use +N or -N to adjust by N percentage points";

pub(crate) static CHANNEL: Node = Node::group(
    "channel",
    "channel",
    Some("Manage Input Channels"),
    "op",
    &[
        &CHANNEL_LIST,
        &CHANNEL_ADD,
        &CHANNEL_REMOVE,
        &CHANNEL_SET,
        &CHANNEL_EFFECTS,
    ],
)
.described(
    "\
Create and configure the Input Channels that supply audio to the mixer.

1. Create an application Input Channel with myxstream channel add Music --id music.
   To use a capture device, choose the source in the mixer app. The CLI creates application Input Channels only.
2. Send it to an Output Channel with myxstream route set music stream, then assign an
   application with myxstream app assign example-app music. Find the Output Channel id
   in mix list --json and the application key in app list --json.",
)
.examples(&["myxstream channel list --json"]);

pub(crate) static CHANNEL_LIST: Node =
    Node::leaf("channel.list", "list", Some("List Input Channels"), &[])
        .described(
            "Plain rows show volume as a percentage, rounded to two decimal places.
With --json, read channels[].id, name, volume (0 to 1), muted, boostDb and pins.",
        )
        .examples(&["myxstream channel list --json"]);

pub(crate) static CHANNEL_ADD: Node = Node::leaf(
    "channel.add",
    "add",
    Some("Create an Input Channel"),
    &[
        Arg::positional("name").help(DISPLAY_NAME),
        Arg::option(&["--id"], "id")
            .metavar("ID")
            .help("Unique id of 1 to 64 lowercase ASCII letters, digits or underscores, with at least one letter or digit. Defaults to a slug of the name. Pass --id if the generated id is longer than 64 characters"),
        Arg::option(&["--icon"], "icon")
            .choices(&[
                "alerts", "browser", "call", "chat", "game", "general", "letter", "media", "music",
                "sfx", "stream", "system", "voice",
            ])
            .help("Icon from the listed choices. Default: letter, which shows the first letter of the display name"),
        Arg::option(&["--pin"], "pin")
            .append()
            .metavar("PIN")
            .default_empty_list()
            .help("Application key from streams[].app in app list --json. Repeat to pin multiple keys. Default: no pins"),
    ],
)
.described("\
Create an unmuted application Input Channel at full level with no routes.
To use a capture device as the source, configure the Input Channel in the mixer app.
Use route set to send it to an Output Channel.
Generated ids fold decomposable letters such as é and ü to ASCII and drop letters such as ß, Æ and ø that have no ASCII decomposition. After trimming whitespace, lowercase the result and replace each remaining ASCII space or punctuation mark with an underscore, including at the start. If no letter or digit remains, use unnamed.
With --json, read revision and the Input Channel in channel, including channel.id, channel.volume (0 to 1) and channel.muted.
Pins are trimmed and lowercased. Blank keys are refused and duplicates collapse to one pin.
Each key can be pinned to one Input Channel. Pinning it here moves it from its previous channel.
A known application key can be pinned even when app list has no current stream for it.")
.examples(&["myxstream channel add Music --id music", "myxstream channel add Voice --pin example-app"]);

pub(crate) static CHANNEL_REMOVE: Node = Node::leaf(
    "channel.remove",
    "remove",
    Some("Delete an Input Channel and its Mix Channels. This cannot be undone"),
    &[Arg::positional("id").help(INPUT_CHANNEL_ID)],
)
.described("Delete the Input Channel, its routes and its effects without prompting. The System Input Channel is protected.
With --json, read revision and id (the deleted Input Channel).")
.examples(&["myxstream channel remove music"]);

pub(crate) static CHANNEL_SET: Node = Node::leaf(
    "channel.set",
    "set",
    Some("Change an Input Channel"),
    &[
        Arg::positional("id").help(INPUT_CHANNEL_ID),
        Arg::option(&["--name"], "name").metavar("NAME").help(DISPLAY_NAME),
        Arg::option(&["--icon"], "icon")
            .choices(&[
                "alerts", "browser", "call", "chat", "game", "general", "letter", "media", "music",
                "sfx", "stream", "system", "voice",
            ])
            .help("Icon from the listed choices. Use letter for the first letter of the display name"),
        Arg::option(&["--volume"], "volume")
            .metavar("VOLUME")
            .help(FADER_LEVEL),
        Arg::option(&["--mute"], "mute").choices(&["on", "off"]).help("Use on to mute and off to unmute"),
        Arg::option(&["--pin"], "pin")
            .append()
            .metavar("PIN")
            .help("Application key from streams[].app in app list --json. Repeat to replace all pins with the supplied keys"),
        Arg::flag(&["--clear-pins"], "clear_pins").help("Remove every application pin from this Input Channel"),
    ],
)
.described("Pass at least one setting. Omitted options keep their current values. Use either --pin or --clear-pins to change the pins.
Pins are trimmed and lowercased. Blank keys are refused and duplicates collapse to one pin.
Each key can be pinned to one Input Channel. Pinning it here moves it from its previous channel.
With --json, read revision and channel (including channel.id, volume and muted).
A relative --volume returns revision and control instead. Read control.target, volume and muted.")
.examples(&["myxstream channel set music --name 'Background Music'", "myxstream channel set music --volume -5"]);

pub(crate) static CHANNEL_EFFECTS: Node = Node::group(
    "channel.effects",
    "effects",
    Some("Manage Input Channel effects"),
    "effects_op",
    &[
        &CHANNEL_EFFECTS_LIST,
        &CHANNEL_EFFECTS_ADD,
        &CHANNEL_EFFECTS_SET,
        &CHANNEL_EFFECTS_BYPASS,
        &CHANNEL_EFFECTS_ENABLE,
        &CHANNEL_EFFECTS_REMOVE,
        &CHANNEL_EFFECTS_REORDER,
    ],
)
.described(
    "\
Effects process an Input Channel in order. Each kind can appear once per Input Channel.
Use add to start with the defaults below and set to change selected parameters.
Supplying a flag for another kind fails with an error and makes no change.
Q is a unitless filter quality factor. The CLI exposes these parameters:

  equalizer
    --low-frequency    40 to 400 Hz (default 120)
    --low-gain         -18 to 18 dB (default 0)
    --low-q            0.1 to 10 (default 0.707)
    --mid-frequency    200 to 8000 Hz (default 1000)
    --mid-gain         -18 to 18 dB (default 0)
    --mid-q            0.1 to 10 (default 1)
    --high-frequency   2000 to 16000 Hz (default 8000)
    --high-gain        -18 to 18 dB (default 0)
    --high-q           0.1 to 10 (default 0.707)
  high_pass
    --frequency        20 to 1000 Hz (default 80)
    --q                0.1 to 10 (default 0.707)
  low_pass
    --frequency        1000 to 20000 Hz (default 16000)
    --q                0.1 to 10 (default 0.707)
  noise_gate
    --open-threshold   -80 to 0 dBFS (default -60)
    --close-threshold  -80 to 0 dBFS (default -66, at or below the opening level)
    The closing level must be at or below the opening level. Add uses the defaults above
    for omitted thresholds. Set keeps each omitted threshold's current value.
    Supply both if changing only one would make the levels cross.
    --attack           1 to 1000 ms (default 10)
    --hold             0 to 5000 ms (default 100)
    --release          10 to 5000 ms (default 250)
  compressor
    --attack           0.1 to 200 ms (default 15)
    --release          5 to 2000 ms (default 120)
  de_esser
    --attack           0 to 200 ms (default 10)
    --release          0 to 400 ms (default 30)",
)
.examples(&[
    "myxstream channel effects list music --json",
    "myxstream channel effects add music high_pass --frequency 100",
]);

pub(crate) static CHANNEL_EFFECTS_LIST: Node = Node::leaf(
    "channel.effects.list",
    "list",
    Some("List Input Channel effects in processing order"),
    &[Arg::positional("channel").optional().help(
        "Input Channel id from channels[].id in channel list --json. Omit to list every chain",
    )],
)
.described(
    "JSON returns chains[]. Each chain has a channelId and an effects[] list in processing order.",
)
.examples(&["myxstream channel effects list music --json"]);

pub(crate) static CHANNEL_EFFECTS_ADD: Node = Node::leaf(
    "channel.effects.add",
    "add",
    Some("Append an enabled effect to an Input Channel"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("kind").choices(&[
            "equalizer",
            "high_pass",
            "low_pass",
            "noise_gate",
            "compressor",
            "de_esser",
        ]).help("Effect kind from the listed choices. Only one of each kind per Input Channel"),
        Arg::option(&["--id"], "id").metavar("ID").help("Base for the effect id. Defaults to the kind. The CLI makes a slug and adds _2, _3, etc. as needed"),
        Arg::option(&["--low-frequency"], "low_frequency")
            .float()
            .metavar("LOW_FREQUENCY").help("Equalizer low band frequency, 40 to 400 Hz. Default 120 Hz"),
        Arg::option(&["--low-gain"], "low_gain")
            .float()
            .metavar("LOW_GAIN").help("Equalizer low band gain, -18 to 18 dB. Default 0 dB"),
        Arg::option(&["--low-q"], "low_q").float().metavar("LOW_Q").help("Equalizer low band Q (unitless), 0.1 to 10. Default 0.707"),
        Arg::option(&["--mid-frequency"], "mid_frequency")
            .float()
            .metavar("MID_FREQUENCY").help("Equalizer mid band frequency, 200 to 8000 Hz. Default 1000 Hz"),
        Arg::option(&["--mid-gain"], "mid_gain")
            .float()
            .metavar("MID_GAIN").help("Equalizer mid band gain, -18 to 18 dB. Default 0 dB"),
        Arg::option(&["--mid-q"], "mid_q").float().metavar("MID_Q").help("Equalizer mid band Q (unitless), 0.1 to 10. Default 1"),
        Arg::option(&["--high-frequency"], "high_frequency")
            .float()
            .metavar("HIGH_FREQUENCY").help("Equalizer high band frequency, 2000 to 16000 Hz. Default 8000 Hz"),
        Arg::option(&["--high-gain"], "high_gain")
            .float()
            .metavar("HIGH_GAIN").help("Equalizer high band gain, -18 to 18 dB. Default 0 dB"),
        Arg::option(&["--high-q"], "high_q")
            .float()
            .metavar("HIGH_Q").help("Equalizer high band Q (unitless), 0.1 to 10. Default 0.707"),
        Arg::option(&["--frequency"], "frequency")
            .float()
            .metavar("FREQUENCY").help("Filter cutoff in Hz. High pass: 20 to 1000. Low pass: 1000 to 20000. Default 80 Hz for high pass, 16000 Hz for low pass"),
        Arg::option(&["--q"], "q").float().metavar("Q").help("High-pass or low-pass filter Q (unitless), 0.1 to 10. Default 0.707"),
        Arg::option(&["--open-threshold"], "open_threshold")
            .float()
            .metavar("OPEN_THRESHOLD").help("Noise gate opening level, -80 to 0 dBFS. Default -60 dBFS"),
        Arg::option(&["--close-threshold"], "close_threshold")
            .float()
            .metavar("CLOSE_THRESHOLD").help("Noise gate closing level, -80 to 0 dBFS, at or below the opening level. Default -66 dBFS"),
        Arg::option(&["--attack"], "attack")
            .float()
            .metavar("ATTACK").help("Attack time in ms. Noise gate: 1 to 1000. Compressor: 0.1 to 200. De-esser: 0 to 200. Default 10 ms for noise gate or de-esser, 15 ms for compressor"),
        Arg::option(&["--hold"], "hold").float().metavar("HOLD").help("Noise gate hold time, 0 to 5000 ms. Default 100 ms"),
        Arg::option(&["--release"], "release")
            .float()
            .metavar("RELEASE").help("Release time in ms. Noise gate: 10 to 5000. Compressor: 5 to 2000. De-esser: 0 to 400. Default 250 ms for noise gate, 120 ms for compressor, 30 ms for de-esser"),
    ],
)
.described("Use channel effects --help for the full parameter list. A flag for another kind causes the command to fail.
The noise gate must close at or below its opening level. Supply both thresholds if changing
only one would make the levels cross. Omitted thresholds use the defaults listed below.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.")
.examples(&["myxstream channel effects add music high_pass --frequency 100", "myxstream channel effects add music equalizer --id eq --low-gain -3"]);

pub(crate) static CHANNEL_EFFECTS_SET: Node = Node::leaf(
    "channel.effects.set",
    "set",
    Some("Change an effect without moving it"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("effect").help(EFFECT_ID),
        Arg::option(&["--enabled"], "enabled").choices(&["on", "off"]).help("Use on to process audio or off to bypass the effect"),
        Arg::option(&["--low-frequency"], "low_frequency")
            .float()
            .metavar("LOW_FREQUENCY").help("Equalizer low band frequency, 40 to 400 Hz"),
        Arg::option(&["--low-gain"], "low_gain")
            .float()
            .metavar("LOW_GAIN").help("Equalizer low band gain, -18 to 18 dB"),
        Arg::option(&["--low-q"], "low_q").float().metavar("LOW_Q").help("Equalizer low band Q (unitless), 0.1 to 10"),
        Arg::option(&["--mid-frequency"], "mid_frequency")
            .float()
            .metavar("MID_FREQUENCY").help("Equalizer mid band frequency, 200 to 8000 Hz"),
        Arg::option(&["--mid-gain"], "mid_gain")
            .float()
            .metavar("MID_GAIN").help("Equalizer mid band gain, -18 to 18 dB"),
        Arg::option(&["--mid-q"], "mid_q").float().metavar("MID_Q").help("Equalizer mid band Q (unitless), 0.1 to 10"),
        Arg::option(&["--high-frequency"], "high_frequency")
            .float()
            .metavar("HIGH_FREQUENCY").help("Equalizer high band frequency, 2000 to 16000 Hz"),
        Arg::option(&["--high-gain"], "high_gain")
            .float()
            .metavar("HIGH_GAIN").help("Equalizer high band gain, -18 to 18 dB"),
        Arg::option(&["--high-q"], "high_q")
            .float()
            .metavar("HIGH_Q").help("Equalizer high band Q (unitless), 0.1 to 10"),
        Arg::option(&["--frequency"], "frequency")
            .float()
            .metavar("FREQUENCY").help("Filter cutoff in Hz. High pass: 20 to 1000. Low pass: 1000 to 20000"),
        Arg::option(&["--q"], "q").float().metavar("Q").help("High-pass or low-pass filter Q (unitless), 0.1 to 10"),
        Arg::option(&["--open-threshold"], "open_threshold")
            .float()
            .metavar("OPEN_THRESHOLD").help("Noise gate opening level, -80 to 0 dBFS"),
        Arg::option(&["--close-threshold"], "close_threshold")
            .float()
            .metavar("CLOSE_THRESHOLD").help("Noise gate closing level, -80 to 0 dBFS, at or below the opening level"),
        Arg::option(&["--attack"], "attack")
            .float()
            .metavar("ATTACK").help("Attack time in ms. Noise gate: 1 to 1000. Compressor: 0.1 to 200. De-esser: 0 to 200"),
        Arg::option(&["--hold"], "hold").float().metavar("HOLD").help("Noise gate hold time, 0 to 5000 ms"),
        Arg::option(&["--release"], "release")
            .float()
            .metavar("RELEASE").help("Release time in ms. Noise gate: 10 to 5000. Compressor: 5 to 2000. De-esser: 0 to 400"),
    ],
)
.described("Pass at least one setting. Omitted settings keep their current values. A flag for another kind causes the command to fail.
The noise gate must close at or below its opening level. Supply both thresholds if changing
only one would make the levels cross.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.")
.examples(&["myxstream channel effects set music eq --low-gain -3"]);

pub(crate) static CHANNEL_EFFECTS_BYPASS: Node = Node::leaf(
    "channel.effects.bypass",
    "bypass",
    Some("Bypass an effect and keep its settings"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("effect").help(EFFECT_ID),
    ],
)
.described(
    "The signal passes through this position in the chain without processing by this effect.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.",
)
.examples(&["myxstream channel effects bypass music eq"]);

pub(crate) static CHANNEL_EFFECTS_ENABLE: Node = Node::leaf(
    "channel.effects.enable",
    "enable",
    Some("Enable processing by an effect"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("effect").help(EFFECT_ID),
    ],
)
.described("The effect processes the signal using its saved settings.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.")
.examples(&["myxstream channel effects enable music eq"]);

pub(crate) static CHANNEL_EFFECTS_REMOVE: Node = Node::leaf(
    "channel.effects.remove",
    "remove",
    Some("Delete an effect from the chain without prompting"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("effect").help(EFFECT_ID),
    ],
)
.described("Remove the effect and its settings. Use the mixer app to undo an effect edit.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.")
.examples(&["myxstream channel effects remove music eq"]);

pub(crate) static CHANNEL_EFFECTS_REORDER: Node = Node::leaf(
    "channel.effects.reorder",
    "reorder",
    Some("Set the complete processing order"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("effect_ids").one_or_more().help("Every effect id from chains[].effects[].id in channel effects list --json, in the new order"),
    ],
)
.described("Supply every current effect id exactly once, in the order in which they should process the signal.
With --json, read revision and chain, including chain.channelId, chain.effectsRevision and chain.effects[].id.")
.examples(&["myxstream channel effects reorder music eq high_pass"]);

pub(crate) static MIX: Node = Node::group(
    "mix",
    "mix",
    Some("Manage Output Channels"),
    "op",
    &[
        &MIX_LIST,
        &MIX_CREATE,
        &MIX_DELETE,
        &MIX_SET,
        &MIX_BIND,
        &MIX_UNBIND,
        &MIX_OUTPUT_VOLUME,
        &MIX_DELAY,
    ],
)
.described("An Output Channel combines the Input Channels sent to it. It has a virtual output and may be bound to a physical output device.")
.examples(&["myxstream mix list --json", "myxstream mix create Stream --id stream"]);

pub(crate) static MIX_LIST: Node = Node::leaf(
    "mix.list",
    "list",
    Some("List Output Channels"),
    &[],
)
.described(
    "Show Output Channels, their levels and their output bindings. JSON puts them in mixes[].
Plain rows show volume as a percentage, rounded to two decimal places.
With --json, read mixes[].id, name, virtualName, volume (0 to 1), muted, desiredOutput, attachedOutput and outputDelayMs.",
)
.examples(&["myxstream mix list --json"]);

pub(crate) static MIX_CREATE: Node = Node::leaf(
    "mix.create",
    "create",
    Some("Create an Output Channel"),
    &[
        Arg::positional("name").help(DISPLAY_NAME),
        Arg::option(&["--id"], "id").metavar("ID").help("Unique id of 1 to 64 lowercase ASCII letters, digits or underscores, with at least one letter or digit. Defaults to a slug of the name. Pass --id if the generated id is longer than 64 characters"),
        Arg::option(&["--icon"], "icon")
            .choices(&[
                "bluetooth",
                "capture",
                "display",
                "earbuds",
                "headphones",
                "headset",
                "interface",
                "letter",
                "line",
                "microphone",
                "phone",
                "speaker",
                "speakers-stereo",
                "virtual",
                "webcam",
            ])
            .help("Icon from the listed choices. Default: letter, which shows the first letter of the display name"),
    ],
)
.described("Create an Output Channel with a virtual source. The System Input Channel is routed to it if there is room for another route.
With --json, read revision and the Output Channel in mix, including its new id in mix.id and the virtual source name in mix.virtualName.")
.examples(&["myxstream mix create Stream --id stream"]);

pub(crate) static MIX_DELETE: Node = Node::leaf(
    "mix.delete",
    "delete",
    Some("Delete an Output Channel and its Mix Channels. This cannot be undone"),
    &[Arg::positional("id").help(OUTPUT_CHANNEL_ID)],
)
.described("Delete the Output Channel and its routes without prompting. The last Output Channel is protected.
With --json, read revision and id (the deleted Output Channel).")
.examples(&["myxstream mix delete stream"]);

pub(crate) static MIX_SET: Node = Node::leaf(
    "mix.set",
    "set",
    Some("Change an Output Channel"),
    &[
        Arg::positional("id").help(OUTPUT_CHANNEL_ID),
        Arg::option(&["--name"], "name").metavar("NAME").help(DISPLAY_NAME),
        Arg::option(&["--icon"], "icon")
            .choices(&[
                "bluetooth",
                "capture",
                "display",
                "earbuds",
                "headphones",
                "headset",
                "interface",
                "letter",
                "line",
                "microphone",
                "phone",
                "speaker",
                "speakers-stereo",
                "virtual",
                "webcam",
            ])
            .help("Icon from the listed choices. Use letter for the first letter of the display name"),
        Arg::option(&["--virtual-name"], "virtual_name").metavar("VIRTUAL_NAME").help("Name of the virtual source that applications record from. Up to 4096 characters. Must contain text after trimming"),
        Arg::option(&["--volume"], "volume")
            .metavar("VOLUME")
            .help(FADER_LEVEL),
        Arg::option(&["--mute"], "mute").choices(&["on", "off"]).help("Use on to mute and off to unmute"),
    ],
)
.described("Pass at least one setting. Omitted options keep their current values. This changes the Output Channel fader, while mix output-volume controls the physical device.
Changing --name also renames the virtual source to match while it has its generated name. Use --virtual-name to set the source name explicitly.
With --json, read revision and the Output Channel in mix, including mix.id, mix.volume (0 to 1), mix.muted and mix.virtualName.")
.examples(&["myxstream mix set stream --volume -5", "myxstream mix set stream --mute on"]);

pub(crate) static MIX_BIND: Node = Node::leaf(
    "mix.bind",
    "bind",
    Some("Bind an Output Channel to a physical device"),
    &[
        Arg::positional("id").help(OUTPUT_CHANNEL_ID),
        Arg::positional("device")
            .help("PipeWire sink node name from outputs[].name in output list --json"),
    ],
)
.described(
    "Use output list --json to find the physical device, then bind it to the Output Channel.
With --json, read revision and the Output Channel in mix, including mix.id, mix.desiredOutput and mix.attachedOutput.",
)
.examples(&["myxstream mix bind stream example-output"]);

pub(crate) static MIX_UNBIND: Node = Node::leaf(
    "mix.unbind",
    "unbind",
    Some("Detach the physical device from an Output Channel"),
    &[Arg::positional("id").help(OUTPUT_CHANNEL_ID)],
)
.described("Keep the virtual output and remove the physical output binding.
With --json, read revision and the Output Channel in mix, including mix.id, mix.desiredOutput and mix.attachedOutput.")
.examples(&["myxstream mix unbind stream"]);

pub(crate) static MIX_OUTPUT_VOLUME: Node = Node::leaf(
    "mix.output-volume",
    "output-volume",
    Some("Set the physical device volume"),
    &[
        Arg::positional("id")
            .help("Output Channel id from mixes[].id in mix list --json. Use @monitored for the attached desktop default, or the first attached output if none is bound to the default"),
        Arg::positional("value").help("Physical volume from 0 to 100 percent. Use +N or -N to adjust by N percentage points"),
        Arg::flag(&["--osd"], "osd").help(DesktopText::OSD_HELP),
    ],
)
.described("Control the volume of the physical device itself. Use mix set to change the Output Channel fader.
With --json, an absolute value returns revision, mix and device (read device.name and device.volume).
An adjustment returns revision and control (read control.target, control.device and control.volume).
JSON volumes are fractions from 0 to 1.")
.examples(&["myxstream mix output-volume stream 60", "myxstream mix output-volume @monitored -5 --osd"]);

pub(crate) static MIX_DELAY: Node = Node::leaf(
    "mix.delay",
    "delay",
    Some("Set the delay on an Output Channel's physical output"),
    &[
        Arg::positional("id").help(OUTPUT_CHANNEL_ID),
        Arg::positional("milliseconds")
            .help("Delay from 0 to 1000 ms. Use +N or -N to adjust by N ms"),
    ],
)
.described(
    "Add a timing delay to the signal sent to the physical output.
With --json, read revision and the Output Channel in mix, including mix.id and mix.outputDelayMs.",
)
.examples(&[
    "myxstream mix delay stream 50",
    "myxstream mix delay stream -5",
]);

pub(crate) static ROUTE: Node = Node::group(
    "route",
    "route",
    Some("Manage Mix Channels"),
    "op",
    &[
        &ROUTE_LIST,
        &ROUTE_SET,
        &ROUTE_CLEAR,
        &ROUTE_MUTE,
        &ROUTE_DUCKING,
    ],
)
.described("A Mix Channel is the send from one Input Channel to one Output Channel. Set its level, mute it or configure ducking.")
.examples(&["myxstream route list --json", "myxstream route set music stream 75"]);

pub(crate) static ROUTE_LIST: Node = Node::leaf(
    "route.list",
    "list",
    Some("List existing Mix Channels"),
    &[],
)
.described(
    "Show the current sends. JSON puts them in routes[], identified by channelId and mixId.
Plain rows show volume as a percentage, rounded to two decimal places.
With --json, read routes[].channelId, mixId, volume (0 to 1), muted, balance, sendPoint and ducking.",
)
.examples(&["myxstream route list --json"]);

pub(crate) static ROUTE_SET: Node = Node::leaf(
    "route.set",
    "set",
    Some("Create or change a Mix Channel's send level"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("mix").help(OUTPUT_CHANNEL_ID),
        Arg::positional("level")
            .optional()
            .default_str("100")
            .help("Send level in percent, 0 to 100 (default 100). Larger values are capped at 100. Use +N or -N to adjust by N percentage points"),
    ],
)
.described("100 is unity gain. The send applies no reduction at this level.
On a pair with no route, a relative adjustment creates the route starting from 100 percent.
With --json, read revision and route, including route.channelId, route.mixId, route.volume (0 to 1) and route.muted.")
.examples(&["myxstream route set music stream", "myxstream route set music stream -5"]);

pub(crate) static ROUTE_CLEAR: Node = Node::leaf(
    "route.clear",
    "clear",
    Some("Delete a Mix Channel and its settings. This cannot be undone"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("mix").help(OUTPUT_CHANNEL_ID),
    ],
)
.described(
    "Remove the send and its saved ducking settings without prompting.
With --json, read revision, channelId, mixId and removed (whether a send was removed).",
)
.examples(&["myxstream route clear music stream"]);

pub(crate) static ROUTE_MUTE: Node = Node::leaf(
    "route.mute",
    "mute",
    Some("Change the mute state of a Mix Channel"),
    &[
        Arg::positional("action")
            .choices(&["on", "off", "toggle"])
            .help("Use on to mute, off to unmute or toggle to invert the current mute"),
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("mix").help(OUTPUT_CHANNEL_ID),
    ],
)
.described("Change an existing Mix Channel. All three forms refuse a missing Mix Channel with exit 1 and error.kind not_found.
Use route set to create a Mix Channel.
With --json, all three forms return revision and control. Read control.target and control.muted.
The control.target.kind values are input for an Input Channel, output for an
Output Channel and mix for a Mix Channel. This command returns mix.
On and off also return previousMuted.")
.examples(&["myxstream route mute on music stream"]);

pub(crate) static ROUTE_DUCKING: Node = Node::group(
    "route.ducking",
    "ducking",
    Some("Lower a Mix Channel while another Input Channel is loud"),
    "ducking_op",
    &[&ROUTE_DUCKING_GET, &ROUTE_DUCKING_SET, &ROUTE_DUCKING_OFF],
)
.described("Ducking lowers a Mix Channel when a different Input Channel crosses a level threshold. The trigger is read from that Input Channel's meter.")
.examples(&["myxstream route ducking set music stream --trigger voice", "myxstream route ducking get music stream --json"]);

pub(crate) static ROUTE_DUCKING_GET: Node = Node::leaf(
    "route.ducking.get",
    "get",
    Some("List saved ducking settings"),
    &[
        Arg::positional("channel").optional().help("Input Channel id from channels[].id in channel list --json. Required when mix is given"),
        Arg::positional("mix").optional().help("Output Channel id from mixes[].id in mix list --json. Required when channel is given"),
    ],
)
.described("Pass both ids to show one Mix Channel, or omit both to show all saved ducking settings.
An unknown pair returns an empty ducking list.
With --json, read revision and ducking[].channelId, mixId, ducking (settings) and gainReductionDb (current reduction).")
.examples(&["myxstream route ducking get --json", "myxstream route ducking get music stream"]);

pub(crate) static ROUTE_DUCKING_SET: Node = Node::leaf(
    "route.ducking.set",
    "set",
    Some("Enable or update ducking for a Mix Channel"),
    &[
        Arg::positional("channel").help("Input Channel id from channels[].id in channel list --json whose send is lowered"),
        Arg::positional("mix").help("Output Channel id from mixes[].id in mix list --json receiving the lowered send"),
        Arg::option(&["--trigger"], "trigger")
            .metavar("TRIGGER")
            .required()
            .help("Input Channel id from channels[].id in channel list --json to listen to"),
        Arg::option(&["--threshold"], "threshold")
            .metavar("THRESHOLD")
            .default_str("-40")
            .help("Trigger level from -60 to 0 dBFS (default -40)"),
        Arg::option(&["--attenuation"], "attenuation")
            .metavar("ATTENUATION")
            .default_str("12")
            .help("Gain reduction from 0 to 36 dB (default 12)"),
        Arg::option(&["--attack"], "attack")
            .metavar("ATTACK")
            .default_str("100")
            .help("Time to lower the send, 50 to 2000 ms (default 100)"),
        Arg::option(&["--hold"], "hold")
            .metavar("HOLD")
            .default_str("750")
            .help("Time to hold it down after the trigger drops, 0 to 5000 ms (default 750)"),
        Arg::option(&["--release"], "release")
            .metavar("RELEASE")
            .default_str("750")
            .help("Time to return to the original level, 100 to 5000 ms (default 750)"),
    ],
)
.described("The first two arguments identify the send to lower. The trigger must be a different Input Channel. Omitted settings take the stated defaults on every call.
With --json, read revision and route, including route.channelId, route.mixId and route.ducking.")
.examples(&["myxstream route ducking set music stream --trigger voice --threshold -30"]);

pub(crate) static ROUTE_DUCKING_OFF: Node = Node::leaf(
    "route.ducking.off",
    "off",
    Some("Bypass ducking and keep its settings"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("mix").help(OUTPUT_CHANNEL_ID),
    ],
)
.described(
    "Disable gain reduction on this Mix Channel and retain the saved trigger and timing settings.
With --json, read revision and route, including route.channelId, route.mixId and route.ducking.",
)
.examples(&["myxstream route ducking off music stream"]);

pub(crate) static APP: Node = Node::group(
    "app",
    "app",
    Some("Assign applications to Input Channels"),
    "op",
    &[&APP_LIST, &APP_ASSIGN, &APP_UNASSIGN],
)
.described("List observed applications, then pin an application to an Input Channel or return it to the System Input Channel.")
.examples(&["myxstream app list --json", "myxstream app assign example-app music"]);

pub(crate) static APP_LIST: Node = Node::leaf(
    "app.list",
    "list",
    Some("List current application assignments"),
    &[],
)
.described("JSON puts observed applications in streams[]. Read app for the application key and channelId for its pin. A null channelId means the application is unpinned.")
.examples(&["myxstream app list --json"]);

pub(crate) static APP_ASSIGN: Node = Node::leaf(
    "app.assign",
    "assign",
    Some("Pin an application to an Input Channel"),
    &[
        Arg::positional("app").help("Application key as shown in streams[].app in app list --json (trimmed and matched without regard to case)"),
        Arg::positional("channel").help("Input Channel id from channels[].id in channel list --json, or system to unpin"),
    ],
)
.described("Assign an application key to an application Input Channel. Use system to remove the pin.
With --json, read revision, app (the normalised key) and channelId (null when assigning to system).
The key can be pinned even when the application has no current stream in app list.")
.examples(&["myxstream app assign example-app music"]);

pub(crate) static APP_UNASSIGN: Node = Node::leaf(
    "app.unassign",
    "unassign",
    Some("Remove an application pin"),
    &[Arg::positional("app").help("Application key from streams[].app in app list --json (trimmed and matched without regard to case)")],
)
.described("Return the application to the System Input Channel without prompting.
With --json, read revision, app (the normalised key) and channelId (null).")
.examples(&["myxstream app unassign example-app"]);

pub(crate) static PROFILE: Node = Node::group(
    "profile",
    "profile",
    Some("Manage mixer profiles"),
    "op",
    &[
        &PROFILE_LIST,
        &PROFILE_SAVE,
        &PROFILE_LOAD,
        &PROFILE_RENAME,
        &PROFILE_DELETE,
    ],
)
.described("Mixer profiles save Input Channels, Output Channels and Mix Channels. Use deck profile for saved deck layouts.")
.examples(&["myxstream profile list --json", "myxstream profile save Default"]);

pub(crate) static PROFILE_LIST: Node =
    Node::leaf("profile.list", "list", Some("List saved mixer profiles"), &[])
.described("JSON puts the saved mixer profiles in profiles[] and identifies the active one in activeProfileId.")
.examples(&["myxstream profile list --json"]);

pub(crate) static PROFILE_SAVE: Node = Node::leaf(
    "profile.save",
    "save",
    Some("Save the mixer. An existing id is overwritten without prompting"),
    &[
        Arg::positional("name").help(PROFILE_NAME),
        Arg::option(&["--id"], "id")
            .metavar("ID")
            .help("Unique id of 1 to 64 lowercase ASCII letters, digits or underscores, with at least one letter or digit. Defaults to a slug of the name. Pass --id if the generated id is longer than 64 characters. Use an id from profiles[].id in profile list --json to overwrite"),
    ],
)
.described("Save and activate a mixer profile. Saving over an existing id replaces its snapshot.
With --json, read revision and profile, including profile.id, profile.name and profile.active.")
.examples(&["myxstream profile save Default"]);

pub(crate) static PROFILE_LOAD: Node = Node::leaf(
    "profile.load",
    "load",
    Some("Load a mixer profile and discard unsaved mixer changes"),
    &[Arg::positional("id").help(PROFILE_ID)],
)
.described(
    "Apply the saved mixer state without prompting. Use profile save first to keep changes.
With --json, read revision and profile, including profile.id, profile.name and profile.active.",
)
.examples(&["myxstream profile load default"]);

pub(crate) static PROFILE_RENAME: Node = Node::leaf(
    "profile.rename",
    "rename",
    Some("Rename a mixer profile"),
    &[
        Arg::positional("id").help(PROFILE_ID),
        Arg::positional("name").help(
            "Mixer profile name, up to 80 characters on one line. Must contain text after trimming",
        ),
    ],
)
.described(
    "Change the display name while keeping the id and the saved mixer state.
With --json, read revision and profile, including profile.id, profile.name and profile.active.",
)
.examples(&["myxstream profile rename default Default"]);

pub(crate) static PROFILE_DELETE: Node = Node::leaf(
    "profile.delete",
    "delete",
    Some("Delete a mixer profile. This cannot be undone"),
    &[Arg::positional("id").help(PROFILE_ID)],
)
.described("Delete without prompting. When deleting the active profile or when there is no active profile, the mixer first loads the remaining profile with id default, or the first remaining profile if there is no default. The last profile is protected.
With --json, read revision, id (the deleted profile) and activeProfileId (the active profile afterwards).")
.examples(&["myxstream profile delete default"]);

pub(crate) static OUTPUT: Node = Node::group(
    "output",
    "output",
    Some("List and control physical output devices"),
    "op",
    &[&OUTPUT_LIST, &OUTPUT_DEVICE_KEY],
)
.described("Use output list to discover physical output devices and mix bind to attach one to an Output Channel.")
.examples(&["myxstream output list --json"]);

pub(crate) static OUTPUT_LIST: Node = Node::leaf(
    "output.list",
    "list",
    Some("List available physical output devices"),
    &[],
)
.described("List physical playback devices in outputs[] with --json. Use name (the PipeWire node name) for mix bind and description as the display label.
Read mixId for the attached Output Channel, plus volume (0 to 1) and muted. These last three values can be null.
Plain rows show volume as a percentage, rounded to two decimal places.")
.examples(&["myxstream output list --json"]);

pub(crate) static OUTPUT_DEVICE_KEY: Node = Node::leaf(
    "output.device-key",
    "device-key",
    Some("Apply a paired device's volume key"),
    &[
        Arg::positional("device").help(DesktopText::VOLUME_KEY_DEVICE),
        Arg::positional("action").choices(&[
            "raise",
            "lower",
            "raise-precise",
            "lower-precise",
            "mute-toggle",
        ]).help("Use raise or lower for 5 percentage points, a precise form for 1 percentage point, or mute-toggle"),
    ],
)
.described("Used by the desktop's generated volume-key bindings when device-owned volume keys are enabled.
With --json, read revision, device (the input device name), output (the playback node name),
applied (whether the key took effect), volume (0 to 1) and muted.")
.examples(&["myxstream output device-key example-input lower"]);

pub(crate) static LEVEL: Node = Node::leaf(
    "level",
    "level",
    Some("Set or adjust an Input Channel fader"),
    &[
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
        Arg::positional("value").help(FADER_LEVEL),
    ],
)
.described(
    "100 is full fader level. Use boost in the mixer app for gain above full level.
With --json, an absolute value returns revision and channel (read channel.id and channel.volume).
A relative value returns revision and control (read control.target and control.volume).
JSON volumes are fractions from 0 to 1.",
)
.examples(&["myxstream level music 75", "myxstream level music -5"]);

pub(crate) static MUTE: Node = Node::leaf(
    "mute",
    "mute",
    Some("Change the mute state of an Input Channel"),
    &[
        Arg::positional("action")
            .choices(&["on", "off", "toggle"])
            .help("Use on to mute, off to unmute or toggle to invert the current mute"),
        Arg::positional("channel").help(INPUT_CHANNEL_ID),
    ],
)
.described(
    "Muting the Input Channel silences its sends to every Output Channel.
With --json, on and off return revision and channel (read channel.id and channel.muted).
Toggle returns revision and control (read control.target and control.muted).",
)
.examples(&["myxstream mute toggle music"]);

pub(crate) static STATUS: Node =
    Node::leaf("status", "status", Some("Show audio daemon status"), &[])
        .described(
            "Show the audio daemon's status. With --json, read revision, channel, mix and route counts in channels, mixes and routes,
plus backend, realtime and limits. Use deck status for the deck daemon.",
        )
        .examples(&["myxstream status", "myxstream status --json"]);

pub(crate) static SETTINGS: Node = Node::group(
    "settings",
    "settings",
    Some("Manage mixer and desktop bar settings"),
    "op",
    &[&SETTINGS_GET, &SETTINGS_SET],
)
.described("Read the current audio and bar settings or change individual on/off settings.")
.examples(&["myxstream settings get --json"]);

pub(crate) static SETTINGS_GET: Node = Node::leaf(
    "settings.get",
    "get",
    Some("Show audio and bar settings"),
    &[],
)
.described(
    "With --json, read revision and settings.audio (followDefaultOutput, pausePlaybackOnDeviceRemoval,
deviceVolumeKeys) and settings.bar (showIcon, showMixName, showLevelMeter).",
)
.examples(&["myxstream settings get --json"]);

pub(crate) static SETTINGS_SET: Node = Node::leaf(
    "settings.set",
    "set",
    Some("Change audio and bar settings"),
    &[
        Arg::option(&["--follow-default-output"], "follow_default_output")
            .choices(&["on", "off"])
            .help("Move the Output Channel bound to the previous default device when the desktop default changes"),
        Arg::option(&["--show-bar-icon"], "show_bar_icon")
            .choices(&["on", "off"])
            .help("Show the myXstream icon in the desktop bar"),
        Arg::option(&["--show-mix-name-in-bar"], "show_mix_name_in_bar")
            .choices(&["on", "off"])
            .help("Show the selected Output Channel name beside the bar icon"),
        Arg::option(&["--show-level-meter-in-bar"], "show_level_meter_in_bar")
            .choices(&["on", "off"])
            .help("Show the selected Output Channel level meter in the desktop bar"),
        Arg::option(
            &["--pause-playback-on-device-removal"],
            "pause_playback_on_device_removal",
        )
        .choices(&["on", "off"])
        .help("Pause media when a playback device disappears"),
        Arg::option(&["--device-volume-keys"], "device_volume_keys")
            .choices(&["on", "off"])
            .help("Route a USB audio device's own volume keys to that device"),
    ],
)
.described("Supply at least one on/off option. Omitted options keep their values from settings get --json.
With --json, read revision and the updated settings.audio and settings.bar.")
.examples(&["myxstream settings set --follow-default-output on", "myxstream settings set --show-level-meter-in-bar off"]);
