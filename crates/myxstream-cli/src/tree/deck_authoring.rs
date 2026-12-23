//! The deck authoring and device subtrees: `device`, `authoring`, `draft`, `live`, `published`, `context`, `asset`, `icon`.

use super::{
    Arg, CATALOG_REVISION_HELP, DesktopText, Exclusive, Node, SERIAL_HELP, deck_action_help,
};

const DEVICE_ID_HELP: &str = "Device id from devices[].deviceId in deck device list --json";
const VIRTUAL_ID_HELP: &str =
    "Virtual device id from [].deviceId in deck device virtual list --json";
const DEVICE_NAME_HELP: &str = "Device display name, 1 to 256 characters on one line. Leading or trailing whitespace is refused";
const RULE_NAME_HELP: &str = "Rule display name, up to 256 characters on one line. Leading and trailing whitespace is trimmed. Must contain text";
const PROFILE_ID_HELP: &str = "Deck profile id from profiles[].id in deck authoring show --json";
const RULE_ID_HELP: &str = "Rule id from policy.rules[].id in deck context show --json";
const APPLICATION_CLASS_HELP: &str = "Focused window's application class (1 to 256 characters), from decision.applicationClass in deck context show --json. Trims whitespace and ignores case";
const RULE_DISABLED_HELP: &str =
    "Save the rule inactive. Omit to enable matching when Profile Autoswitch is on";
const VIRTUAL_KEY_SIZE_HELP: &str = "Key size in logical pixels, 48 to 160";
const VIRTUAL_OPACITY_HELP: &str = "Panel opacity in percent, 20 to 100. Key images stay opaque";
const VIRTUAL_PLACEMENT_HELP: &str = "Dock at a screen edge or float on a workspace";
const VIRTUAL_EDGE_HELP: &str = "Screen edge for docked placement";
const VIRTUAL_X_HELP: &str = "Horizontal distance from the monitor's top-left corner, 0 to 16384 logical pixels. Used for floating placement";
const VIRTUAL_Y_HELP: &str = "Vertical distance from the monitor's top-left corner, 0 to 16384 logical pixels. Used for floating placement";

const DRAFT_EDIT_DESCRIPTION: &str = r##"The first layout edit starts a session draft from the published layout.
Use deck draft publish to save it.

JSON reports newly allocated ids in created (such as created.pageId and
created.controlId), and the next revision in head.catalogRevision. For
control.set_many, created.controlIds lists newly allocated top-level control
ids in write order. created.controlId is the first target's id if newly allocated.
Substitute ids and the current revision for the placeholders below.

Saved profiles and Profile Autoswitch rules

These operations change saved profiles or rules immediately. Supply only
the members shown and see deck profile --help for complete examples.

  profile.create  name, [activate] (default false, first profile goes live).
  profile.create_activate  name. Create and activate the profile.
  profile.audio_starter  name, targets, step (1 to 10). targets are [{name, target}]. Saves an empty profile with a draft of audio controls.
  profile.duplicate  profileId, name, [activate] (default false). Copy the published layout.
  profile.rename  profileId, name.
  profile.move  profileId, index (zero-based position in the profile list).
  profile.remove  profileId, confirm: true. Delete a profile permanently. The command requests and supplies the preview token.
    Omit confirm or set it to false to get a refusal (exit 1).
    The stored default, last profile and read-only bundled profiles are protected.
    JSON gives error.kind refused, error.data.reason protected_profile, and read_only in
    error.data.protectedReasons for a read-only bundled profile.
    When a removable profile is live, the default profile's first page takes its place.
    The preview identifies each affected Switch Profile key. The keys switch to the
    default afterwards. Keys on the default profile instead need a new target.
    Deletion and the changes to these keys cannot be undone.
  context.enable  enabled (true or false).
  context.default  profileId.
  context.rule.add  rule {name, applicationClass, profileId, [enabled], [priority], [workspace]}.
  context.rule.update  rule {id, name, applicationClass, profileId, [enabled], [priority], [workspace]}.
  context.rule.remove  ruleId.

Layout edits

Each layout operation in this list takes profileId. Rows marked (live)
also work with deck live edit. Members in brackets are optional. Supply one
JSON object with the members for that row. If a member appears twice, the
last value wins.

  page.create (live)  [name], [touchStrip]. Append a page. Omit name for Page N.
  page.rename (live)  pageId, name (up to 256 characters on one line). Use null or empty for Page N.
  page.remove (live)  pageId, confirm: true. Deletes the page and its controls. The first page is protected.
  page.duplicate (live)  pageId, [name]. Copy after the source. Name defaults to the source name.
  page.move (live)  pageId, index. Move to a zero-based position in the page list.
  page.set_appearance (live)  pageId, target, appearance. Targets are keys and touch_strip.
  page.clear_appearance (live)  pageId, target (keys or touch_strip). Remove the page background.
  control.set (live)  pageId, kind, index, control. Set or replace a slot.
  control.set_many (live)  writes. Exactly two objects with pageId, kind, index and control.
  control.clear (live)  pageId, kind, index, confirm: true. Clear a slot.
  control.move (live)  controlId, pageId, kind, index. Move to an empty slot.
  control.copy (live)  controlId, pageId, kind, index, [source]. Copy to an empty slot.
  control.set_inherit_background (live)  pageId, kind: dial, index, inherit (true or false).
  infobar.copy_to_pages (live)  pageId. Replace the Infobar on every other page.
  page.copy_touch_strip_to_pages (live)  pageId. Replace the strip background on every other page.
  unplaced.remove (live)  controlId, confirm: true. Delete a control from the unplaced list.
  draft.undo (live)  No other members. Move back in the edit history.
  draft.redo (live)  No other members. Move forward in the edit history.
  draft.discard (draft only)  No other members. Drop the current draft into undo history.
  draft.reflow (draft only)  No other members. Fit pages to the deck geometry and keep overflow unplaced.
  draft.restore (draft only)  historyId, confirm: true. Restore a live or draft entry against the current published revision.

Confirmations

For page.remove, control.clear, unplaced.remove and draft.restore, omitting
confirm gives an invalid parameter error (exit 1). Use confirm: false for a
confirmation refusal (exit 1). See Saved profiles above for profile.remove.

Control fields

Use deck authoring show --json to find the ids and editing layouts. Match
kind key, dial or infobar with control.controller Keypad, Encoder or Neo,
respectively. Slot index starts at 0 (up to 255) and must fit the deck.
Page names are up to 256 characters on one line.
Infobar uses index 0. Use deck action --json to find an installed plugin's
id in plugins[].plugin and its action UUID in plugins[].actions[].uuid.
Set control.action to {plugin, uuid} and set control.controller.
Use control.settings for action options. See deck action --help for every
built-in action's settings. Omit settings for an empty object.
Set title and image in each control.states[] object. For image, use
icons[].glyph when present or icons[].asset from deck icon list --json.
For your own image, use asset.asset from deck asset import --json.
An unresolved asset: or glyph: image reference is refused on write. In JSON,
error.data.state is missing_resources and error.data.path locates the reference.
Supply 1 to 16 states or omit states for the action defaults.
Use control.initialState to choose an existing state, starting at 0 (default).
Use control.gestures.hold or control.gestures.doublePress with
{kind: "choice", choice, settings?} for a provider choice, or
{kind: "action", control} for a nested control. Use control.children for
container steps, and control.dialBank.members for Dial Stack members.
For Key Logic, add a container object to each child in control.children.
Use slot single (single press), double (double press) or hold (long press).
For Action Trigger, use slot rotate_ccw (turn left), press (dial press)
or rotate_cw (turn right). Use each slot at most once per parent.
Each nested control uses the same fields as control. Built-in provider gesture
choice ids are listed under the action in deck action --help.
A state's backgroundColour accepts "themed", "transparent" or a plate
such as {"plate":{"role":"key_ground"}} or {"plate":"#rrggbb"}.

