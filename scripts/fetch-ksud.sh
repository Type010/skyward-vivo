#!/bin/bash
# Fetch KernelSU's arm64 libksud.so from its official release into the
# resources the packer reads. The binary is not kept in the repository.
#
# The newest release is used by default. Set KSUD_RELEASE to a tag, such as
# v3.3.1, to hold a build to that release.
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
RELEASE=${KSUD_RELEASE:-latest}
if [ "$RELEASE" = latest ]; then
  API=https://api.github.com/repos/tiann/KernelSU/releases/latest
else
  API="https://api.github.com/repos/tiann/KernelSU/releases/tags/$RELEASE"
fi
OUT="$ROOT/resources/ksud/libksud.so"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

token=${GH_TOKEN:-${GITHUB_TOKEN:-}}
auth=()
if [ -n "$token" ]; then
  auth=(-H "Authorization: Bearer $token")
fi

tag=
url=
if curl -fsSL --retry 3 "${auth[@]}" -o "$tmp/release.json" "$API"; then
  tag=$(grep -o '"tag_name": *"[^"]*"' "$tmp/release.json" | head -1 | sed -E 's/.*"(v[^"]+)".*/\1/')
  url=$(grep -o '"browser_download_url": *"[^"]*\.apk"' "$tmp/release.json" | head -1 | sed -E 's/.*"(https:[^"]+)".*/\1/')
  if [ -z "$url" ]; then
    url=$(grep -o '"browser_download_url": *"[^"]*ksud-aarch64-linux-android"' "$tmp/release.json" | head -1 | sed -E 's/.*"(https:[^"]+)".*/\1/')
  fi
fi

# The API is rate-limited without a token. The standalone patcher has a
# stable name under every release, so it can be taken from the release's
# latest redirect instead.
if [ -z "$url" ]; then
  if [ "$RELEASE" = latest ]; then
    url=https://github.com/tiann/KernelSU/releases/latest/download/ksud-aarch64-linux-android
  else
    url="https://github.com/tiann/KernelSU/releases/download/$RELEASE/ksud-aarch64-linux-android"
  fi
  tag=${tag:-$RELEASE}
  echo "GitHub's API did not answer; taking the standalone patcher instead" >&2
fi

echo "fetching ${tag:-$RELEASE}: $url"
curl -fsSL --retry 3 -o "$tmp/release" "$url"
case "$url" in
  *.apk)
    unzip -p "$tmp/release" lib/arm64-v8a/libksud.so > "$tmp/libksud.so" || {
      echo "the KernelSU package holds no lib/arm64-v8a/libksud.so" >&2
      exit 1
    }
    ;;
  *)
    cp "$tmp/release" "$tmp/libksud.so"
    ;;
esac

# ELF64, little endian, e_machine AArch64 (0xb7).
hex=$(od -An -v -tx1 -N20 "$tmp/libksud.so" | tr -d ' \n')
case "$hex" in
  7f454c46*) ;;
  *)
    echo "the KernelSU release holds a patcher that is not an ELF" >&2
    exit 1
    ;;
esac
if [ "${hex:36:4}" != b700 ]; then
  echo "the KernelSU release holds a patcher that is not an AArch64 ELF" >&2
  exit 1
fi

mkdir -p "$ROOT/resources/ksud"
cp "$tmp/libksud.so" "$OUT"
chmod 0644 "$OUT"
echo "wrote $OUT (${tag:-$RELEASE}, sha256 $(sha256sum "$OUT" | cut -d' ' -f1))"
