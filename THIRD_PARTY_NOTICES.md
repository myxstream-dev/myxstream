# Third-party notices

myXstream is licensed under GPL-3.0-or-later. This file lists what the repository
carries from other parties and how its dependencies are licensed.
`ACKNOWLEDGEMENTS.md` credits the projects, documentation and tools myXstream
builds on without carrying them.

## Fonts carried in this repository

The deck renderer bundles three faces of Aileron, from dotcolon, under
CC0 1.0 Universal. The files, their source and their digests are listed in
`crates/myxstream-render/assets/README.md`.

No other third-party source or asset is carried.

## Rust crate dependencies

Crates are fetched at build time and are not copied into this repository.
`Cargo.lock` names the exact versions. Each binary package includes the licence
notices for the crates in its release build in `THIRD_PARTY_CRATES.html`,
beside `LICENSE`. The package build generates that file from `about.toml`.

## Assets made for this project

Sound effects: `crates/myxstream-sounds/assets/PROVENANCE.md`. They are
distributed under the terms of the plan they were generated under and are not
covered by the GPL.
Artwork and icons: the `README.md` or `SOURCE.md` beside each asset set.
