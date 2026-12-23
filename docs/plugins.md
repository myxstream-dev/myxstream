# Plugins

Plugins add actions to the Keys and Dials lists in myXstream. An action
can appear in either list or both, depending on the controls the plugin
supports. Once you place an action, select it and choose **Configure action…**
if the plugin provides a settings page.

The [plugin support table](plugin-support.md) lists the available SDK features.

## Choose a package

myXstream runs native Linux plugins built for your computer and JavaScript
plugins that use Node.js. Node.js plugins need Node.js 20 or newer on
myXstream's search path. You can install one before Node.js is ready.
The plugin shows **Needs Node.js 20 or newer** until it can start. After
installing a suitable Node.js version, use **Restart** on the plugin row.
Plugins that run their main program in HTML and plugins that only ship a
Windows executable are unsupported. Supported plugins can still use HTML
for their settings pages.

## Install

Open **Settings → Plugins**, choose **Install plugin…** and select the
downloaded package file. The confirmation shows the name, author, version,
runtime and source file. Choose **Install** after reviewing the details.
If the package asks for features myXstream does not provide, the dialogue
lists them below the access notice. You can still install the package.
myXstream enables a first installation and tries to start it immediately.

> This plugin will run with your account's full access: it can read and change your files, use the network and run other programs. Install it only if you trust where it came from.

From a terminal, run `myxstream deck package install /path/to/package.streamDeckPlugin`
and confirm the same warning. Use `myxstream deck package list` to find the
plugin's ID. Installing another version of the same plugin keeps its
assignments and settings. The confirmation shows both versions.

## Restart, read logs and remove

Choose **Restart** on the enabled plugin's row or run
`myxstream deck package restart PLUGIN_ID`. This also resets the automatic
restart limit after repeated failures. Plugin output is in
`$XDG_STATE_HOME/myxstream/logs/plugins/PLUGIN_ID.log`. If
`XDG_STATE_HOME` is unset, look under `~/.local/state`. The previous log,
when present, ends in `.log.1`.

Choose **Remove…** on the plugin's row and review the affected controls
before confirming. From a terminal, run `myxstream deck package remove-preview PLUGIN_ID`.
Then pass its token to
`myxstream deck package remove PLUGIN_ID --preview-token TOKEN --confirm`. A key can show **Missing** when its assigned action is absent,
for example after removal or when a layout uses a plugin you have yet to
install. The assignment stays in place. Removal deletes the plugin’s files
and logs, and keeps its settings only while an assigned control remains.
Reinstall the matching plugin to reactivate its controls with their saved
settings, or remove the assignments to delete those settings. An installed
action that cannot currently run shows **Unavailable**.

A key's plugin settings and package-relative resource references stay with
its profile even when the plugin is missing.

## What exports and backups leave out

A profile export (`.myxprofile`) and a bundled-profile export
(`.streamDeckProfile`) keep the controls' settings, but replace the values
of fields named `password`, `secret`, `token`, `access_token`,
`refresh_token`, `api_key`, `apikey` or `authorization` with
`Enter this again after import`. This applies regardless of capitalisation
and includes nested fields. Both exports leave out all plugin-wide
settings. The export summary lists the required plugins. After importing,
re-enter the replaced values and set up any plugin-wide settings missing
on the destination, including signing in where required.

A device backup (`.myxbackup`) keeps the original control settings,
including sign-in details, and includes any saved plugin-wide settings for
plugins used by controls anywhere in the backup. Keep the backup private.
myXstream warns before restoring plugin-wide settings because restore
replaces the included plugins' settings across all decks on the machine.
The result lists which plugins' settings were written, replaced or could
not be applied. Re-enter any sign-in details still missing after the restore.
