//! The `deck` group and its core subtrees: `list`, `status`, `follow-theme`, `action`, `brightness`, `colour-trim`, `identify`, `test`, `profile`, `key`, `dial`, `page`, `unplaced`, `history`.

use super::{Arg, CATALOG_REVISION_HELP, Exclusive, Node, SERIAL_HELP, deck_action_help};

const PROFILE_HELP: &str = "Deck profile id from profiles[].id in deck profile list --json";
const PAGE_HELP: &str = "Page id from profiles[].session.draft.pages[].id in deck authoring show --json, or profiles[].layout.pages[].id when there is no draft";
const KEY_INDEX_HELP: &str = "Key index from 0 at top left, left to right then top to bottom";
const DIAL_INDEX_HELP: &str = "Dial index from 0 at the left, increasing to the right";
const SLOT_INDEX_HELP: &str =
    "Index from 0. Keys run left to right by row from top left, dials run left to right";
const NAME_HELP: &str = "Unique deck profile display name, 1 to 256 characters on one line, with no leading or trailing whitespace";
const ACTION_HELP: &str =
    "Full action id. For a plugin, use plugins[].actions[].uuid in deck action --json";
const PLUGIN_HELP: &str = "Provider id from plugins[].plugin in deck action --json. Defaults to app.myxstream for built-in actions";
const TARGET_HELP: &str = "Built-in audio target. Use input with --channel-id, output with --mix-id, or mix (Mix Channel) with both";
const INPUT_HELP: &str =
    "Input Channel id from channels[].id in channel list --json. For input or mix targets";
const OUTPUT_HELP: &str =
    "Output Channel id from mixes[].id in mix list --json. For output or mix targets";
const UNPLACED_HELP: &str = "Control id from the first column of deck unplaced list, or the editing layout's unplaced[].control.id with --json";
const SURFACE_HELP: &str =
    "Surface to change. Use keys or touchStrip here, and touch_strip in an edit operation target";
const CONFIRM_HELP: &str = "Approve the change. Omit to have it refused with exit 1";

