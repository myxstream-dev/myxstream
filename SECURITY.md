# Security

## Reporting a vulnerability

Send the report to <info@myxstream.app>. Do not open a public issue.

Include the myXstream version, what an attacker can do and the steps that show it. Reports are acknowledged by reply.

## Supported versions

Only the latest release receives security fixes.

## Release Validation

Every release passes these checks before anything is published:

- **Dependencies.** cargo-deny checks every crate against the RustSec advisory database, the licence allowlist, banned crates and permitted sources, on every change.
- **Only the production source code is published.** The published tree is built from an explicit list of paths, and the list of source files is taken from the compiler's own record of what the release build reads. Specifications, development tooling and tests are not published.
- **Secrets.** TruffleHog scans the full history of the published repository, the source about to be published and the contents of every package, including the text inside the compiled programs.
- **Signed packages.** Every package and the repository database are signed with the release key, which the installer checks.

## What to know about plugins

Stream Deck SDK plugins are third-party programs. myXstream starts an installed plugin with the rights of the user account, after one question at install time, and does not confine it. Install only plugins that are trusted. See [docs/plugins.md](docs/plugins.md).
