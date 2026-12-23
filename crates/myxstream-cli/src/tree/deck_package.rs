//! The `deck package` subtree.
use super::{Arg, Node, SERIAL_HELP};

const PLUGIN_ID_HELP: &str = "Installed plugin id from plugins[].id in deck package list --json";
const INSTALLATION_ID_HELP: &str = "Package id from plugins[].id in deck package list --json. The separate plugins[].installationId in deck action --json is not accepted here";
const PLUGIN_ARCHIVE_HELP: &str = "Local ZIP file such as a .streamDeckPlugin or .zip archive";

pub(crate) static DECK_PACKAGE: Node = Node::group(
    "deck.package",
    "package",
    Some("Inspect and manage installed plugins"),
    "deck_package_op",
    &[
        &DECK_PACKAGE_INSPECT,
        &DECK_PACKAGE_INSTALL,
        &DECK_PACKAGE_LIST,
        &DECK_PACKAGE_REMOVE_PREVIEW,
        &DECK_PACKAGE_REMOVE,
        &DECK_PACKAGE_ENABLE,
        &DECK_PACKAGE_DISABLE,
        &DECK_PACKAGE_RESTART,
        &DECK_PACKAGE_PROFILES,
    ],
)
.described(
    "\
Use inspect to review the package, actions and compatibility before install.
Use list to find installed plugin ids, run status and log paths.

1. Inspect the local archive with myxstream deck package inspect.
2. Install it after reviewing the access notice and compatibility warnings.
3. To remove it, run remove-preview with the installed id and review the
   affected controls and settings. Pass its token to remove with --confirm.",
)
.examples(&[
    "myxstream deck package inspect ~/Downloads/example.streamDeckPlugin",
    "myxstream deck package list --json",
]);

pub(crate) static DECK_PACKAGE_INSPECT: Node = Node::leaf(
    "deck.package.inspect",
    "inspect",
    Some("Inspect a plugin archive without running it"),
    &[Arg::positional("path").help(PLUGIN_ARCHIVE_HELP)],
)
.described(
    "\
Show package identity, version, entry point, runtime, actions, settings page
availability and warnings. The input is a ZIP by file contents. The archive
may contain up to three ZIP levels and must contain one .sdPlugin folder with
a manifest. Limits are 1 GiB compressed, 2 GiB total expanded, 256 MiB per
member and 100,000 members across levels. JSON prints summary and sha256.
The runtime line includes the Node.js version once known, also available as
summary.nodeVersion in JSON.
Capability notices list features the package declares that myXstream does not
provide. Parts of the plugin may not work.",
)
.examples(&["myxstream deck package inspect ~/Downloads/example.streamDeckPlugin --json"]);

pub(crate) static DECK_PACKAGE_INSTALL: Node = Node::leaf(
    "deck.package.install",
    "install",
    Some("Install a local plugin after an access and compatibility check"),
    &[
        Arg::positional("path").help(PLUGIN_ARCHIVE_HELP),
        Arg::flag(&["--yes"], "yes").help(
            "Accept the installation prompt. Required when stdin or stderr is not a terminal",
        ),
    ],
)
.described(
    "\
Inspect the archive before installation. Use deck package inspect --help
for archive requirements and limits. Installing a supported plugin starts
it with your account's full access to files, the network and other programs.
A live prompt prints the access notice and any compatibility warnings to stderr.
Missing features are advisory for a supported runtime. An unsupported
runtime prevents installation. A first install enables the plugin and
attempts to start it. Replacing a package keeps its enabled setting.

Without --yes, stdin and stderr must both be terminals. Answer y or yes
to install. Declining exits successfully without installing. --yes confirms
without a prompt. Inspection happens before the terminal check. Plain install
prints notices to stderr and the installed row to stdout.
JSON success gives result and notices. An install gives result.plugin.
A decline gives result: null. Notices include summary, accessNotice,
installedSummary and capabilityWarning when available.
A live prompt also shows the notices in the terminal. A failure before a prompt
puts available notices in error.data.",
)
.examples(&[
    "myxstream deck package install ~/Downloads/example.streamDeckPlugin",
    "myxstream deck package install ~/Downloads/example.streamDeckPlugin --yes --json",
]);

pub(crate) static DECK_PACKAGE_LIST: Node = Node::leaf(
    "deck.package.list",
    "list",
    Some("List installed plugins and compatibility notices"),
    &[],
)
.described(
    "\
Each plugin line shows name (id), author, version, runtime and current run
status, with the log path and failure details when available.
The optional plugins[].failure member describes an immediate launch problem, an unreadable installed
manifest, a missing compatible runtime, a previous stop that could not be confirmed, or an exit
before registration. Check status for the current run state, such as keeps_failing.
The absolute log path is in plugins[].logFile in JSON, or null when absent.
The usual location is ~/.local/state/myxstream/logs/plugins/<id>.log, or
under $XDG_STATE_HOME/myxstream when set. JSON also gives plugins[].enabled,
which controls whether the deck daemon starts it.

Indented Asks for lines list features declared by the plugin that myXstream
does not provide. Uses features myXstream does not provide lines list
unsupported calls actually observed. Parts of the plugin may not work.",
)
.examples(&[
    "myxstream deck package list",
    "myxstream deck package list --json",
]);

pub(crate) static DECK_PACKAGE_REMOVE_PREVIEW: Node = Node::leaf(
    "deck.package.remove-preview",
    "remove-preview",
    Some("Review the effects of removing an installed plugin"),
    &[Arg::positional("plugin_id").help(PLUGIN_ID_HELP)],
)
.described(
    "\
Show which controls will remain with a Missing action and whether the
plugin's settings will be retained. Review the result, then pass the printed
token or the top-level previewToken from JSON to deck package remove.
Plain rows count pages and controls from 0. In JSON, locations[].pageNumber
and locations[].position count from 1. For an unplaced control, pageNumber is null.",
)
.examples(&["myxstream deck package remove-preview com.example.plugin --json"]);

