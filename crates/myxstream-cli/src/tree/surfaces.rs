//! The surface, diagnostic and settings-file nodes (`doctor`, `gui`, `bar`,
//! `virtual-deck`, `diagnostics` and `config`).

use super::{Arg, Node};

pub(crate) static DOCTOR: Node = Node::leaf(
    "doctor",
    "doctor",
    Some("Check required programs, audio plugins and settings files"),
    &[],
)
.described(
    "Check local prerequisites and validate settings using the daemon programs in offline mode. A failed check writes its report to stderr, in JSON when requested.
JSON gives allPresent for required prerequisites, prerequisites[] with name, required, present and fix,
and settings.valid and settings.components for the offline checks.",
)
.examples(&["myxstream doctor", "myxstream doctor --json"]);

pub(crate) static GUI: Node = Node::leaf(
    "gui",
    "gui",
    Some("Start, stop or check the mixer app"),
    &[Arg::positional("action")
        .optional()
        .choices(&["start", "stop", "restart", "status"])
        .default_str("start")
        .help("User service action. Defaults to start")],
)
.described(
    "Control the mixer app's user service.
With status --json, read surface, installed, running, state and pid (null when absent).",
)
.examples(&["myxstream gui status --json", "myxstream gui start"]);

pub(crate) static BAR: Node = Node::leaf(
    "bar",
    "bar",
    Some("Manage the desktop bar panel"),
    &[Arg::positional("action")
        .optional()
        .choices(&["start", "stop", "restart", "open", "toggle", "status"])
        .default_str("start")
        .help("Defaults to start. Use open to show the panel or toggle to switch its visibility")],
)
.described("Start enables the desktop bar integration and stop disables it. With status --json, read surface, installed, enabled and active.")
.examples(&["myxstream bar status --json", "myxstream bar open"]);

pub(crate) static VIRTUAL_DECK: Node = Node::group(
    "virtual-deck",
    "virtual-deck",
    Some("Show, hide, toggle or stop an on-screen virtual deck"),
    "virtual_deck_op",
    &[
        &VIRTUAL_DECK_SHOW,
        &VIRTUAL_DECK_HIDE,
        &VIRTUAL_DECK_TOGGLE,
        &VIRTUAL_DECK_STOP,
    ],
)
.described("Control an on-screen deck that already exists. Use deck device virtual list to find available virtual decks.")
.examples(&["myxstream virtual-deck show DEVICE_ID"]);

pub(crate) static VIRTUAL_DECK_SHOW: Node = virtual_deck_leaf(
    "virtual-deck.show",
    "show",
    "Show an on-screen virtual deck",
    "Start the selected deck's window service and show its window.",
    &["myxstream virtual-deck show DEVICE_ID"],
);

pub(crate) static VIRTUAL_DECK_HIDE: Node = virtual_deck_leaf(
    "virtual-deck.hide",
    "hide",
    "Hide an on-screen virtual deck",
    "Hide the selected deck and keep its window service running.",
    &["myxstream virtual-deck hide DEVICE_ID"],
);

pub(crate) static VIRTUAL_DECK_TOGGLE: Node = virtual_deck_leaf(
    "virtual-deck.toggle",
    "toggle",
    "Toggle an on-screen virtual deck",
    "Show a hidden deck or hide a visible deck. If the visible deck is on another workspace, toggle can bring it here.",
    &["myxstream virtual-deck toggle DEVICE_ID"],
);

pub(crate) static VIRTUAL_DECK_STOP: Node = Node::leaf(
    "virtual-deck.stop",
    "stop",
    Some("Stop an on-screen virtual deck's window service"),
    &[Arg::positional("device_id")
        .optional()
        .help("Virtual device id from [].deviceId in deck device virtual list --json. Omit to stop the sole loaded window service")],
)
.described("Stop the window service and keep the saved deck. If several services are loaded, pass the id explicitly.")
.with_help_details(virtual_deck_output)
.examples(&["myxstream virtual-deck stop DEVICE_ID"]);

static VIRTUAL_DECK_ARGS: [Arg; 1] = [Arg::positional("device_id").optional().help(
    "Virtual device id from [].deviceId in deck device virtual list --json. Omit to select the sole virtual deck",
)];

const fn virtual_deck_leaf(
    id: &'static str,
    word: &'static str,
    help: &'static str,
    description: &'static str,
    examples: &'static [&'static str],
) -> Node {
    Node::leaf(id, word, Some(help), &VIRTUAL_DECK_ARGS)
        .described(description)
        .with_help_details(virtual_deck_output)
        .examples(examples)
}

fn virtual_deck_output() -> String {
    String::from(
        "Success prints a status line to stdout. With --json, read message and, when a deck
was selected, deviceId. The reply includes pid when the command starts or finds
a running window process.",
    )
}

