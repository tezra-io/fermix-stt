# TinyASR, vendored

- **Upstream:** https://github.com/dkaraush/tinyasr
- **Commit:** `c2e03f26442ab2e4b9e14c3919a85eede2f86d84` (2026-12-29)
- **License:** Apache-2.0 (`LICENSE` beside this file). fermix-stt's release
  packages carry it with the binary.

## Why it is vendored

- The release of `tinyasr` on crates.io, 0.1.0, is **GPL-3.0-or-later**: it was
  published before the project moved to Apache-2.0. fermix-stt never depends on
  it.
- A git dependency would fetch the whole repository, which holds every
  language pack (about 1.4 GB), on every clean build.

## What was copied

The crate as its own `Cargo.toml` `include` names it: `Cargo.toml`,
`README.md`, `LICENSE`, `include/**` and `src/**`, at the commit above, as git
tracks them. Nothing else of the repository (models, examples, the browser
build) is here: fermix-stt's daemon installs the packs, pinned to a revision
and a sha256.

## What was changed

Only `Cargo.toml`, in two places:

1. Its `[profile.release]` section was removed. Cargo ignores a dependency's
   profile, so it would only mislead; fermix-stt's own profile builds it.
2. A `[lints.rust]` section allows `dead_code`: the library keeps one field it
   never reads (`LangInfo::code0`), which fermix-stt's warnings-as-errors build
   would otherwise refuse.

No source file was changed.

## Updating

Copy the same files from the new commit over these, re-apply the two
`Cargo.toml` changes, update the commit above, and run the whole test suite with
`--include-ignored` (`scripts/fetch-test-pack.sh` first), which recognizes real
speech with a pack. A library version that changes the pack format also moves
the packs the daemon pins.