pub(crate) static DECK_PACKAGE_REMOVE: Node = Node::leaf(
    "deck.package.remove",
    "remove",
    Some("Delete an installed plugin and its logs. This cannot be undone"),
    &[
        Arg::positional("plugin_id").help(PLUGIN_ID_HELP),
        Arg::option(&["--preview-token"], "preview_token")
            .metavar("PREVIEW_TOKEN")
            .required()
            .help("Exact previewToken from deck package remove-preview --json for this plugin (64 lowercase hex characters)"),
        Arg::flag(&["--confirm"], "confirm")
            .required()
            .help("Confirm removal after reviewing the current preview"),
    ],
)
.described(
    "\
Run deck package remove-preview for the same id first and review it.
Removal stops the plugin, deletes its package and logs, and keeps assigned
controls in place. In deck status --json, find them in frames[].slots[]
with status Missing and available false. If layouts still reference the plugin, its
saved settings are retained. Bundled profiles already installed on decks
remain on the decks. A stale preview token is refused. Run the preview again
to get a fresh token. Omitting --confirm is a command line error with exit 2.",
)
.examples(&[
    "myxstream deck package remove com.example.plugin --preview-token PREVIEW_TOKEN --confirm",
]);

pub(crate) static DECK_PACKAGE_ENABLE: Node = Node::leaf(
    "deck.package.enable",
    "enable",
    Some("Enable and start an installed plugin"),
    &[Arg::positional("plugin_id").help(PLUGIN_ID_HELP)],
)
.described(
    "\
Persist the enabled setting and ask the deck daemon to start the plugin.
JSON returns the installed row in plugin, including enabled and status.",
)
.examples(&["myxstream deck package enable com.example.plugin --json"]);

pub(crate) static DECK_PACKAGE_DISABLE: Node = Node::leaf(
    "deck.package.disable",
    "disable",
    Some("Disable and stop an installed plugin"),
    &[Arg::positional("plugin_id").help(PLUGIN_ID_HELP)],
)
.described(
    "\
Stop the plugin and persist the disabled setting.
JSON returns the installed row in plugin, including enabled and status.",
)
.examples(&["myxstream deck package disable com.example.plugin"]);

pub(crate) static DECK_PACKAGE_RESTART: Node = Node::leaf(
    "deck.package.restart",
    "restart",
    Some("Restart an installed, enabled plugin"),
    &[Arg::positional("plugin_id").help(PLUGIN_ID_HELP)],
)
.described(
    "\
Stop any running instance, clear its failure count and try to start
the plugin again. Enable it first if disabled. JSON returns plugin.status
and any plugin.failure message. This member describes an immediate launch problem, an unreadable installed
manifest, a missing compatible runtime, a previous stop that could not be confirmed, or an exit
before registration. Check status for the current run state, such as keeps_failing.",
)
.examples(&["myxstream deck package restart com.example.plugin --json"]);

pub(crate) static DECK_PACKAGE_PROFILES: Node = Node::group(
    "deck.package.profiles",
    "profiles",
    Some("List and install deck profiles bundled with a plugin"),
    "deck_package_profile_op",
    &[&DECK_PACKAGE_PROFILES_LIST, &DECK_PACKAGE_PROFILES_INSTALL],
)
.described(
    "\
Installed plugins can include ready-made deck profiles. The installation_id
for these commands is the same package id used as plugin_id in other package
commands. Find it in plugins[].id from deck package list --json.

1. Use deck package profiles list to find a bundled profile by name.
2. Pick a supported physical deck of the matching type. Find its serial and
   prepared flag in deck device list --json. Prepare it with deck authoring
   init if needed.
3. Use deck package profiles install with the installation id, serial and
   exact bundled profile name. The install result gives the deck daemon's generated
   profileId (32 lowercase hex characters). Use that id to select it.
   The bundle name identifies the input profile in the package.",
)
.examples(&["myxstream deck package profiles list com.example.plugin --json"]);

pub(crate) static DECK_PACKAGE_PROFILES_LIST: Node = Node::leaf(
    "deck.package.profiles.list",
    "list",
    Some("List a plugin's bundled deck profiles"),
    &[Arg::positional("installation_id").help(INSTALLATION_ID_HELP)],
)
.described(
    "\
Show profile name, intended deck type and installation information.
JSON returns listing.installationId and listing.profiles[] with name,
deviceType, importSupport and installed[].",
)
.examples(&["myxstream deck package profiles list com.example.plugin --json"]);

pub(crate) static DECK_PACKAGE_PROFILES_INSTALL: Node = Node::leaf(
    "deck.package.profiles.install",
    "install",
    Some("Install a bundled profile on a prepared physical deck"),
    &[
        Arg::positional("installation_id").help(INSTALLATION_ID_HELP),
        Arg::positional("serial").help(SERIAL_HELP),
        Arg::positional("profile_name").help("Exact bundled name from listing.profiles[].name in deck package profiles list --json, up to 512 characters"),
    ],
)
.described("\
The deck must match the profile's device type. The bundle's manifest
sets whether the profile is read-only. Check listing.profiles[].readonly
in deck package profiles list --json. If it is already on the deck, its
existing profile id is reused.
JSON gives profileId and installed (true for a new installation).
Use deck published select to select it.")
.examples(&[
    "myxstream deck package profiles install com.example.plugin DECK1 BUNDLED_PROFILE_NAME --json",
]);