pub(crate) static DIAGNOSTICS: Node = Node::leaf(
    "diagnostics",
    "diagnostics",
    Some("Inspect or record daemon health"),
    &[
        Arg::positional("action")
            .optional()
            .choices(&["show", "export", "certify"])
            .default_str("show")
            .help("Defaults to show. Use export to save a snapshot or certify to sample health over time"),
        Arg::positional("path")
            .optional()
            .help("Local JSON destination. Required for export, omitted for show and certify"),
        Arg::option(&["--duration"], "duration")
            .float()
            .metavar("DURATION")
            .help("Sampling duration, 0.01 to 86400 seconds. Defaults to 5 seconds, or 8 hours with --soak"),
        Arg::option(&["--interval"], "interval")
            .float()
            .metavar("INTERVAL")
            .default_float(0.5)
            .help("Time between samples, 0.01 to 60 seconds (default 0.5)"),
        Arg::flag(&["--soak"], "soak")
            .help("Request eight-hour stability sampling. --duration can override the default duration"),
        Arg::option(&["--output"], "output")
            .metavar("OUTPUT")
            .help("Local path for a private JSON copy of the certification report. Omit to print the report only"),
    ],
)
.described(
    "Show and export collect one health snapshot from both daemons.
Certify samples both daemons and checks for drops, stalls and other stability problems.
The display queue check compares pending work with capacity in samples that report both.
If no sample has both gauges, the check is not-run and does not fail certification.
With --soak, certify checks whether sampling lasted eight hours. The final sample can finish after the requested duration.
Use --duration, --interval, --soak and --output with certify.
With --json, show gives overall, generatedAt and components.audio and components.deck.
Each component has available and either diagnostics or reason. Export prints path and overall.
Certify gives outcome, samples, durationSeconds, checks[] (id, status, detail) and optional output.",
)
.examples(&[
    "myxstream diagnostics show --json",
    "myxstream diagnostics export ~/diagnostics.json",
    "myxstream diagnostics certify --soak --output ~/certification.json",
]);

pub(crate) static CONFIG_CHECK: Node = Node::leaf(
    "config.check",
    "check",
    Some("Validate settings files and report problems"),
    &[],
)
.described("Check settings without connecting to either daemon. Exit 1 means a settings file failed, was busy or could not be checked. A failed report goes to stderr in the selected format.
With --json, read valid and components[] (component, state, failure, stores).
Each store has store, path, state, items, failedCount and failures.
A usable deck store lists invalid saved records as warnings with their locations.
Warnings alone exit 0. With --json, read level, path and reason in components[].stores[].warnings[].
Use myxstream deck --help for commands to clear invalid saved records.")
.examples(&["myxstream config check --json"]);

pub(crate) static CONFIG_RESTORE_BACKUP: Node = Node::leaf(
    "config.restore-backup",
    "restore-backup",
    Some("Replace a settings file with its backup without prompting"),
    &[Arg::positional("file").help(
        "Settings path containing /, bare filename for a single-file store, or store name. For a specific deck or plugin, give its path or use device_settings:ID or plugin_settings:PACKAGE_ID",
    )],
)
.described(
    "Replace the current settings file with its validated backup without prompting.
A backup holds the previous file from the most recent save that updated the backup.
At most one backup is kept per file. Restoring again without a new save does not go further back.
Mixer changes made within about one second of each other are saved and undone together.
A mixer change still waiting to be saved is discarded when the restore succeeds.
Saves of plugin-written control settings keep the existing deck catalogue backup.
Explicitly clearing plugin settings deletes their backup. Normal operation only reads the cache index.
If the primary exists and differs from the backup, the restore keeps it as <file>.failed-<ID>,
even when the primary was valid. An identical primary stays in place without a copy.
The daemon that owns the file applies the restore, or the offline tool does it when that daemon is stopped.
Use config check to discover store names and paths. Use deck device list --json for devices[].deviceId
and deck package list --json for plugins[].id.
With --json, read store, itemId, path and route (daemon or offline).
Online storeState is armed (saving is enabled), failed (saving is disabled), or durability_uncertain (the daemon must re-read the file). Offline, revision, daemonPath and storeState are null. directoryMismatch flags a differing daemon path.",
)
.examples(&["myxstream config restore-backup mixer.toml"]);

pub(crate) static CONFIG: Node = Node::group(
    "config",
    "config",
    Some("Check settings files or restore a backup"),
    "op",
    &[&CONFIG_CHECK, &CONFIG_RESTORE_BACKUP],
)
.described(
    "1. Run myxstream config check to validate settings and identify the affected file.
2. To replace it with its validated backup, run myxstream config restore-backup with the reported file or store.",
)
.examples(&["myxstream config check"]);
