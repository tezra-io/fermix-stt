#!/usr/bin/env bash
# Checks that protocol/ is the Fermix daemon's export, byte for byte: the files
# under apps/fermix_core/priv/stt/ at the engine commit that protocol.source
# names, no more and no fewer. A hand edit, a stale copy or a missing file fails
# with the difference.
#
#   scripts/verify-protocol.sh
#
# To re-vendor: copy the engine's apps/fermix_core/priv/stt/ over protocol/ and
# put that engine commit in protocol.source, in the same change.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
engine="https://github.com/tezra-io/fermix.git"
export_dir="apps/fermix_core/priv/stt"

commit="$(tr -d '[:space:]' < "$root/protocol.source")"
if [[ ! "$commit" =~ ^[0-9a-f]{40}$ ]]; then
  echo "protocol.source must hold one full engine commit (40 hex characters), not '$commit'." >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Only the export's blobs are fetched: the commit's tree comes without blobs,
# and the checkout of one folder asks for the few it needs.
git -C "$work" init -q
git -C "$work" remote add engine "$engine"
git -C "$work" fetch -q --depth 1 --filter=blob:none engine "$commit"
if ! git -C "$work" cat-file -e "FETCH_HEAD:$export_dir"; then
  echo "Engine commit $commit has no $export_dir: protocol.source names the wrong commit." >&2
  exit 1
fi
git -C "$work" checkout -q FETCH_HEAD -- "$export_dir"

if ! diff -r "$work/$export_dir" "$root/protocol"; then
  echo "protocol/ is not the daemon's export at engine commit $commit." >&2
  echo "Re-vendor $export_dir from that commit, or set protocol.source to the commit protocol/ was copied from." >&2
  exit 1
fi
echo "protocol/ is the daemon's export at engine commit $commit."