Moving and copying controls

For control.set_many, the writes must address different slots and the
first control must be an object. A null second control moves the existing
source only if the resulting first slot contains the same control id and
action (plugin and uuid). To move to an empty slot, use the source action
as the first control. To move into a container, give the source id and
action on a direct child or Dial Stack member in the first control.
For control.copy, an optional source {deviceId, profileId} for a different
profile or deck reads controlId from that profile's published layout.
Otherwise controlId is read in the target layout.
Page backgrounds

Use touch_strip for the edit operation target. Use touchStrip as the
page.create member or deck page appearance argument. The page stores
this background in appearance.touchStrip. The background object
takes optional fit (fill, fit, stretch, tile or center, default fill) and
background (a hex colour, default black). Use asset for an imported image,
or sourceId on a touch strip for a built-in pattern (grid, dither, ramp,
scanlines, dotmatrix, tiles, hatch, bricks, stars, synthgrid or follow).
Supply only one of asset and sourceId. Use deck icon list or deck asset
import for image references.

Alternate operation names

These use the same members as their corresponding operations.
  page.appearance.set -> page.set_appearance
  page.appearance.clear -> page.clear_appearance
  control.background.inherit -> control.set_inherit_background

Parameter examples

Supply complete parameter objects like these.
  control.set --params '{"profileId":"PROFILE_ID","pageId":"PAGE_ID","kind":"key","index":0,"control":{"action":{"plugin":"com.example.plugin","uuid":"com.example.plugin.action"},"controller":"Keypad","settings":{}}}'
  control.clear --params '{"profileId":"PROFILE_ID","pageId":"PAGE_ID","kind":"key","index":0,"confirm":true}'
  page.create --params '{"profileId":"PROFILE_ID","name":"Studio"}'
  page.rename --params '{"profileId":"PROFILE_ID","pageId":"PAGE_ID","name":"Studio"}'
  page.remove --params '{"profileId":"PROFILE_ID","pageId":"PAGE_ID","confirm":true}'

Use deck profile audio-starter --help to build an audio starter with named
audio targets. The JSON profile.audio_starter operation requires step. The
dedicated deck profile audio-starter command defaults to 5 percentage points.
The JSON rule defaults are enabled true, priority 0 and any workspace.
deck context rule add defaults to priority 100. deck context rule update
requires --priority."##;

const LIVE_EDIT_DESCRIPTION: &str = "\
Validate and publish one operation on the live profile in one step.
Get its id from collection.liveProfileId in deck authoring show --json.
That id is the target even when a plugin or Profile Autoswitch is showing
another profile.

Use deck draft edit --help for the JSON members and parameter examples.
For page appearance, use touch_strip as the operation target and read
appearance.touchStrip in page JSON. page.create accepts a touchStrip member.
Each operation takes profileId. JSON replies give the next revision in
head.catalogRevision. For control.set_many, created.controlIds lists newly
allocated top-level control ids in write order. created.controlId is the first
target's id if newly allocated. Unresolved image references are refused on write.

Live undo and redo are refused whenever profiles[].session.draft in
deck authoring show --json is non-null, even if every draft edit was undone.
Publish or discard the draft before retrying. Live undo and redo use only
live history entries. A live edit that changes the
published layout makes an existing draft stale. When profiles[].session.stale
is true, publishing is refused. Use deck draft discard to drop that draft.

Live operations

  page.create
  page.rename
  page.remove
  page.duplicate
  page.move
  page.set_appearance
  page.clear_appearance
  control.set
  control.set_many
  control.clear
  control.move
  control.copy
  control.set_inherit_background
  infobar.copy_to_pages
  page.copy_touch_strip_to_pages
  unplaced.remove
  draft.undo
  draft.redo

Alternate names use the same members as their corresponding operations.
  page.appearance.set -> page.set_appearance
  page.appearance.clear -> page.clear_appearance
  control.background.inherit -> control.set_inherit_background";

pub(crate) static DECK_DEVICE: Node = Node::group(
    "deck.device",
    "device",
    Some("Manage physical and virtual deck devices"),
    "deck_device_op",
    &[
        &DECK_DEVICE_LIST,
        &DECK_DEVICE_STATUS,
        &DECK_DEVICE_RENAME,
        &DECK_DEVICE_REMOVE,
        &DECK_DEVICE_RESET,
        &DECK_DEVICE_VIRTUAL,
        &DECK_DEVICE_INPUT,
        &DECK_DEVICE_SLEEP_AFTER,
        &DECK_DEVICE_SCREENSAVER,
        &DECK_DEVICE_SWIPE,
        &DECK_DEVICE_SLEEP,
        &DECK_DEVICE_WAKE,
        &DECK_DEVICE_FLASH,
        &DECK_DEVICE_BACKUP,
    ],
)
.described(
    "\
List remembered devices, check their display state and change their settings.
Use the exact member the command asks for from deck device list --json.
A physical deck has a hardware serial and a separate saved device id.
On a virtual deck, serial and deviceId contain the same lowercase hyphenated UUID.",
)
.examples(&[
    "myxstream deck device list --json",
    "myxstream deck device status DECK1",
]);

pub(crate) static DECK_DEVICE_LIST: Node = Node::leaf(
    "deck.device.list",
    "list",
    Some("List remembered devices, connected or offline"),
    &[],
)
.described(
    "\
List the catalogue revision and one row per device with its id, name, serial,
connection state and descriptor. JSON uses the top-level catalogRevision and
devices[] with deviceId, serial, name, connected, prepared and virtual.
Use deck context show for focus history.",
)
.examples(&["myxstream deck device list --json"]);