pub(crate) static DECK: Node = Node::group(
    "deck",
    "deck",
    Some("Manage Stream Decks"),
    "op",
    &[
        &DECK_LIST,
        &DECK_STATUS,
        &DECK_FOLLOW_THEME,
        &DECK_ACTION,
        &DECK_BRIGHTNESS,
        &DECK_COLOUR_TRIM,
        &DECK_IDENTIFY,
        &DECK_TEST,
        &DECK_PROFILE,
        &DECK_KEY,
        &DECK_DIAL,
        &DECK_PAGE,
        &DECK_UNPLACED,
        &DECK_HISTORY,
        &super::deck_authoring::DECK_DEVICE,
        &super::deck_authoring::DECK_AUTHORING,
        &super::deck_authoring::DECK_DRAFT,
        &super::deck_authoring::DECK_LIVE,
        &super::deck_authoring::DECK_PUBLISHED,
        &super::deck_authoring::DECK_CONTEXT,
        &super::deck_authoring::DECK_ASSET,
        &super::deck_authoring::DECK_ICON,
        &super::deck_package::DECK_PACKAGE,
    ],
)
.described("\
Manage physical and virtual decks, their profiles, pages and controls.

  Find <serial> in devices[].serial from deck list --json.
  Find <device_id> in devices[].deviceId from deck device list --json. Match the same row's serial.
  For a virtual deck, the serial and device id are the same. A physical deck has a separate device id.
  Pass profile ids from profiles[].id in deck profile list --json. A name such as Default is a display label.
  Read names from profiles[].name in deck authoring show DECK1 --json. In that same reply, find
  page ids in profiles[].session.draft.pages[].id when a draft exists, or profiles[].layout.pages[].id otherwise.
  Index 0 is the top-left key or leftmost dial. Keys count left to right by row, dials count left to right.

  In deck authoring show --json, collection.selectedProfileId is the profile selected for editing.
  For the live profile and page used by the short key and dial set or clear commands, read
  devices[].liveProfileId and devices[].livePageId in deck list --json.
  Profile Autoswitch or a plugin can temporarily show another profile or page. In that same reply,
  read devices[].deployment.profileId and pageId for what the deck shows,
  and desiredProfileId and desiredPageId for the requested target. selectionSource is user for the
  manually selected target (including fallback to that target), autoswitch for an Autoswitch
  rule or default, and plugin for a plugin override. Read the Autoswitch choice
  in decision.effectiveProfileId in deck context show --json.
  The editing layout is the draft when one exists, otherwise the saved, published layout.
  Use deck draft edit or a named key form such as deck key url to change a draft.
  deck draft publish saves the draft and updates it if already live. Add --activate to put it live.
  deck live edit publishes immediately. The short key and dial set or clear forms edit the live page.
  A held control may delay the hardware update. A published change can make an open draft stale.
  In action and control data, Keypad means key, Encoder means dial, and Neo means the Infobar.
  Invalid stored controls do not run. Use deck list or deck status for their locations.
  Use deck key clear or deck dial clear to remove one, or assign a valid action in its place.

Clear invalid saved records
  Read the issue in deck list --json or config check. Use deck authoring show for profile and
  page ids, or deck context show for rule ids. Substitute the reported ids and current revision.
  Invalid page - remove it from the draft and publish. If it is the only page, add a page first.
     myxstream deck draft edit DECK1 page.remove --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"pageId\":\"PAGE_ID\",\"confirm\":true}'
     myxstream deck draft publish DECK1 PROFILE_ID --revision 43
  Invalid context rule - remove the rule.
     myxstream deck context rule remove DECK1 RULE_ID --revision 42
  Invalid default profile - choose a valid profile as the default. This also removes rules that target it.
     myxstream deck context default DECK1 PROFILE_ID --revision 42
  Invalid profile - remove it by id. The command checks the impact before deleting it.
     myxstream deck draft edit DECK1 profile.remove --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"confirm\":true}'
  Invalid collection on a connected, supported deck - reset it using the deviceId from deck list --json.
  Reset keeps the device record and returns the deck to setup. It deletes profiles, drafts, undo and
  redo history, and context rules, and resets device settings. Virtual decks keep their name and window settings.
     myxstream deck device reset DEVICE_ID --revision 42 --confirm
  Invalid collection or device record without a connected deck - remove it by deviceId.
  Removal deletes the saved device, its profiles and its settings.
     myxstream deck device remove DEVICE_ID --revision 42 --confirm
  A profile_order warning clears on the next saved change to that collection.

  --revision protects against overwriting changes made since the read. Read the current
  catalogRevision from deck status --json, deck list --json, deck device list --json or
  deck authoring show SERIAL --json. The same catalogue revision is named revision in
  deck context show --json and inventoryRevision in deck device screensaver show --json.
  deck test --json includes the tested catalogRevision.
  For backup restore, use inspection.catalogRevision from deck device backup inspect --json.
  Use head.catalogRevision from an authoring write's JSON reply for the next write.
  Virtual create and reshape and device remove and reset return catalogRevision at the top level
  with --json. Backup restore returns the new revision in result.catalogRevision. Its
  result.inspection.catalogRevision is the revision before the restore.
  If a reply gives no catalogue revision, read it again before the next write.
  A stale write exits 1 with empty stdout. Branch on error.kind and error.data with the command
  that ran. Use error.message for display.
  With error.kind conflict and error.data.currentRevision:
    deck package remove - run deck package remove-preview again and review the new preview.
    profile.remove - review the removal impact and re-read the catalogue before retrying.
    Other revision-checked writes - re-read the affected state and review the edit before retrying.
  A stale draft has error.kind invalid_state and error.data.state draft_stale. Run deck authoring
  show again, discard the stale draft and reapply the edits.
  Connection failures have error.kind daemon_unavailable (exit 3).

Create a profile, assign a key and put it live (substitute the returned ids and revisions)
  1. If devices[].prepared in deck list --json is false, set up the deck with the current catalogRevision.
     myxstream deck authoring init DECK1 --revision 40 --json
  2. Create the profile. profiles[] contains only the new profile. Save created.profileId,
     profiles[0].layout.pages[0].id and head.catalogRevision.
     myxstream deck profile create DECK1 Default --json
  3. Add a Text key at index 0 using the returned profile id, page id and revision. Save head.catalogRevision.
     myxstream deck key text DECK1 PROFILE_ID PAGE_ID 0 'Hello' --revision 42 --json
  4. Publish and activate using the revision from step 3.
     myxstream deck draft publish DECK1 PROFILE_ID --revision 43 --activate --json

Use deck key --help and deck dial --help for built-in actions, and deck action for installed plugin actions.
Use deck package to manage plugins, deck device to manage devices, and virtual-deck show to open a virtual deck's window.")
.examples(&["myxstream deck list --json"]);

pub(crate) static DECK_LIST: Node =
    Node::leaf("deck.list", "list", Some("List connected decks"), &[])
        .described(
            "\
With --json, devices includes remembered offline decks as well.
Read devices[].serial and use devices[].connected to keep only connected decks.
Read devices[].storedIssues for invalid saved records and their locations.
Plain output includes offline decks that have invalid saved records.
Use deck context show for focus history.",
        )
        .examples(&["myxstream deck list", "myxstream deck list --json"]);

pub(crate) static DECK_STATUS: Node = Node::leaf(
    "deck.status",
    "status",
    Some("Show deck status and rendered controls"),
    &[],
)
.described(
    "\
Show deck daemon and device state. With --json, read catalogRevision for configuration writes,
devices for device state, and frames for the images shown on the decks.
Read devices[].storedIssues for invalid saved records. In frames[].slots, status invalid
has an invalid field with the failed check's reason and path.
Use deck context show for focus history.",
)
.examples(&["myxstream deck status --json"]);

pub(crate) static DECK_FOLLOW_THEME: Node = Node::leaf(
    "deck.follow-theme",
    "follow-theme",
    Some("Set theme following for every deck"),
    &[Arg::positional("state")
        .choices(&["on", "off"])
        .help("Use on for the desktop palette or off for the neutral deck palette")],
)
.described(
    "\
Choose which palette decks use. With --json, success prints {}. Read status.followTheme
in deck list --json or deck status --json to see the setting.",
)
.examples(&["myxstream deck follow-theme on"]);

pub(crate) static DECK_ACTION: Node = Node::leaf(
    "deck.action",
    "action",
    Some("List installed plugin actions for keys and dials"),
    &[],
)
.described("\
List installed plugin actions only. With --json, each plugins[] entry has a plugin id in plugin
and an actions list. Read actions[].uuid for --action and actions[].controllers for supported controls.
See deck --help for controller names. The built-in settings reference below is available offline.
Use deck key --help or deck dial --help for the short assignment list.")
.with_help_details(deck_action_help::settings_reference)
.examples(&[
    "myxstream deck action --json",
]);

pub(crate) static DECK_BRIGHTNESS: Node = Node::leaf(
    "deck.brightness",
    "brightness",
    Some("Set connected deck brightness"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("percent")
            .int()
            .help("Whole brightness percentage from 0 to 100"),
    ],
)
.described(
    "\
Set the brightness of a connected physical deck with a display. This wakes a sleeping display.
With --json, read revision, deviceId, percent and hardware (the hardware write outcome).",
)
.examples(&["myxstream deck brightness DECK1 60"]);

pub(crate) static DECK_COLOUR_TRIM: Node = Node::leaf(
    "deck.colour-trim",
    "colour-trim",
    Some("Adjust a physical deck's display colours"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::option(&["--red"], "red").int().metavar("PERCENT").help("Red gain, 20 to 100 percent. Neutral is 100"),
        Arg::option(&["--green"], "green").int().metavar("PERCENT").help("Green gain, 20 to 100 percent. Neutral is 100"),
        Arg::option(&["--blue"], "blue").int().metavar("PERCENT").help("Blue gain, 20 to 100 percent. Neutral is 100"),
        Arg::option(&["--gamma"], "gamma")
            .int()
            .metavar("HUNDREDTHS").help("Gamma in hundredths, 70 to 130. Neutral is 100 (1.00)"),
        Arg::flag(&["--reset"], "reset").help("Reset all gains and gamma to 100. Excludes the other trim options"),
    ],
)
.described("\
Set one or more gains or gamma on a physical deck with a display. Omitted values keep their current settings.
Use --reset on its own to return all four values to neutral.
With --json, read revision and device.settings.colourTrim for the new values.")
.examples(&[
    "myxstream deck colour-trim DECK1 --red 90 --gamma 110",
    "myxstream deck colour-trim DECK1 --reset",
]);

pub(crate) static DECK_IDENTIFY: Node = Node::group(
    "deck.identify",
    "identify",
    Some("Identify a physical key or dial without running its action"),
    "deck_identify_op",
    &[
        &DECK_IDENTIFY_STATUS,
        &DECK_IDENTIFY_ARM,
        &DECK_IDENTIFY_CANCEL,
    ],
)
.described(
    "\
Arm identify mode, use the physical control and read its kind and index with deck identify status.
Use deck identify cancel to clear it.",
)
.examples(&["myxstream deck identify status DECK1 --json"]);

pub(crate) static DECK_IDENTIFY_STATUS: Node = Node::leaf(
    "deck.identify.status",
    "status",
    Some("Show the identify state"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
In JSON, state is idle, armed or captured. Armed adds token and expiresAt.
Captured adds token, kind, index, profileId, pageId and capturedAt.",
)
.examples(&["myxstream deck identify status DECK1 --json"]);

pub(crate) static DECK_IDENTIFY_ARM: Node = Node::leaf(
    "deck.identify.arm",
    "arm",
    Some("Capture the next physical key or dial"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::option(&["--seconds"], "seconds")
            .int()
            .choices(&[
                "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17",
                "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30",
            ])
            .default_int(10)
            .help("Time to wait for a control, 3 to 30 whole seconds. Default is 10"),
    ],
)
.described(
    "\
Arm identify mode to capture a physical control without running its action.
With --json, read revision, deviceId and identify (state, token and expiresAt when armed).",
)
.examples(&["myxstream deck identify arm DECK1 --seconds 15"]);

pub(crate) static DECK_IDENTIFY_CANCEL: Node = Node::leaf(
    "deck.identify.cancel",
    "cancel",
    Some("Cancel identify mode"),
    &[Arg::positional("serial").help(SERIAL_HELP)],
)
.described(
    "\
Clear the pending capture or the last captured result.
With --json, read revision, deviceId and identify.state (idle).",
)
.examples(&["myxstream deck identify cancel DECK1"]);

pub(crate) static DECK_TEST: Node = Node::leaf(
    "deck.test",
    "test",
    Some("Test one built-in control from the editing layout"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("kind").choices(&["key", "dial"]).help("Control to test, key or dial"),
        Arg::positional("index")
            .int().help(SLOT_INDEX_HELP),
        Arg::option(&["--direction"], "direction")
            .choices(&["decrease", "increase"])
            .default_str("increase").help("Direction for a Volume dial step, decrease or increase. Default is increase"),
        Arg::flag(&["--confirm"], "confirm").help("Authorise live audio and desktop tests. Omit to run simulations and refuse tests that require confirmation"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Test the control in the draft, or in the published layout when there is no draft. The test leaves the deck
layout and live assignment alone.

With --confirm, a toggle Mute key changes its audio target, leaves the new mute state
in place and shows that state in the summary when available. A momentary Mute key
holds mute for at least 500 ms and restores the previous mute. Volume runs the key's configured action or one dial step in --direction.
For keys, Website, Hotkey Switch, Hotkey, Open, Open Application, Close Application, Text,
Run Command, desktop integration and AI Usage run their configured desktop action.
Omit --confirm and these live tests are refused with exit 1. JSON gives error.kind refused
and error.data.reason audio_confirmation or desktop_confirmation.

Other built-in actions are simulated even with --confirm, including profile and page navigation,
containers, System Info, and Multimedia transport and sounds. A Hotkey dial is also simulated.
Imported plugin actions, standalone Delay and standalone Audio Condition are refused.
With --json, read outcome, changedExternalState and catalogRevision.")
.examples(&[
    "myxstream deck test DECK1 PROFILE_ID PAGE_ID key 0 --revision 42",
    "myxstream deck test DECK1 PROFILE_ID PAGE_ID dial 0 --direction decrease --confirm --revision 42",
]);

pub(crate) static DECK_PROFILE: Node = Node::group(
    "deck.profile",
    "profile",
    Some("Create, activate or transfer deck profiles"),
    "deck_profile_op",
    &[
        &DECK_PROFILE_LIST,
        &DECK_PROFILE_CREATE,
        &DECK_PROFILE_CREATE_ACTIVATE,
        &DECK_PROFILE_AUDIO_STARTER,
        &DECK_PROFILE_LOAD,
        &DECK_PROFILE_EXPORT,
        &DECK_PROFILE_INSPECT,
        &DECK_PROFILE_IMPORT,
    ],
)
.described(
    "\
Manage deck profiles by id. Find ids with deck profile list --json. Use deck authoring show --json
with the deck serial to read profile names and page ids.

Use deck draft edit for profile.rename, profile.duplicate, profile.move and profile.remove.
These operations change the saved profiles immediately. Duplicate copies the published layout.
For profile.remove, pass confirm: true in --params or the command exits 1. The command requests
a deletion preview and passes its impactToken to the delete request automatically. Supply the
profile id, current revision and confirmation yourself. If the revision or preview goes stale,
inspect the latest state before retrying.",
)
.examples(&[
    "myxstream deck draft edit DECK1 profile.rename --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"name\":\"Studio\"}' --json",
    "myxstream deck draft edit DECK1 profile.duplicate --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"name\":\"Studio Copy\"}' --json",
    "myxstream deck draft edit DECK1 profile.move --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"index\":0}' --json",
    "myxstream deck draft edit DECK1 profile.remove --revision 42 --params '{\"profileId\":\"PROFILE_ID\",\"confirm\":true}' --json",
]);

pub(crate) static DECK_PROFILE_LIST: Node = Node::leaf(
    "deck.profile.list",
    "list",
    Some("List deck profiles"),
    &[Arg::positional("serial")
        .optional().help("Deck serial from devices[].serial in deck list --json. Omit to list profiles for all supported decks")],
)
.described("\
List deck profile ids, selection and page counts. With --json each profiles[] row has serial, id, selected
and pages, the number of pages in the published layout. Use deck authoring show for display names and page ids.")
.examples(&[
    "myxstream deck profile list",
    "myxstream deck profile list DECK1 --json",
]);

pub(crate) static DECK_PROFILE_CREATE: Node = Node::leaf(
    "deck.profile.create",
    "create",
    Some("Create a deck profile with one page"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("name").help(NAME_HELP),
    ],
)
.described(
    "\
Create a profile with an empty key and dial layout. The first profile goes live automatically.
Use create-activate to select and deploy any new profile in the same operation.
The command reads the catalogue revision itself. With --json, profiles[] contains only
the new profile. Read created.profileId, profiles[0].layout.pages[0].id for its first page,
and head.catalogRevision for the next edit.",
)
.examples(&["myxstream deck profile create DECK1 Default --json"]);

pub(crate) static DECK_PROFILE_CREATE_ACTIVATE: Node = Node::leaf(
    "deck.profile.create-activate",
    "create-activate",
    Some("Create a deck profile and put it live"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("name").help(NAME_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Create a profile with one page and activate it in the same operation. With --json,
read created.profileId and the new catalogue revision in head.catalogRevision.",
)
.examples(&["myxstream deck profile create-activate DECK1 Default --revision 42 --json"]);

pub(crate) static DECK_PROFILE_AUDIO_STARTER: Node = Node::leaf(
    "deck.profile.audio-starter",
    "audio-starter",
    Some("Create and activate a profile of audio controls"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("name").help(NAME_HELP),
        Arg::option(&["--target"], "target")
            .append()
            .metavar("KIND:ID")
            .required().help("Unique input:ID or output:ID. Repeat for each target in order"),
        Arg::option(&["--step"], "step")
            .int()
            .choices(&["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"])
            .default_int(5).help("Volume change in percentage points per dial tick. Use a whole number from 1 to 10. Sends 5 when omitted"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Create one page with a Mute key and a Volume dial per target where the deck has both.
On a deck with only one kind of control, place only that kind. Targets fill leading slots in order
and must fit on one page. The step applies only to Volume dials, so it has no effect on key-only decks.
This command creates a draft, then publishes and activates it. The command
defaults to 5 percentage points. The JSON profile.audio_starter operation requires step.
If publishing fails, the created draft can remain in this daemon session. Read channels[].id
from channel list --json for input and mixes[].id from mix list --json for output.
JSON returns revision, changed, head, collection, profiles, removedProfileIds
and created from publication. Read the new profile id from head.liveProfileId
and the new catalogue revision from head.catalogRevision. created is empty.
If publication fails after the draft was created, read error.data.unpublishedProfileId when present.")
.examples(&[
    "myxstream deck profile audio-starter DECK1 Default --target input:music --target output:stream --revision 42 --json",
]);

pub(crate) static DECK_PROFILE_LOAD: Node = Node::leaf(
    "deck.profile.load",
    "load",
    Some("Activate a published deck profile"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
    ],
)
.described("\
Select and deploy the published layout. Keep its current page if already live, otherwise use its first page.
For an explicit revision check or choice of page, use deck published select.
With --json, read changed, head.catalogRevision, collection.liveProfileId and collection.livePageId.")
.examples(&[
    "myxstream deck profile load DECK1 PROFILE_ID --json",
]);

pub(crate) static DECK_PROFILE_EXPORT: Node = Node::leaf(
    "deck.profile.export",
    "export",
    Some("Export a deck profile archive"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("path").help("Destination archive path. It must not already exist"),
        Arg::option(&["--format"], "format")
            .choices(&["native", "streamdeck"])
            .default_str("native").help("Use native for .myxprofile (default) or streamdeck for .streamDeckProfile format 3"),
        Arg::flag(&["--published"], "published").help("Export the saved published layout instead of the editing layout"),
        Arg::flag(&["--include-unsupported"], "include_unsupported").help("Allow native export to include unsupported built-in controls. Omit for Stream Deck format"),
    ],
)
.described("\
Export the editing layout by default (the draft if present, otherwise the saved layout).
For a .streamDeckProfile file, use a profile with 1 to 128 top-level pages
from its original plugin package. Keep that package installed. Original, Plus, Neo and Plus XL are supported even offline. Mk.2, Mini
and XL must be connected. Virtual decks need a profile from one of the four offline-capable models.
For native export, an unsupported control uses an unrecognised built-in
action or a built-in action that cannot be exported on its own. Wait and
condition steps inside a sequence count too. Use --include-unsupported
to include them in the native archive. A Switch Profile key targeting another
profile keeps its slot and needs a target after import. Its summary counts such
keys in needsSetupCount when present.
Both formats omit plugin-wide settings and replace credential-like control settings.
With --json, read revision and summary, including name, format, source, requiredPlugins,
redactedControlCount, redactedControls and archiveSha256.
Plain disclosure rows count pages, slots and container members from 0.
In JSON, redactedControls[].pageNumber, position and containerPath[].position
count from 1 where present.")
.examples(&[
    "myxstream deck profile export DECK1 PROFILE_ID ~/Downloads/Default.myxprofile --published",
    "myxstream deck profile export DECK1 PROFILE_ID ~/Downloads/Default.streamDeckProfile --format streamdeck",
]);

pub(crate) static DECK_PROFILE_INSPECT: Node = Node::leaf(
    "deck.profile.inspect",
    "inspect",
    Some("Inspect a myXstream profile archive"),
    &[Arg::positional("path").help("Path to a readable .myxprofile archive")],
)
.described(
    "\
Validate a .myxprofile archive and show its summary without importing it. No deck serial is needed.
With --json, read revision and summary, including name, format, pageCount, controlCount,
unsupportedCount, requiredPlugins and archiveSha256. If present, needsSetupCount
counts Switch Profile keys that need a target.",
)
.examples(&["myxstream deck profile inspect ~/Downloads/Default.myxprofile --json"]);

pub(crate) static DECK_PROFILE_IMPORT: Node = Node::leaf(
    "deck.profile.import",
    "import",
    Some("Import and select a saved deck profile"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("path").help("Path to a readable .myxprofile archive. Use deck profile inspect to preview it"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Import a .myxprofile archive as a new published profile and select it for editing.
If the deck has no live profile, the import goes live on its first page.
An existing live profile stays in use.
The import allocates fresh ids and preserves controls that do not fit as unplaced controls. Use --json
to get the new profile id in created.profileId. Switch Profile keys targeting
the archived profile follow the new profile. Keys that need a target are listed
in needsSetupControlIds, up to 500. To activate it, use deck published select or deck profile load.")
.examples(&[
    "myxstream deck profile import DECK1 ~/Downloads/Default.myxprofile --revision 42 --json",
]);

pub(crate) static DECK_KEY: Node = Node::group(
    "deck.key",
    "key",
    Some("Assign or clear actions on deck keys"),
    "deck_key_op",
    &[
        &DECK_KEY_SET,
        &DECK_KEY_SEQUENCE,
        &DECK_KEY_PROFILE,
        &DECK_KEY_APPLICATION,
        &DECK_KEY_INFO,
        &DECK_KEY_MEDIA,
        &DECK_KEY_URL,
        &DECK_KEY_FILE,
        &DECK_KEY_SHORTCUT,
        &DECK_KEY_TEXT,
        &DECK_KEY_COMMAND,
        &DECK_KEY_CLEAR,
    ],
)
.described(
    "\
Use set or clear to change the live profile and page immediately. The other key commands edit an
explicit profile and page in the draft. Use deck draft publish to save those edits and --activate
to select and deploy that profile.",
)
.with_help_details(deck_action_help::keys)
.examples(&["myxstream deck key clear DECK1 0"]);

pub(crate) static DECK_KEY_SET: Node = Node::leaf(
    "deck.key.set",
    "set",
    Some("Assign an action to a live key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::option(&["--action"], "action")
            .metavar("ACTION")
            .required().help(ACTION_HELP),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Built-in key title. If omitted, uses the action id. Ignored for plugins. Accepts a value starting with a dash"),
        Arg::option(&["--plugin"], "plugin")
            .metavar("PLUGIN")
            .default_str("app.myxstream").help(PLUGIN_HELP),
        Arg::option(&["--target"], "target")
            .choices(&["input", "output", "mix"]).help(TARGET_HELP),
        Arg::option(&["--channel-id"], "channel_id")
            .metavar("CHANNEL_ID").help(INPUT_HELP),
        Arg::option(&["--mix-id"], "mix_id")
            .metavar("MIX_ID").help(OUTPUT_HELP),
        Arg::option(&["--step"], "step")
            .float()
            .metavar("STEP").help("Volume change in percentage points per key press. Use a whole or fractional number from 1 to 100. Sends 1 when omitted with audio target options"),
    ],
)
.described("\
Place or replace an action on a key.
Use devices[].liveProfileId and devices[].livePageId in deck list --json to see the target.
The command publishes the change immediately.
The command reads the current catalogue revision before sending the edit.
With --json, read changed, head.catalogRevision and profiles[] for any changed layout.

Use an action that supports keys.
See deck key --help for full built-in ids such as Mute (audio.mute) and Volume (audio.volume).
Audio target options supply the settings for built-in Mute and Volume. Leave them out for plugin actions.
A Volume key raises the level by one percentage point by default when audio target options are given.
The editor and deck draft edit use a five-point default (step 0.05). In JSON settings, step
is a fraction. Use deck draft edit for a key that lowers or sets the level.")
.with_help_details(deck_action_help::key_set_examples);

pub(crate) static DECK_KEY_SEQUENCE: Node = Node::leaf(
    "deck.key.sequence",
    "sequence",
    Some("Assign an ordered sequence to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("title").help("Title to show on the key. Pass an empty string for no title"),
        Arg::option(&["--step"], "step")
            .append()
            .metavar("STEP").help("Repeat mute:input:CHANNEL, mute:output:MIX, mute:mix:CHANNEL:MIX or wait:MILLISECONDS in run order"),
        Arg::option(&["--steps-json"], "steps_json")
            .metavar("STEPS_JSON").help("JSON array of built-in key controls, up to 1 MiB. Use in place of --step. Page-changing steps must be last"),
        Arg::option(&["--failure"], "failure")
            .choices(&["stop", "continue"])
            .default_str("stop").help("Use stop (default) to end the sequence after a failed step or continue to run the next step"),
        Arg::option(&["--timeout-ms"], "timeout_ms")
            .int()
            .metavar("TIMEOUT_MS")
            .default_int(5000).help("Timeout per non-wait action, 100 to 10000 ms. Default is 5000"),
        Arg::option(&["--second-press"], "second_press")
            .choices(&["ignore", "cancel"])
            .default_str("ignore").help("Use ignore (default) to leave a running sequence alone or cancel to stop it"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.exclusive(&[Exclusive::required(&["step", "steps_json"])])
.described("\
Assign a sequence to a key in the draft. Give repeated --step values in run order or one --steps-json value.
Use up to 32 steps. Each wait takes 100 to 10000 ms. Waits and explicit delays total at most 30000 ms.
Mute steps toggle the selected audio target.
Get Input Channel ids from channels[].id in channel list --json and Output Channel ids from mixes[].id in mix list --json.
For --steps-json, give each child an action (plugin and uuid), controller (Keypad) and its settings.
Any page-changing step must be last, including Next Page, Previous Page, Go To Page and Change page.
Use built-in actions accepted by Multi Action. Optional states set the face. Optional container.delays
sets pressReleaseMs and afterMs. See deck key set --help for the built-in id prefix.")
.with_help_details(deck_action_help::sequence_example)
.examples(&[
    "myxstream deck key sequence DECK1 PROFILE_ID PAGE_ID 0 'Mute and wait' --step mute:input:music --step wait:500 --revision 42",
]);

pub(crate) static DECK_KEY_PROFILE: Node = Node::leaf(
    "deck.key.profile",
    "profile",
    Some("Assign Switch Profile to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("destination").help("Destination profile id from profiles[].id in deck profile list DECK1 --json"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the destination profile name. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.")
.examples(&[
    "myxstream deck key profile DECK1 PROFILE_ID PAGE_ID 0 DESTINATION_PROFILE_ID --revision 42",
]);

pub(crate) static DECK_KEY_APPLICATION: Node = Node::leaf(
    "deck.key.application",
    "application",
    Some("Assign Open Application to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("desktop_id").help("Installed desktop entry id including .desktop, such as com.example.App.desktop"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the application name. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.
Look in the applications directory under XDG_DATA_HOME (normally ~/.local/share) and under
each XDG_DATA_DIRS root (normally /usr/local/share and /usr/share). Take the path relative to
applications, change any / to -, and keep .desktop. Choose a launchable entry shown by the
desktop. myxstream has no command that lists desktop entry ids.")
.examples(&[
    "myxstream deck key application DECK1 PROFILE_ID PAGE_ID 0 com.example.App.desktop --revision 42",
]);

pub(crate) static DECK_KEY_INFO: Node = Node::leaf(
    "deck.key.info",
    "info",
    Some("Assign System Information to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("metric").choices(&[
            "cpu",
            "memory",
            "swap",
            "disk",
            "temperature",
            "battery",
        ]).help("Metric to display. Use cpu, memory, swap, disk (the root filesystem), temperature or battery"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the metric label. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.")
.examples(&[
    "myxstream deck key info DECK1 PROFILE_ID PAGE_ID 0 cpu --revision 42",
]);

pub(crate) static DECK_KEY_MEDIA: Node = Node::leaf(
    "deck.key.media",
    "media",
    Some("Assign Multimedia to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("operation").choices(&["play-pause", "next", "previous", "stop"]).help("Playback operation. Use play-pause, next, previous or stop"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the operation label. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change. The key controls the active media player.")
.examples(&[
    "myxstream deck key media DECK1 PROFILE_ID PAGE_ID 0 play-pause --revision 42",
]);

pub(crate) static DECK_KEY_URL: Node = Node::leaf(
    "deck.key.url",
    "url",
    Some("Assign the Website action to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("url").help("Full http:// or https:// URL"),
        Arg::option(&["--method"], "method")
            .choices(&["get", "post"]).help("Send a background get or post request. Omit to open the URL in the default browser"),
        Arg::option(&["--content-type"], "content_type")
            .choices(&["json", "form", "text"]).help("POST body type. Choose json (default), form or text. Requires --method post"),
        Arg::option(&["--body"], "body")
            .metavar("BODY")
            .any_next().help("Exact POST body. Default is empty. Requires --method post. Accepts a value starting with a dash"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the URL host. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.")
.examples(&[
    "myxstream deck key url DECK1 PROFILE_ID PAGE_ID 0 https://example.invalid --revision 42",
]);

pub(crate) static DECK_KEY_FILE: Node = Node::leaf(
    "deck.key.file",
    "file",
    Some("Assign the Open action to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("path").help("Absolute local path, ~ for home, or a path starting with ~/"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the last path component, or Open file. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.
The draft write checks the path syntax. When checking availability and opening the path, the deck
daemon requires an existing directory or regular file with no executable bits.
The availability check and open action refuse a .desktop suffix in any case. The key opens the file in its default application or the directory
in the file manager.")
.examples(&[
    "myxstream deck key file DECK1 PROFILE_ID PAGE_ID 0 ~/Documents/example.txt --revision 42",
]);

pub(crate) static DECK_KEY_SHORTCUT: Node = Node::leaf(
    "deck.key.shortcut",
    "shortcut",
    Some("Assign Hotkey to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("key").help("Key name from the list above. Use an empty string for a modifier-only shortcut"),
        Arg::option(&["--modifier"], "modifier")
            .append()
            .choices(&["CTRL", "ALT", "SHIFT", "SUPER"])
            .default_empty_list().help("Hold CTRL, ALT, SHIFT or SUPER. Repeat for a chord. Default is none"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the shortcut. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.

Key names are case-insensitive. Use A-Z, 0-9, F1-F24, NUMPAD_0 through NUMPAD_9, or one of
NUMPAD_MULTIPLY, NUMPAD_ADD, NUMPAD_SUBTRACT, NUMPAD_DECIMAL, NUMPAD_DIVIDE, NUMPAD_ENTER, NUMPAD_CLEAR,
LEFT, RIGHT, UP, DOWN, TAB, SPACE, ESCAPE, RETURN, BACKSPACE, HOME, END, PAGEUP, PAGEDOWN, HELP,
DELETE, EXECUTE, INSERT, PRINT, SELECT, MENU, PAUSE, CLEAR, NUMBERSIGN, APOSTROPHE, COMMA, MINUS,
PERIOD, SLASH, SEMICOLON, EQUAL, BRACKETLEFT, BACKSLASH, BRACKETRIGHT, GRAVE, BROWSER_BACK,
BROWSER_FORWARD, BROWSER_REFRESH, BROWSER_SEARCH, BROWSER_FAVORITES, BROWSER_HOME, BROWSER_STOP,
LAUNCH_0, LAUNCH_1, LAUNCH_MAIL, LAUNCH_MEDIA, MEDIA_NEXT, MEDIA_PLAY, MEDIA_PREVIOUS, MEDIA_STOP,
VOLUME_DOWN, VOLUME_MUTE, VOLUME_UP, SLEEP or ZOOM.")
.examples(&[
    "myxstream deck key shortcut DECK1 PROFILE_ID PAGE_ID 0 F6 --modifier CTRL --modifier SHIFT --revision 42",
]);

pub(crate) static DECK_KEY_TEXT: Node = Node::leaf(
    "deck.key.text",
    "text",
    Some("Assign the Text action to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("text")
            .any_next().help("Non-empty text. Quote spaces and keep secrets out. See the mode limits below"),
        Arg::flag(&["--press-enter"], "press_enter")
            .help("Press Enter after sending the text in either mode"),
        Arg::option(&["--mode"], "mode")
            .metavar("MODE").choices(&["type", "paste"]).default_str("type")
            .help("Text mode. Choose type (default) or paste, which replaces the clipboard contents"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses Type text. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.
Type sends keystrokes. Paste replaces the clipboard and pastes into the focused window.
Both modes accept up to 4096 Unicode characters and 16384 UTF-8 bytes of text.
The complete compact JSON settings also have a 16384-byte limit, including
mode, pressEnter and any escaping. That can reduce the space available for text.")
.with_help_details(deck_action_help::text_command)
.examples(&[
    "myxstream deck key text DECK1 PROFILE_ID PAGE_ID 0 'Hello' --revision 42",
    "myxstream deck key text DECK1 PROFILE_ID PAGE_ID 0 'Hello' --mode paste --press-enter --revision 42",
]);

pub(crate) static DECK_KEY_COMMAND: Node = Node::leaf(
    "deck.key.command",
    "command",
    Some("Assign Run Command to a draft key"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
        Arg::positional("executable").help("Absolute executable path or ~/ path, up to 4096 characters"),
        Arg::option(&["--start-in"], "start_in")
            .metavar("PATH")
            .default_str("")
            .any_next().help("Absolute working folder or ~/ path. Defaults to the home folder. Accepts a value starting with a dash"),
        Arg::option(&["--argument"], "argument")
            .append()
            .metavar("ARGUMENT")
            .default_empty_list()
            .any_next().help("One literal argument. Repeat up to 32 times in order. Default is none. Accepts a value starting with a dash"),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Key title. If omitted or empty, uses the executable name. Accepts a value starting with a dash"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Assign the action to a key in the draft. Publish the draft to apply the change.
The key runs the executable directly with up to 32 arguments. Each argument is at most
4096 characters and 16384 UTF-8 bytes, with no line break.")
.examples(&[
    "myxstream deck key command DECK1 PROFILE_ID PAGE_ID 0 ~/bin/example --argument --version --revision 42",
]);

pub(crate) static DECK_KEY_CLEAR: Node = Node::leaf(
    "deck.key.clear",
    "clear",
    Some("Delete a live key assignment without prompting"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("index").int().help(KEY_INDEX_HELP),
    ],
)
.described(
    "\
Clear a key from the published layout.
Use devices[].liveProfileId and devices[].livePageId in deck list --json to see the target.
The command publishes the change immediately.
The command reads the current catalogue revision before sending the edit.
With --json, read changed, head.catalogRevision and profiles[] for any changed layout.
When no draft is open, removing an assignment saves the previous layout in live undo history.
With an open draft, the removal marks it stale and creates no live undo entry.",
)
.examples(&["myxstream deck key clear DECK1 0"]);

pub(crate) static DECK_DIAL: Node = Node::group(
    "deck.dial",
    "dial",
    Some("Assign or clear actions on deck dials"),
    "deck_dial_op",
    &[
        &DECK_DIAL_SET,
        &DECK_DIAL_CLEAR,
        &DECK_DIAL_INHERIT_BACKGROUND,
    ],
)
.described(
    "\
Use set or clear to change the live profile and page immediately. inherit-background changes a dial
in a draft and takes effect when published.",
)
.with_help_details(deck_action_help::dials)
.examples(&["myxstream deck dial clear DECK1 0"]);

pub(crate) static DECK_DIAL_SET: Node = Node::leaf(
    "deck.dial.set",
    "set",
    Some("Assign an action to a live dial"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("index").int().help(DIAL_INDEX_HELP),
        Arg::option(&["--action"], "action")
            .metavar("ACTION")
            .required().help(ACTION_HELP),
        Arg::option(&["--title"], "title")
            .metavar("TITLE")
            .any_next().help("Built-in dial title. If omitted, uses the action id. Ignored for plugins. Accepts a value starting with a dash"),
        Arg::option(&["--plugin"], "plugin")
            .metavar("PLUGIN")
            .default_str("app.myxstream").help(PLUGIN_HELP),
        Arg::option(&["--target"], "target")
            .choices(&["input", "output", "mix"]).help(TARGET_HELP),
        Arg::option(&["--channel-id"], "channel_id")
            .metavar("CHANNEL_ID").help(INPUT_HELP),
        Arg::option(&["--mix-id"], "mix_id")
            .metavar("MIX_ID").help(OUTPUT_HELP),
        Arg::option(&["--step"], "step")
            .float()
            .metavar("STEP").help("Volume change in percentage points per dial tick. Use a whole or fractional number from 0.001 to 100. Sends 1 when omitted with audio target options"),
    ],
)
.described("\
Place or replace an action on a dial.
Use devices[].liveProfileId and devices[].livePageId in deck list --json to see the target.
The command publishes the change immediately.
The command reads the current catalogue revision before sending the edit.
With --json, read changed, head.catalogRevision and profiles[] for any changed layout.

Use an action that supports dials.
See deck dial --help for full built-in ids such as Volume (audio.volume) and Brightness (deck.brightness-dial).
Audio target options supply the settings for built-in Volume. Leave them out for plugin actions.
With audio target options, Volume dials default to one percentage point per tick.
The editor and deck draft edit use the same default (step 0.01 as a fraction).")
.with_help_details(deck_action_help::dial_set_examples);

pub(crate) static DECK_DIAL_CLEAR: Node = Node::leaf(
    "deck.dial.clear",
    "clear",
    Some("Delete a live dial assignment without prompting"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("index").int().help(DIAL_INDEX_HELP),
    ],
)
.described(
    "\
Clear a dial from the published layout.
Use devices[].liveProfileId and devices[].livePageId in deck list --json to see the target.
The command publishes the change immediately.
The command reads the current catalogue revision before sending the edit.
With --json, read changed, head.catalogRevision and profiles[] for any changed layout.
When no draft is open, removing an assignment saves the previous layout in live undo history.
With an open draft, the removal marks it stale and creates no live undo entry.",
)
.examples(&["myxstream deck dial clear DECK1 0"]);

pub(crate) static DECK_DIAL_INHERIT_BACKGROUND: Node = Node::leaf(
    "deck.dial.inherit-background",
    "inherit-background",
    Some("Set whether a draft dial shows the page background"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("index").int().help(DIAL_INDEX_HELP),
        Arg::positional("state").choices(&["on", "off"]).help("Use on to show the page's touch-strip background beneath the dial or off to disable inheritance"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Change the background setting of a dial's initial state in the draft. The slot must contain a dial action.")
.examples(&[
    "myxstream deck dial inherit-background DECK1 PROFILE_ID PAGE_ID 0 on --revision 42",
]);

pub(crate) static DECK_PAGE: Node = Node::group(
    "deck.page",
    "page",
    Some("Manage deck page backgrounds"),
    "deck_page_op",
    &[&DECK_PAGE_APPEARANCE],
)
.described("\
Find page ids with deck authoring show DECK1 --json. Use appearance to edit a background in the draft.")
.examples(&["myxstream deck page appearance clear DECK1 PROFILE_ID PAGE_ID keys --revision 42"]);

pub(crate) static DECK_PAGE_APPEARANCE: Node = Node::group(
    "deck.page.appearance",
    "appearance",
    Some("Set or clear a draft page background"),
    "deck_page_appearance_op",
    &[&DECK_PAGE_APPEARANCE_SET, &DECK_PAGE_APPEARANCE_CLEAR],
)
.described(
    "\
Change the key grid or touch-strip background of one draft page. Publish the draft to apply it.
Use touchStrip as the command argument. Read the page's appearance.touchStrip in JSON.
Use touch_strip for the target in a deck draft edit or deck live edit operation.",
)
.examples(&[
    "myxstream deck page appearance clear DECK1 PROFILE_ID PAGE_ID touchStrip --revision 42",
]);

pub(crate) static DECK_PAGE_APPEARANCE_SET: Node = Node::leaf(
    "deck.page.appearance.set",
    "set",
    Some("Set a draft page background"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("target").choices(&["keys", "touchStrip"]).help(SURFACE_HELP),
        Arg::option(&["--asset"], "asset")
            .metavar("ASSET").help("Existing asset reference from asset.asset in deck asset import --json"),
        Arg::option(&["--image"], "image")
            .metavar("IMAGE").help("Path to an image to import and use as the background"),
        Arg::option(&["--source"], "source")
            .choices(&[
                "bricks",
                "dither",
                "dotmatrix",
                "follow",
                "grid",
                "hatch",
                "ramp",
                "scanlines",
                "stars",
                "synthgrid",
                "tiles",
            ]).help("Built-in pattern from the listed choices, or follow for the theme. Only for touchStrip"),
        Arg::option(&["--fit"], "fit")
            .choices(&["fit", "fill", "stretch", "tile", "center"])
            .default_str("fill").help("Image placement. Choose fit, fill (default), stretch, tile or center"),
        // The default is black; colour literals live only in core's
        // token-mapping module, which defines it as
        // `Neutral::BLACK`.
        Arg::option(&["--background"], "background")
            .metavar("BACKGROUND")
            .default_str(myxstream_core::skin::Neutral::BLACK).help("Colour behind an image or on its own. Use #RRGGBB or a listed role. Default is black"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.exclusive(&[Exclusive::optional(&["asset", "image", "source"])])
.described("\
Choose at most one of --asset, --image or --source. An asset or image can use --fit and --background
together. With neither an image nor a source, use --background for a solid colour.
An unresolved imported image reference is refused when the draft is written.
--source is for touchStrip only and ignores --fit and --background.
Read the page's appearance.touchStrip in deck authoring show --json.
fit shows the whole image and fill can crop it. stretch resizes it to the surface, tile repeats it,
and center places it at its original size.
The colour roles are fg_bright, fg_dim, surface_2, key_ground, bg_deep, red, orange, yellow, green, cyan, blue and magenta.")
.examples(&[
    "myxstream deck page appearance set DECK1 PROFILE_ID PAGE_ID keys --image ~/Pictures/layout.png --fit fit --background bg_deep --revision 42",
    "myxstream deck page appearance set DECK1 PROFILE_ID PAGE_ID touchStrip --source grid --revision 42",
]);

pub(crate) static DECK_PAGE_APPEARANCE_CLEAR: Node = Node::leaf(
    "deck.page.appearance.clear",
    "clear",
    Some("Delete a draft page background without prompting"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("target")
            .choices(&["keys", "touchStrip"])
            .help(SURFACE_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required()
            .help(CATALOG_REVISION_HELP),
    ],
)
.described(
    "\
Clear the custom background from the chosen surface in the draft. Use deck draft undo to recover it.
Read the page's appearance.touchStrip in deck authoring show --json.",
)
.examples(&["myxstream deck page appearance clear DECK1 PROFILE_ID PAGE_ID keys --revision 42"]);

pub(crate) static DECK_UNPLACED: Node = Node::group(
    "deck.unplaced",
    "unplaced",
    Some("Manage controls that do not fit on a deck"),
    "deck_unplaced_op",
    &[
        &DECK_UNPLACED_LIST,
        &DECK_UNPLACED_PLACE,
        &DECK_UNPLACED_REMOVE,
    ],
)
.described("\
Unplaced controls are assignments kept when a profile is brought onto a deck without enough slots
or without the right kind of slot. List them, move one to an empty slot, or delete it from the draft.")
.examples(&["myxstream deck unplaced list DECK1 PROFILE_ID --json"]);

pub(crate) static DECK_UNPLACED_LIST: Node = Node::leaf(
    "deck.unplaced.list",
    "list",
    Some("List preserved unplaced controls"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
    ],
)
.described("\
List unplaced controls from the draft if present, otherwise from the published layout. Each human row
starts with the control id. With --json, read unplaced[].control.id in profiles[].session.draft,
or in profiles[].layout if there is no draft.")
.examples(&[
    "myxstream deck unplaced list DECK1 PROFILE_ID --json",
]);

pub(crate) static DECK_UNPLACED_PLACE: Node = Node::leaf(
    "deck.unplaced.place",
    "place",
    Some("Move an unplaced control into an empty draft slot"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("control").help(UNPLACED_HELP),
        Arg::positional("page").help(PAGE_HELP),
        Arg::positional("kind").choices(&["key", "dial"]).help("Destination slot kind, key or dial"),
        Arg::positional("index").int().help(SLOT_INDEX_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Move a preserved control to an empty slot that supports its action. Publish the draft to put the control in use.")
.examples(&[
    "myxstream deck unplaced place DECK1 PROFILE_ID CONTROL_ID PAGE_ID key 0 --revision 42",
]);

pub(crate) static DECK_UNPLACED_REMOVE: Node = Node::leaf(
    "deck.unplaced.remove",
    "remove",
    Some("Delete an unplaced control from the draft"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("control").help(UNPLACED_HELP),
        Arg::flag(&["--confirm"], "confirm").help(CONFIRM_HELP),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
    ],
)
.described("\
Delete a preserved assignment. The draft undo history can recover it during the current daemon session.")
.examples(&[
    "myxstream deck unplaced remove DECK1 PROFILE_ID CONTROL_ID --revision 42 --confirm",
]);

pub(crate) static DECK_HISTORY: Node = Node::group(
    "deck.history",
    "history",
    Some("List profile history or restore a state as a draft"),
    "deck_history_op",
    &[&DECK_HISTORY_LIST, &DECK_HISTORY_RESTORE],
)
.described(
    "\
List or restore earlier editing layouts from the current deck daemon session.
Restoring replaces the draft. Publish the restored draft to apply it.",
)
.examples(&["myxstream deck history list DECK1 PROFILE_ID --json"]);

pub(crate) static DECK_HISTORY_LIST: Node = Node::leaf(
    "deck.history.list",
    "list",
    Some("List profile undo and redo entries"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
    ],
)
.described(
    "\
List undo and redo entries for the profile. Each plain row starts with the history id and mode.
Draft undo and redo use draft entries. Live undo and redo use live entries, including changes from
publishing. With --json, read historyId and mode in profiles[].session.undo[] and redo[].
An unprepared deck is refused with invalid_state and state not_prepared. An unknown profile on
a prepared deck is refused with not_found. Both exit 1.",
)
.examples(&["myxstream deck history list DECK1 PROFILE_ID --json"]);

pub(crate) static DECK_HISTORY_RESTORE: Node = Node::leaf(
    "deck.history.restore",
    "restore",
    Some("Replace the draft with a saved history state"),
    &[
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile").help(PROFILE_HELP),
        Arg::positional("history_id").metavar("HISTORY_ID").help("History id (undo:N or redo:N) from deck history list, or historyId in its JSON undo and redo entries"),
        Arg::option(&["--revision"], "revision")
            .int()
            .metavar("REVISION")
            .required().help(CATALOG_REVISION_HELP),
        Arg::flag(&["--confirm"], "confirm").help(CONFIRM_HELP),
    ],
)
.described("\
Restore a live or draft history entry as a draft based on the current published revision.
Publish it to apply the change. A changed publication adds a live undo step.
With no open draft, an entry equal to the published layout leaves the draft closed.
Plain output prints \"No change.\" and JSON reports changed: false.")
.examples(&[
    "myxstream deck history restore DECK1 PROFILE_ID undo:0 --revision 42 --confirm",
]);
