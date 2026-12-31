#!/usr/bin/env bash
# Fetch the en-ru-uk pack the ignored tests recognize with into
# models/en-ru-uk/, at the Hugging Face revision the daemon pins, and check
# each download's sha256 before it is unzipped. The binary itself downloads
# nothing: in the product the daemon installs the pack.
set -euo pipefail

REVISION=0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239
BASE="https://huggingface.co/TelegramMessenger/TinyASR/resolve/${REVISION}/models"
DEST="$(cd "$(dirname "$0")/.." && pwd)/models/en-ru-uk"

fetch() {
  local name=$1 sha=$2 out=$3
  local gz="${DEST}/${name}.part"
  curl -fsSL --retry 3 -o "${gz}" "${BASE}/${name}"
  echo "${sha}  ${gz}" | shasum -a 256 -c --status || {
    echo "fetch-test-pack: ${name} does not match its pinned sha256" >&2
    rm -f "${gz}"
    exit 1
  }
  gunzip -c "${gz}" > "${DEST}/${out}"
  rm -f "${gz}"
}

mkdir -p "${DEST}"
fetch en-ru-uk.tzf.gz 5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53 model.tzf
fetch silero_vad.onnx.gz 4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13 silero_vad.onnx
echo "fetch-test-pack: ${DEST}"