pub(crate) static DECK_DEVICE_STATUS: Node = Node::leaf(
    "deck.device.status",
    "status",
    Some("Show a device's hardware and display status"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Show the display state, brightness and sleep settings for one remembered deck,
including an offline deck. JSON prints the device row with capabilities,
settings, display, deployment and the current context decision. With Profile
Autoswitch disabled, context.applicationClass and context.workspace are empty.
Use deck context show for focus history.",
)
.examples(&["myxstream deck device status DECK1 --json"]);

pub(crate) static DECK_DEVICE_RENAME: Node = Node::leaf(
    "deck.device.rename",
    "rename",
    Some("Rename a remembered device"),
    &[
        Arg::positional("device_id").help(DEVICE_ID_HELP),
        Arg::positional("name").help(DEVICE_NAME_HELP),
    ],
)
.described(
    "\
Change the name shown for the device, including when it is offline.
JSON prints the updated device under device.",
)
.examples(&["myxstream deck device rename DEVICE_ID 'Studio Deck'"]);

pub(crate) static DECK_DEVICE_REMOVE: Node = Node::leaf(
    "deck.device.remove",
    "remove",
    Some("Delete a device, its profiles and its settings. This cannot be undone"),
    &[
        Arg::positional("device_id").help(DEVICE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
        Arg::flag(&["--confirm"], "confirm")
            .help("Confirm deletion of the saved device and its configuration"),
    ],
)
.described(
    "\
Disconnect a physical deck before removing it. A virtual deck can be removed
while connected. This deletes the remembered device, its profiles, drafts,
history and settings. Save a device backup first if you need to restore them.
Omit --confirm to get a refusal with exit 1. The command runs without prompting.
A successful JSON result carries the new catalogRevision.",
)
.examples(&[
    "myxstream deck device remove DEVICE_ID --revision 7 --confirm",
    "myxstream deck device remove DEVICE_ID --revision 7 --confirm --json",
]);

pub(crate) static DECK_DEVICE_RESET: Node = Node::leaf(
    "deck.device.reset",
    "reset",
    Some("Delete a deck's profiles and reset its settings. This cannot be undone"),
    &[
        Arg::positional("device_id").help(DEVICE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
        Arg::flag(&["--confirm"], "confirm")
            .help("Confirm deletion of profiles and reset of this device's settings"),
    ],
)
.described(
    "\
Return a supported device to setup. A physical deck must be connected.
Reset deletes profiles, drafts, undo and redo history, and device-specific
context rules and settings. The same device id and serial remain. A virtual
deck keeps its name and window settings. Save a device backup first if you
need to restore the saved configuration.
Omit --confirm to get a refusal with exit 1. The command runs without prompting.
JSON returns device and the new catalogRevision.",
)
.examples(&["myxstream deck device reset DEVICE_ID --revision 7 --confirm"]);

pub(crate) static DECK_DEVICE_VIRTUAL: Node = Node::group(
    "deck.device.virtual",
    "virtual",
    Some("Create and manage on-screen virtual decks"),
    "deck_device_virtual_op",
    &[
        &DECK_DEVICE_VIRTUAL_CREATE,
        &DECK_DEVICE_VIRTUAL_LIST,
        &DECK_DEVICE_VIRTUAL_UPDATE,
        &DECK_DEVICE_VIRTUAL_RESHAPE,
        &DECK_DEVICE_VIRTUAL_REMOVE,
    ],
)
.described(
    "\
These commands manage the saved deck and its window settings. Use the
top-level virtual-deck command to show, hide, toggle or stop the window.

1. Read catalogRevision from myxstream deck device list --json. Create a deck
   with a name, a grid, the revision and the desktop output name.
2. Read its id with myxstream deck device virtual list --json.
3. Use myxstream deck authoring init with that id as the serial and a fresh
   revision to prepare it for profiles. Use myxstream virtual-deck show with
   the id to open its window.",
)
.examples(&["myxstream deck device virtual list --json"]);

/// Docked or floating; there is no fill placement.
const PLACEMENTS: &[&str] = &["docked", "floating"];
const EDGES: &[&str] = &["top", "bottom", "left", "right"];

pub(crate) static DECK_DEVICE_VIRTUAL_CREATE: Node = Node::leaf(
    "deck.device.virtual.create",
    "create",
    Some("Create an on-screen virtual deck"),
    &[
        Arg::positional("name").help(DEVICE_NAME_HELP),
        Arg::option(&["--grid"], "grid").metavar("CxR").required().help("Grid as CxR (columns x rows), with a lowercase x and no spaces. Each dimension is 1 to 8, with at most 36 keys"),
        Arg::option(&["--key-size"], "key_size").int().metavar("N").help(VIRTUAL_KEY_SIZE_HELP),
        Arg::option(&["--opacity"], "opacity").int().metavar("P").help(VIRTUAL_OPACITY_HELP),
        Arg::option(&["--placement"], "placement").choices(PLACEMENTS).help(VIRTUAL_PLACEMENT_HELP),
        Arg::option(&["--edge"], "edge").choices(EDGES).help(VIRTUAL_EDGE_HELP),
        Arg::option(&["--monitor"], "monitor").metavar("MONITOR").required().help(DesktopText::VIRTUAL_MONITOR_HELP),
        Arg::option(&["--workspace"], "workspace").metavar("WORKSPACE").help(DesktopText::VIRTUAL_WORKSPACE_HELP),
        Arg::option(&["--x"], "x").int().metavar("X").help(VIRTUAL_X_HELP),
        Arg::option(&["--y"], "y").int().metavar("Y").help(VIRTUAL_Y_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Create a keys-only deck without profiles. --monitor is required for both placements.
A docked deck uses --edge and appears on every workspace of that monitor.
A floating deck needs --workspace on that monitor and uses --x and --y.
myxstream lists saved placement names in settings.virtual.monitor and
settings.virtual.workspace from deck device virtual list --json. Use the
desktop to discover available monitors and workspaces.
Defaults are docked at the bottom, key size 96, opacity 100 and x/y 0.
Use deck authoring init for profiles and virtual-deck show for the window.
JSON returns the new id in device.deviceId and the new catalogRevision.")
.examples(&[
    "myxstream deck device virtual create 'Studio Deck' --grid 4x2 --monitor MONITOR --revision 7 --json",
    "myxstream deck device virtual create 'Studio Deck' --grid 4x2 --monitor MONITOR --placement floating --workspace 2 --x 40 --y 80 --revision 7",
]);

pub(crate) static DECK_DEVICE_VIRTUAL_LIST: Node = Node::leaf(
    "deck.device.virtual.list",
    "list",
    Some("List saved virtual decks"),
    &[],
)
.described(
    "\
Print the device id and name separated by a tab. JSON is an array of device
rows with deviceId, serial, name and settings.virtual, among other members.",
)
.examples(&["myxstream deck device virtual list --json"]);

pub(crate) static DECK_DEVICE_VIRTUAL_UPDATE: Node = Node::leaf(
    "deck.device.virtual.update",
    "update",
    Some("Change a virtual deck's window settings"),
    &[
        Arg::positional("device_id").help(VIRTUAL_ID_HELP),
        Arg::option(&["--key-size"], "key_size").int().metavar("N").help(VIRTUAL_KEY_SIZE_HELP),
        Arg::option(&["--opacity"], "opacity").int().metavar("P").help(VIRTUAL_OPACITY_HELP),
        // Deckd refuses floating with no workspace sent or stored.
        Arg::option(&["--placement"], "placement")
            .choices(PLACEMENTS).help(VIRTUAL_PLACEMENT_HELP),
        Arg::option(&["--edge"], "edge").choices(EDGES).help(VIRTUAL_EDGE_HELP),
        Arg::option(&["--monitor"], "monitor").metavar("MONITOR").help(DesktopText::VIRTUAL_MONITOR_HELP),
        Arg::option(&["--workspace"], "workspace").metavar("WORKSPACE").help(DesktopText::VIRTUAL_WORKSPACE_HELP),
        Arg::option(&["--x"], "x").int().metavar("X").help(VIRTUAL_X_HELP),
        Arg::option(&["--y"], "y").int().metavar("Y").help(VIRTUAL_Y_HELP),
    ],
)
.described("\
Supply at least one setting. Omitted options keep their stored values.
A docked deck uses --edge and appears on every workspace of its monitor.
A floating deck uses --workspace, --x and --y. To switch to floating, give
--workspace unless one is already stored. Use the desktop to discover available monitors and workspaces. Read saved
names from settings.virtual.monitor and settings.virtual.workspace in
deck device virtual list --json. Use reshape to change the grid.
JSON prints the updated device under device.")
.examples(&[
    "myxstream deck device virtual update DEVICE_ID --placement floating --monitor MONITOR --workspace 2 --x 40 --y 80",
    "myxstream deck device virtual update DEVICE_ID --key-size 80 --opacity 90",
]);

pub(crate) static DECK_DEVICE_VIRTUAL_RESHAPE: Node = Node::leaf(
    "deck.device.virtual.reshape",
    "reshape",
    Some("Change a virtual deck grid and clear draft undo and redo history"),
    &[
        Arg::positional("device_id").help(VIRTUAL_ID_HELP),
        Arg::option(&["--columns"], "columns")
            .int()
            .metavar("C")
            .required()
            .help("Key columns, 1 to 8"),
        Arg::option(&["--rows"], "rows")
            .int()
            .metavar("R")
            .required()
            .help("Key rows, 1 to 8"),
    ],
)
.described(
    "\
Both dimensions are required and the grid can have at most 36 keys. Controls
keep their row and column. Shrinking is refused if a control would fall outside
the new grid or while a key is held. A change clears undo and redo history
for any open draft. The command reads the current catalogue revision for you.
With --json, read the new catalogRevision and the updated device.
If a control blocks a shrink, the plain pageIndex, column and row start at 0.
In JSON, error.data.pageIndex, column and row start at 1.",
)
.examples(&["myxstream deck device virtual reshape DEVICE_ID --columns 4 --rows 3"]);

pub(crate) static DECK_DEVICE_VIRTUAL_REMOVE: Node = Node::leaf(
    "deck.device.virtual.remove",
    "remove",
    Some("Delete a virtual deck, its profiles and its settings. This cannot be undone"),
    &[
        Arg::positional("device_id").help(VIRTUAL_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
        Arg::flag(&["--confirm"], "confirm")
            .help("Confirm deletion of the virtual deck and its saved configuration"),
    ],
)
.described(
    "\
Delete the saved virtual deck, its window settings, profiles, drafts and
history, including while it is connected. Use the virtual id from the list.
An offline physical device id also works here and deletes that device.
Omit --confirm to get a refusal with exit 1. Use
virtual-deck hide or stop to close the window and keep the saved deck.
A successful JSON result carries the new catalogRevision.",
)
.examples(&[
    "myxstream deck device virtual remove DEVICE_ID --revision 7 --confirm",
    "myxstream deck device virtual remove DEVICE_ID --revision 7 --confirm --json",
]);

pub(crate) static DECK_DEVICE_INPUT: Node = Node::leaf(
    "deck.device.input",
    "input",
    Some("Send key input to a virtual deck"),
    &[
        Arg::positional("device_id").help(VIRTUAL_ID_HELP),
        Arg::positional("kind").choices(&["key"]).help("Control kind. Virtual decks accept key"),
        Arg::positional("index").int().help("Zero-based key position, 0 to 255 and within the grid. Count left to right, then top to bottom"),
        Arg::flag(&["--press"], "press").help("Send one key-down event"),
        Arg::flag(&["--release"], "release").help("Send one key-up event"),
        Arg::flag(&["--tap"], "tap").help("Send key down then up in a single request unless --hold is given"),
        Arg::option(&["--hold"], "hold").int().metavar("MS").help("Non-negative milliseconds between down and up. Only with --tap. Omit to send both in one request"),
    ],
)
.exclusive(&[Exclusive::required(&["press", "release", "tap"])])
.described("\
Choose exactly one of --press, --release and --tap. Key inputs run the same
actions and gestures as on the deck. The daemon releases held keys when the
connection closes, so use --tap --hold to hold a key across a delay.
With --json, read revision and accepted (number of events in the last reply).
For a held tap, this is the release reply.")
.examples(&[
    "myxstream deck device input DEVICE_ID key 0 --tap",
    "myxstream deck device input DEVICE_ID key 0 --tap --hold 500",
]);

pub(crate) static DECK_DEVICE_SLEEP_AFTER: Node = Node::leaf(
    "deck.device.sleep-after",
    "sleep-after",
    Some("Set when a physical deck display goes to sleep"),
    &[Arg::positional("serial").help(SERIAL_HELP), Arg::positional("minutes").int().help("Idle minutes: 10, 15, 20, 25, 30 or 60. Use 0 to disable sleep or -1 to sleep when the desktop locks")],
)
.described("\
Set idle sleep or sleep on desktop lock for a physical deck with a display.
The screensaver timeout may shorten so it runs before idle sleep.
With --json, read revision and device.settings.sleepAfterMinutes, sleepOnLock and screensaver.")
.examples(&[
    "myxstream deck device sleep-after DECK1 15",
    "myxstream deck device sleep-after DECK1 -1",
]);

pub(crate) static DECK_DEVICE_SCREENSAVER: Node = Node::group(
    "deck.device.screensaver",
    "screensaver",
    Some("Manage a physical deck's idle screensaver"),
    "deck_device_screensaver_op",
    &[
        &DECK_DEVICE_SCREENSAVER_SHOW,
        &DECK_DEVICE_SCREENSAVER_SET,
        &DECK_DEVICE_SCREENSAVER_CLEAR,
    ],
)
.described(
    "\
Set a still image or the built-in branding on a physical deck with a display.
Use show to check the policy and clear to reset it. If both idle timers are
set, the screensaver is displayed before the display sleeps.",
)
.examples(&["myxstream deck device screensaver show DECK1 --json"]);

pub(crate) static DECK_DEVICE_SCREENSAVER_SHOW: Node = Node::leaf(
    "deck.device.screensaver.show",
    "show",
    Some("Show the screensaver and idle sleep settings"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Show the display state and the idle sleep and screensaver settings.
JSON includes displayState, sleepAfterMinutes, screensaver and the current catalogue revision in inventoryRevision.",
)
.examples(&["myxstream deck device screensaver show DECK1 --json"]);

pub(crate) static DECK_DEVICE_SCREENSAVER_SET: Node = Node::leaf(
    "deck.device.screensaver.set",
    "set",
    Some("Enable and configure the screensaver"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("minutes")
            .int().help("Idle minutes before display: 0, 5, 10, 15, 20, 25 or 30. Zero prevents idle display"),
        Arg::option(&["--asset"], "asset")
            .metavar("ASSET").help("Image reference asset:<sha256> from asset.asset in deck asset import --json. Omit for branding or use --image"),
        Arg::option(&["--image"], "image")
            .metavar("IMAGE").help("Still PNG, JPEG or WebP up to 8 MiB. Omit for branding or use --asset"),
        Arg::option(&["--fit"], "fit")
            .choices(&["fill", "fit", "stretch", "tile", "center"])
            .default_str("fit").help("Image fit. Default is fit, which shows the whole image"),
        // The default (black, `#` + six zeros) is a colour literal, which
        // belongs in the token-mapping module, so the
        // tree declares no default here and the owning leaf applies it.
        Arg::option(&["--background"], "background").metavar("BACKGROUND").help("Fill colour as # followed by six hexadecimal digits. Defaults to black"),
    ],
)
.exclusive(&[Exclusive::optional(&["asset", "image"])])
.described("\
Use --asset for an imported image or --image to import a local still image.
Omit both to use the built-in branding. If the screensaver timeout would
reach or exceed a positive idle sleep timeout, the sleep timeout increases.
Use deck asset import --help for image limits. An unresolved --asset value
is refused when saving the settings.")
.examples(&[
    "myxstream deck device screensaver set DECK1 5",
    "myxstream deck device screensaver set DECK1 5 --image ~/Pictures/studio.png --fit fill",
]);

pub(crate) static DECK_DEVICE_SCREENSAVER_CLEAR: Node = Node::leaf(
    "deck.device.screensaver.clear",
    "clear",
    Some("Delete the custom screensaver settings"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Disable the screensaver and restore its default policy, including its
image and fit settings. Applies immediately without prompting.",
)
.examples(&["myxstream deck device screensaver clear DECK1"]);

pub(crate) static DECK_DEVICE_SWIPE: Node = Node::leaf(
    "deck.device.swipe",
    "swipe",
    Some("Turn touch-strip page navigation on or off"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("state")
            .choices(&["on", "off"])
            .help("Use on to let touch-strip swipes change pages or off to disable them"),
    ],
)
.described(
    "\
Apply to a deck with a touch strip, such as the Stream Deck Plus. Read the
current setting in settings.swipeChangesPage from deck device status --json.
With --json, read revision and device.settings.swipeChangesPage from the update.",
)
.examples(&["myxstream deck device swipe DECK1 on"]);

pub(crate) static DECK_DEVICE_SLEEP: Node = Node::leaf(
    "deck.device.sleep",
    "sleep",
    Some("Put a connected physical deck display to sleep now"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Sleep the display immediately. Use sleep-after to set an idle policy or
wake to turn the display back on.
With --json, read revision, device.deviceId and device.display.state.
Use deck context show for focus history.",
)
.examples(&["myxstream deck device sleep DECK1"]);

pub(crate) static DECK_DEVICE_WAKE: Node = Node::leaf(
    "deck.device.wake",
    "wake",
    Some("Wake a connected physical deck display now"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described("Wake the display immediately. With --json, read revision, device.deviceId and device.display.state.
Use deck context show for focus history.")
.examples(&["myxstream deck device wake DECK1"]);

pub(crate) static DECK_DEVICE_FLASH: Node = Node::leaf(
    "deck.device.flash",
    "flash",
    Some("Flash a connected physical deck to identify it"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Pulse the display for three seconds, then restore its previous state.
Use this to match a physical deck to its serial.
With --json, read revision, deviceId, durationMs and brightness (temporary hardware percent).",
)
.examples(&["myxstream deck device flash DECK1"]);

pub(crate) static DECK_DEVICE_BACKUP: Node = Node::group(
    "deck.device.backup",
    "backup",
    Some("Create, inspect or restore a device backup"),
    "deck_device_backup_op",
    &[
        &DECK_DEVICE_BACKUP_CREATE,
        &DECK_DEVICE_BACKUP_INSPECT,
        &DECK_DEVICE_BACKUP_RESTORE,
    ],
)
.described(
    "\
A device backup contains the saved settings, published profiles and images
they use, plus any included plugin-wide settings. Session drafts, undo
history and executable plugin packages are excluded.

1. Write a new .myxbackup file with deck device backup create.
2. Use deck device backup inspect with the target deck and review compatibility
   and any plugin settings that may be replaced.
3. Read inspection.catalogRevision from the JSON inspection and restore with
   that revision and --confirm.",
)
.examples(&["myxstream deck device backup inspect DECK1 ~/Backups/studio.myxbackup --json"]);

pub(crate) static DECK_DEVICE_BACKUP_CREATE: Node = Node::leaf(
    "deck.device.backup.create",
    "create",
    Some("Back up a deck and its published profiles"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("path")
            .help("New local file to write. Its parent directory must exist. Use .myxbackup to identify the format. Any filename is accepted"),
    ],
)
.described(
    "\
Save the complete device settings, published profiles, referenced images
and any included plugin-wide settings. Unpublished drafts and plugin binaries
are excluded. JSON prints the backup summary under summary. A missing or invalid
image blocks the backup. The refusal identifies the image reference and, when
available, the profile, page and control that use it. With --json, read reference,
profileId, pageId and controlId under error.data.",
)
.examples(&["myxstream deck device backup create DECK1 ~/Backups/studio.myxbackup"]);

pub(crate) static DECK_DEVICE_BACKUP_INSPECT: Node = Node::leaf(
    "deck.device.backup.inspect",
    "inspect",
    Some("Check a backup against a target device"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("path").help("Local .myxbackup file made by deck device backup create"),
    ],
)
.described(
    "\
Validate the file without changing the device or plugin settings. The source
and target must have the same deck type. JSON puts compatible, archiveSha256,
catalogRevision and pluginSettings under inspection.",
)
.examples(&["myxstream deck device backup inspect DECK1 ~/Backups/studio.myxbackup --json"]);

pub(crate) static DECK_DEVICE_BACKUP_RESTORE: Node = Node::leaf(
    "deck.device.backup.restore",
    "restore",
    Some("Replace a deck's saved configuration from a backup"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("path").help("Local .myxbackup file made by deck device backup create"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help("Catalogue revision from inspection.catalogRevision in deck device backup inspect --json"),
        Arg::flag(&["--confirm"], "confirm").help("Confirm replacement of the device configuration and any included plugin-wide settings"),
    ],
)
.described("\
Inspect the file again and restore it only when compatible. This replaces
the device settings and published profiles, discards its draft sessions and
may replace included plugin-wide settings across decks. The target keeps its
id, serial and hardware type. Review any settings warning with deck device backup inspect.
Omitting --confirm refuses the restore with exit 1. Run deck device backup inspect for a preview.
JSON success gives result and notices. In result, read catalogRevision for the new revision,
then pluginSettingsRestored,
pluginSettingsReplaced and pluginSettingsFailed. notices is {} unless the backup
contains plugin settings. Then notices contains warning and affectedPlugins, with
each plugin's id and label when known. On refusal these members go in error.data.")
.examples(&[
    "myxstream deck device backup restore DECK1 ~/Backups/studio.myxbackup --revision 7 --confirm --json",
]);

pub(crate) static DECK_AUTHORING: Node = Node::group(
    "deck.authoring",
    "authoring",
    Some("Set up a deck or inspect its profiles and drafts"),
    "deck_authoring_op",
    &[&DECK_AUTHORING_INIT, &DECK_AUTHORING_SHOW],
)
.described(
    "\
Set up an unprepared deck before creating profiles. Use show for current
profile, page and control ids, draft status, and the catalogue revision.
Copy the profile, page and control ids from show --json. They have 32
lowercase hex characters. Display names are labels.
See myxstream deck --help for how draft, published and live layouts relate.

1. Find the serial and prepared flag in myxstream deck device list --json.
2. If prepared is false, use deck authoring init with the current catalogue revision.
3. Use deck authoring show --json before an edit to look up ids and the revision.",
)
.examples(&["myxstream deck authoring show DECK1 --json"]);

pub(crate) static DECK_AUTHORING_INIT: Node = Node::leaf(
    "deck.authoring.init",
    "init",
    Some("Prepare a deck for deck profiles"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Run once for a supported device whose prepared flag is false. This sets up
an empty collection of deck profiles and does nothing if it already exists.
Next create a deck profile with deck profile create. JSON returns the new
catalogue revision in head.catalogRevision.",
)
.examples(&["myxstream deck authoring init DECK1 --revision 7 --json"]);

pub(crate) static DECK_AUTHORING_SHOW: Node = Node::leaf(
    "deck.authoring.show",
    "show",
    Some("Show a deck's profiles, drafts and deployment"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Human output summarises the deck, its live selection and deployment, with
per-profile revisions, page and control counts, unplaced controls and undo
and redo availability. JSON prints the full layouts and editing sessions.

Use catalogRevision for --revision, profiles[].id for a profile id, and
profiles[].layout.pages[].id for a published page id. For draft edits, use
profiles[].session.draft.pages[] when session.draft exists, otherwise use
layout.pages[]. Page rows contain keys[], dials[] and, on supported decks,
infobar. Use the assigned control's id for a move or copy. Find unplaced
controls under unplaced[].control in the same layout. History ids come from
profiles[].session.undo[].historyId and profiles[].session.redo[].historyId.
Read collection.selectedProfileId for the editing selection and
collection.liveProfileId and collection.livePageId for the live pair.
If collection is null, prepare the deck with deck authoring init.
Invalid controls have an invalid member with its reason and path. Use deck key clear
or deck dial clear for a key or dial. For the Infobar, run deck draft edit or
deck live edit with a control.clear operation, kind infobar and index 0.",
)
.examples(&["myxstream deck authoring show DECK1 --json"]);

pub(crate) static DECK_DRAFT: Node = Node::group(
    "deck.draft",
    "draft",
    Some("Edit a draft and publish it when ready"),
    "deck_draft_op",
    &[
        &DECK_DRAFT_EDIT,
        &DECK_DRAFT_UNDO,
        &DECK_DRAFT_REDO,
        &DECK_DRAFT_DISCARD,
        &DECK_DRAFT_REFLOW,
        &DECK_DRAFT_PUBLISH,
    ],
)
.described(
    "\
A draft is a session copy of a deck profile. The first layout edit starts it
from the published layout. Drafts are lost when the daemon restarts.
Use the generated profile, page and control ids from deck authoring show
--json. Ids are 32 lowercase hex characters. Display names are labels.

1. Read catalogRevision from deck authoring show --json.
2. Use deck draft edit --help to choose an operation and supply its JSON members.
3. Use deck draft publish to save the draft. Add --activate to select the profile.
   After a change, get the new catalogRevision before the next write.",
)
.examples(&["myxstream deck draft publish DECK1 PROFILE_ID --revision 7"]);

pub(crate) static DECK_DRAFT_EDIT: Node = Node::leaf(
    "deck.draft.edit",
    "edit",
    Some("Apply one operation to a deck profile draft"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("operation").help("Operation name from the list above"),
        Arg::option(&["--params"], "params")
            .metavar("PARAMS").help("One UTF-8 JSON object with the operation members, up to 1 MiB"),
        Arg::option(&["--params-file"], "params_file")
            .metavar("PARAMS_FILE").help("Readable regular file with one UTF-8 JSON object, up to 1 MiB. No symlink or automatic tilde expansion"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.exclusive(&[Exclusive::required(&["params", "params_file"])])
.described(DRAFT_EDIT_DESCRIPTION)
.with_help_details(deck_action_help::draft_edit_examples);

pub(crate) static DECK_DRAFT_UNDO: Node = Node::leaf(
    "deck.draft.undo",
    "undo",
    Some("Undo the last change in a profile's edit history"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Restore the previous draft history entry as the session draft. If no draft
undo entry exists, leave the draft as it is. A recovered draft is stale if the
published revision has advanced, even if the published layout has returned to
the same content. See the modes in deck history list.",
)
.examples(&["myxstream deck draft undo DECK1 PROFILE_ID --revision 7 --json"]);

pub(crate) static DECK_DRAFT_REDO: Node = Node::leaf(
    "deck.draft.redo",
    "redo",
    Some("Redo the last undone change in a profile's edit history"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Restore the next draft history entry as the session draft. If no draft redo
entry exists, leave the draft as it is. A new draft edit clears draft redo history.",
)
.examples(&["myxstream deck draft redo DECK1 PROFILE_ID --revision 7 --json"]);

pub(crate) static DECK_DRAFT_DISCARD: Node = Node::leaf(
    "deck.draft.discard",
    "discard",
    Some("Discard a profile's unpublished draft without prompting"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Drop the session draft and return editing to the published layout.
The discarded draft goes into session undo history, so deck draft undo can
recover it while that entry is available. Session history is lost when the
daemon restarts.",
)
.examples(&["myxstream deck draft discard DECK1 PROFILE_ID --revision 7"]);

pub(crate) static DECK_DRAFT_REFLOW: Node = Node::leaf(
    "deck.draft.reflow",
    "reflow",
    Some("Fit a draft's pages to the deck's current grid"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Pads or trims the draft's pages to the current device geometry. Controls
outside the available slots go to the draft's unplaced list. Use deck
unplaced list to find them before publishing.",
)
.examples(&["myxstream deck draft reflow DECK1 PROFILE_ID --revision 7 --json"]);

pub(crate) static DECK_DRAFT_PUBLISH: Node = Node::leaf(
    "deck.draft.publish",
    "publish",
    Some("Validate and save a draft as the published profile"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
        Arg::flag(&["--activate"], "activate")
            .help("Also select the published profile. Omit to keep the current selection"),
    ],
)
.described(
    "\
Make the draft the published layout and clear the pending draft. An already
live profile receives the update. With --activate, the profile is also
selected for use on the deck. An update that changes a held control waits
for its release. A stale draft (profiles[].session.stale in deck authoring
show --json) is refused. Use deck draft discard to drop it.
JSON gives the next revision in head.catalogRevision.
Publishing a changed layout adds one live history entry. Use deck live edit
draft.undo or draft.redo to undo or redo the publication.",
)
.examples(&["myxstream deck draft publish DECK1 PROFILE_ID --revision 7 --activate --json"]);

pub(crate) static DECK_LIVE: Node = Node::group(
    "deck.live",
    "live",
    Some("Edit the live deck profile in one step"),
    "deck_live_op",
    &[&DECK_LIVE_EDIT],
)
.described(
    "\
Live edits validate, save and publish one operation at a time. Use draft
edits to review changes before publishing. Get generated profile, page and
control ids from deck authoring show --json. Ids are 32 lowercase hex
characters. Display names are labels. See myxstream deck --help for the
deck profile model.",
)
.examples(&["myxstream deck live edit DECK1 page.rename --revision 7 --params-file ~/draft.json"]);

pub(crate) static DECK_LIVE_EDIT: Node = Node::leaf(
    "deck.live.edit",
    "edit",
    Some("Edit and publish one operation on the live profile"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("operation").help("Operation name from the live list above"),
        Arg::option(&["--params"], "params")
            .metavar("PARAMS").help("One UTF-8 JSON object with the operation members, up to 1 MiB"),
        Arg::option(&["--params-file"], "params_file")
            .metavar("PARAMS_FILE").help("Readable regular file with one UTF-8 JSON object, up to 1 MiB. No symlink or automatic tilde expansion"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.exclusive(&[Exclusive::required(&["params", "params_file"])])
.described(LIVE_EDIT_DESCRIPTION)
.examples(&[
    "myxstream deck live edit DECK1 control.clear --revision 7 --params '{\"profileId\":\"PROFILE_ID\",\"pageId\":\"PAGE_ID\",\"kind\":\"key\",\"index\":0,\"confirm\":true}' --json",
    "myxstream deck live edit DECK1 page.rename --revision 7 --params '{\"profileId\":\"PROFILE_ID\",\"pageId\":\"PAGE_ID\",\"name\":\"Studio\"}' --json",
]);

pub(crate) static DECK_PUBLISHED: Node = Node::group(
    "deck.published",
    "published",
    Some("Select a published deck profile or change page"),
    "deck_published_op",
    &[&DECK_PUBLISHED_SELECT, &DECK_PUBLISHED_PAGE],
)
.described(
    "\
Use deck authoring show --json for catalogRevision and the generated
profile and page ids from the published layout. Ids are 32 lowercase hex
characters. Display names are labels. Select a profile and optionally a
starting page, or change the current page with deck published page.",
)
.examples(&["myxstream deck published select DECK1 PROFILE_ID --revision 7"]);

pub(crate) static DECK_PUBLISHED_SELECT: Node = Node::leaf(
    "deck.published.select",
    "select",
    Some("Select a published deck profile for use"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
        Arg::option(&["--page"], "page")
            .metavar("PAGE").help("Published page id from profiles[].layout.pages[].id in deck authoring show --json. Omit for the current live page of this profile, or its first page when switching"),
    ],
)
.described("\
Select the profile's saved layout and clear a plugin's profile selection.
Profile Autoswitch can still choose the effective profile. JSON gives the
selected profile in collection.selectedProfileId and the current revision
in head.catalogRevision.")
.examples(&[
    "myxstream deck published select DECK1 PROFILE_ID --revision 7 --page PAGE_ID",
]);

pub(crate) static DECK_PUBLISHED_PAGE: Node = Node::leaf(
    "deck.published.page",
    "page",
    Some("Show a page in the published profile the deck is displaying"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("page").help(
            "Published page id from profiles[].layout.pages[].id in deck authoring show --json",
        ),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
With Profile Autoswitch off, change the live page of collection.liveProfileId.
With Autoswitch on, change the page for the current profile choice for this
session, including a plugin's choice. Read deployment.desiredProfileId in
deck device status SERIAL --json. With --json, changed is true when the page
changes and false when unchanged. A session-only change keeps the same catalogue
revision. Read head.catalogRevision for the next write.",
)
.examples(&["myxstream deck published page DECK1 PAGE_ID --revision 7 --json"]);

pub(crate) static DECK_CONTEXT: Node = Node::group(
    "deck.context",
    "context",
    Some("Switch published deck profiles automatically"),
    "deck_context_op",
    &[
        &DECK_CONTEXT_SHOW,
        &DECK_CONTEXT_ENABLE,
        &DECK_CONTEXT_DISABLE,
        &DECK_CONTEXT_DEFAULT,
        &DECK_CONTEXT_RULE,
    ],
)
.described(
    "\
Use Profile Autoswitch to show a published profile based on the focused
window's application class and optionally its workspace. When no rule
matches, show the stored default profile. With no default yet, saving the
collection sets it to the live profile, or the first profile if none is live.
Activating another profile keeps the stored default. Rules must target other
profiles. Read the default in policy.defaultProfileId from deck context show --json.
Use generated profile ids from deck authoring show --json and rule ids
from deck context show --json. Ids are 32 lowercase hex characters.
Display names are labels.
Enabling starts focus history with the application and workspace focused at that
moment, when available. While enabled, device rows include the current class and workspace.

1. Use deck context default to change the fallback if needed. Then use
   deck context enable with a fresh catalogue revision.
2. Focus the application on the workspace you want to match. Use
   myxstream deck context show DECK1 --json to read decision.applicationClass
   and decision.workspace. If running in a terminal, delay the command and
   focus the target window before it runs.
3. Use deck context rule add to map the application to another published
   profile. Check the chosen profile and reason with deck context show.",
)
.examples(&[
    "myxstream deck context show DECK1 --json",
    "myxstream deck context enable DECK1 --revision 7",
]);

pub(crate) static DECK_CONTEXT_SHOW: Node = Node::leaf(
    "deck.context.show",
    "show",
    Some("Show Profile Autoswitch rules and the current decision"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Show the saved rules, fallback profile, current decision and effective profile.
While Autoswitch is enabled, plain output shows the observed window class and
workspace when available and the latest transition when there is one. With
--json, transitions contains up to ten transitions, oldest first.
With Autoswitch disabled, plain output shows no observed focus or transition.
In JSON, decision.available is false, decision.applicationClass and
decision.workspace are empty strings, and transitions is empty.
JSON gives revision (the current catalogRevision), rule ids in policy.rules[].id,
the fallback in policy.defaultProfileId and the effective profile in
decision.effectiveProfileId. A self-focus decision can include decision.lastRuleId.
An unknown or unprepared device is refused with exit 1.",
)
.examples(&["myxstream deck context show DECK1 --json"]);

pub(crate) static DECK_CONTEXT_ENABLE: Node = Node::leaf(
    "deck.context.enable",
    "enable",
    Some("Enable automatic profile switching"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Check the current desktop context and switch to the matching published
profile. When the context is available and no rule matches, show the stored
default from policy.defaultProfileId in deck context show --json. When focus is
available, this adds the first entry to focus history.",
)
.examples(&["myxstream deck context enable DECK1 --revision 7"]);

pub(crate) static DECK_CONTEXT_DISABLE: Node = Node::leaf(
    "deck.context.disable",
    "disable",
    Some("Disable automatic profile switching"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Return the deck to the live profile and page and keep the rules and
default profile for the next time switching is enabled.",
)
.examples(&["myxstream deck context disable DECK1 --revision 7"]);

pub(crate) static DECK_CONTEXT_DEFAULT: Node = Node::leaf(
    "deck.context.default",
    "default",
    Some("Set the fallback profile and permanently delete rules that target it"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Set the profile to show when no enabled rule matches. Read the current
default in policy.defaultProfileId from deck context show --json. The deck
stores a default automatically once it has profiles and keeps it when
another profile is activated. Rules must target other profiles. This
command deletes rules targeting the new default without prompting.",
)
.examples(&["myxstream deck context default DECK1 PROFILE_ID --revision 7"]);

pub(crate) static DECK_CONTEXT_RULE: Node = Node::group(
    "deck.context.rule",
    "rule",
    Some("Manage application and workspace matching rules"),
    "deck_context_rule_op",
    &[
        &DECK_CONTEXT_RULE_ADD,
        &DECK_CONTEXT_RULE_UPDATE,
        &DECK_CONTEXT_RULE_REMOVE,
    ],
)
.described("\
A rule matches the focused window's application class and optionally its
workspace. Among enabled matches, the highest priority wins. When the top
rules target the same profile, the lowest rule id wins. When they target
different profiles, the deck keeps its current profile and reports a conflict.
Use deck context show --json for observed values and generated rule ids.
Get the generated target profile id from deck authoring show --json.
Ids are 32 lowercase hex characters. Display names are labels.")
.examples(&[
    "myxstream deck context rule add DECK1 'Editor' PROFILE_ID --application-class example-app --revision 7",
]);

pub(crate) static DECK_CONTEXT_RULE_ADD: Node = Node::leaf(
    "deck.context.rule.add",
    "add",
    Some("Add a rule that selects a profile for an application"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("name").help(RULE_NAME_HELP),
        Arg::positional("profile").help(PROFILE_ID_HELP),
        Arg::option(&["--application-class"], "application_class")
            .metavar("APPLICATION_CLASS")
            .required().help(APPLICATION_CLASS_HELP),
        Arg::option(&["--workspace"], "workspace").metavar("WORKSPACE").help(DesktopText::CONTEXT_WORKSPACE_HELP),
        Arg::option(&["--priority"], "priority")
            .int()
            .metavar("PRIORITY")
            .default_int(100).help("Matching priority from -10000 to 10000. Higher wins. Default is 100. The JSON operation defaults to 0"),
        Arg::flag(&["--disabled"], "disabled").help(RULE_DISABLED_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Use the application class from deck context show --json while that window
is focused. The target must be an existing profile other than the default.
JSON returns the rule id in created.ruleId. Each deck can hold up to 128 rules.")
.examples(&[
    "myxstream deck context rule add DECK1 'Editor' PROFILE_ID --application-class example-app --workspace 2 --revision 7 --json",
]);

pub(crate) static DECK_CONTEXT_RULE_UPDATE: Node = Node::leaf(
    "deck.context.rule.update",
    "update",
    Some("Replace all settings of one switching rule"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("rule").help(RULE_ID_HELP),
        Arg::option(&["--name"], "name").metavar("NAME").required().help(RULE_NAME_HELP),
        Arg::option(&["--profile"], "profile")
            .metavar("PROFILE")
            .required().help(PROFILE_ID_HELP),
        Arg::option(&["--application-class"], "application_class")
            .metavar("APPLICATION_CLASS")
            .required().help(APPLICATION_CLASS_HELP),
        Arg::option(&["--workspace"], "workspace").metavar("WORKSPACE").help(DesktopText::CONTEXT_WORKSPACE_HELP),
        Arg::option(&["--priority"], "priority")
            .int()
            .metavar("PRIORITY")
            .required().help("Matching priority from -10000 to 10000. Higher wins"),
        Arg::flag(&["--disabled"], "disabled").help(RULE_DISABLED_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Resupply the name, target profile, application class and priority.
deck context rule add defaults to priority 100. JSON rule operations default to 0.
Omitting --workspace removes the workspace restriction. Omitting --disabled
enables the rule. See deck context rule --help for how competing rules match.")
.examples(&[
    "myxstream deck context rule update DECK1 RULE_ID --name 'Editor' --profile PROFILE_ID --application-class example-app --priority 150 --revision 7",
]);

pub(crate) static DECK_CONTEXT_RULE_REMOVE: Node = Node::leaf(
    "deck.context.rule.remove",
    "remove",
    Some("Delete a profile switching rule without prompting"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("rule").help(RULE_ID_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Remove the rule and check which profile to show under the remaining rules.
Use deck context show to check the result.",
)
.examples(&["myxstream deck context rule remove DECK1 RULE_ID --revision 7"]);

pub(crate) static DECK_ASSET: Node = Node::group(
    "deck.asset",
    "asset",
    Some("Import images for use on a deck"),
    "deck_asset_op",
    &[&DECK_ASSET_IMPORT],
)
.described(
    "\
Import a local still image to get a reusable asset reference for controls,
page backgrounds and screensavers.",
)
.examples(&["myxstream deck asset import ~/Pictures/studio.png --json"]);

pub(crate) static DECK_ASSET_IMPORT: Node = Node::leaf(
    "deck.asset.import",
    "import",
    Some("Import a still image for use on a deck"),
    &[Arg::positional("path")
        .help("Local regular file containing a still PNG, JPEG or WebP image")],
)
.described(
    "\
Accepts still PNG, JPEG or WebP by file contents. The file can be at most
8 MiB, with each side 1 to 4096 pixels and at most 8 million pixels total.
Use asset.asset from the JSON result as the asset:<sha256> reference.
Importing identical bytes returns the same reference.",
)
.examples(&["myxstream deck asset import ~/Pictures/studio.png --json"]);

pub(crate) static DECK_ICON: Node = Node::group(
    "deck.icon",
    "icon",
    Some("Browse icons and manage imported icon packs"),
    "deck_icon_op",
    &[
        &DECK_ICON_LIST,
        &DECK_ICON_IMPORT,
        &DECK_ICON_PACKS,
        &DECK_ICON_REMOVE,
    ],
)
.described(
    "\
Use deck icon list to find images for controls and deck icon packs to find
pack ids. Import extra icons from a .streamDeckIconPack archive.",
)
.examples(&[
    "myxstream deck icon list --json",
    "myxstream deck icon packs --json",
]);

pub(crate) static DECK_ICON_LIST: Node = Node::leaf(
    "deck.icon.list",
    "list",
    Some("List all available deck icons"),
    &[],
)
.described(
    "\
List icons from both bundled and imported packs. JSON includes every icon
in icons[]. Use icons[].glyph as the control image when set, or icons[].asset
for fixed artwork. icons[].packId identifies the pack.",
)
.examples(&["myxstream deck icon list --json"]);

pub(crate) static DECK_ICON_IMPORT: Node = Node::leaf(
    "deck.icon.import",
    "import",
    Some("Import a Stream Deck icon pack archive"),
    &[Arg::positional("path").help("Local ZIP archive with a .streamDeckIconPack suffix")],
)
.described(
    "\
Use a ZIP archive named with the .streamDeckIconPack suffix. Put everything
inside one folder named <id>.sdIconPack, for example com.example.icons.sdIconPack.
Use a lowercase id of at most 128 characters, made of letters a-z and digits
in non-empty runs separated by dots or hyphens, with at least one separator.
Built-in pack ids are reserved. Re-importing an id replaces that pack.
Include manifest.json with non-empty Name and Author strings (up to 128
characters each) and a non-empty Version string (up to 32 characters).
Include icons.json with 1 to 512 objects, each with path, name and tags,
for example [{\"path\":\"star.png\",\"name\":\"Star\",\"tags\":[\"shape\"]}].
Put each image under icons/ at its listed relative path. Paths must be unique.
Use at most eight path components and 256 bytes per path. Use at most 32 tags.
The archive and its expanded contents each have a 64 MiB limit, with up to
1024 members and 2 MiB per JSON member. Links and special files are refused.
Each icon follows the image limits in deck asset import --help.
JSON returns pack.id. Up to 512 imported packs can be stored.",
)
.examples(&["myxstream deck icon import ~/Downloads/example.streamDeckIconPack --json"]);

pub(crate) static DECK_ICON_PACKS: Node = Node::leaf(
    "deck.icon.packs",
    "packs",
    Some("List bundled and imported icon packs"),
    &[],
)
.described(
    "\
List pack names, ids and icon counts. JSON includes packs[].id and
packs[].removable. Use the id of an imported pack to remove it.",
)
.examples(&["myxstream deck icon packs --json"]);

pub(crate) static DECK_ICON_REMOVE: Node = Node::leaf(
    "deck.icon.remove",
    "remove",
    Some("Delete an imported pack from the icon library"),
    &[Arg::positional("pack_id").metavar("PACK_ID").help("Imported pack id from packs[].id in deck icon packs --json or pack.id in deck icon import --json")],
)
.described("\
Delete the pack without prompting. Assigned icons keep working because
their image assets are kept. Bundled packs are protected.")
.examples(&[
    "myxstream deck icon remove com.example.icons",
]);
