#!/usr/bin/env bash
# Install a Nasca release for the Nasca composite GitHub Action.
#
# Prefers the cargo-dist prebuilt archive for the runner platform (checksum
# verified) and falls back to `cargo install` when no archive exists or the
# caller asks for a source build.
#
# Environment (all optional):
#   INPUT_VERSION         release tag (v0.3.0), bare version (0.3.0), or "latest".
#                         Defaults to the action's own v* ref, else latest.
#   INPUT_INSTALL_METHOD  auto (default) | prebuilt | cargo
#   INPUT_TOKEN           GitHub token used by `gh release download`
#   GITHUB_ACTION_REF     `uses:` ref; a v* tag pins the default version
#   RUNNER_OS/RUNNER_ARCH runner platform (Linux|macOS|Windows, X64|ARM64)
#   GITHUB_PATH           receives the install directory when set
set -euo pipefail

repo="noemaforge/nasca"

die() {
  printf '::error::%s\n' "$*" >&2
  exit 1
}

version="${INPUT_VERSION:-}"
if [ -z "$version" ]; then
  case "${GITHUB_ACTION_REF:-}" in
    v*) version="$GITHUB_ACTION_REF" ;;
    *) version="latest" ;;
  esac
fi
method="${INPUT_INSTALL_METHOD:-auto}"
case "$method" in
  auto | prebuilt | cargo) ;;
  *) die "install-method must be auto, prebuilt or cargo (got '$method')" ;;
esac

resolve_latest() {
  if command -v gh >/dev/null 2>&1 && [ -n "${INPUT_TOKEN:-}" ]; then
    GH_TOKEN="$INPUT_TOKEN" gh release view --repo "$repo" --json tagName --jq .tagName
  else
    curl -fsSL "https://api.github.com/repos/${repo}/releases/latest" |
      sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n1 || true
  fi
}

install_cargo() {
  command -v cargo >/dev/null 2>&1 ||
    die "no prebuilt Nasca binary for this platform and cargo is not installed"
  local -a args=(install nasca --locked --force)
  if [ "$version" != "latest" ]; then
    args+=(--version "${version#v}")
  fi
  echo "Installing nasca with cargo: cargo ${args[*]}"
  cargo "${args[@]}"
  nasca --version
}

if [ "$method" = "cargo" ]; then
  install_cargo
  exit 0
fi

if [ "$version" = "latest" ]; then
  version="$(resolve_latest)"
  [ -n "$version" ] || die "could not resolve the latest Nasca release"
fi
tag="$version"
case "$tag" in
  v*) ;;
  *) tag="v$tag" ;;
esac

case "${RUNNER_OS:-Linux}-${RUNNER_ARCH:-X64}" in
  Linux-X64) triple=x86_64-unknown-linux-gnu && ext=tar.xz ;;
  Linux-ARM64) triple=aarch64-unknown-linux-gnu && ext=tar.xz ;;
  macOS-X64) triple=x86_64-apple-darwin && ext=tar.xz ;;
  macOS-ARM64) triple=aarch64-apple-darwin && ext=tar.xz ;;
  Windows-X64) triple=x86_64-pc-windows-msvc && ext=zip ;;
  *)
    if [ "$method" = "auto" ]; then
      echo "No prebuilt Nasca binary for ${RUNNER_OS:-?}/${RUNNER_ARCH:-?}; falling back to cargo." >&2
      install_cargo
      exit 0
    fi
    die "Nasca has no prebuilt binary for ${RUNNER_OS:-?}/${RUNNER_ARCH:-?}"
    ;;
esac

archive="nasca-${triple}.${ext}"
tmp=""
cleanup() { if [ -n "$tmp" ]; then rm -rf "$tmp"; fi; }
trap cleanup EXIT

# Download, verify and install the prebuilt archive. Returns non-zero (instead
# of exiting) so `auto` can fall back to a source install.
install_prebuilt() {
  tmp="$(mktemp -d)" || return 1
  echo "Downloading ${archive} from ${repo}@${tag}"
  if command -v gh >/dev/null 2>&1 && [ -n "${INPUT_TOKEN:-}" ]; then
    GH_TOKEN="$INPUT_TOKEN" gh release download "$tag" --repo "$repo" \
      --pattern "$archive" --pattern "${archive}.sha256" --dir "$tmp" || return 1
  else
    base="https://github.com/${repo}/releases/download/${tag}"
    curl -fsSL -o "${tmp}/${archive}" "${base}/${archive}" || return 1
    curl -fsSL -o "${tmp}/${archive}.sha256" "${base}/${archive}.sha256" || return 1
  fi

  expected="$(awk '{print $1}' "${tmp}/${archive}.sha256")"
  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "${tmp}/${archive}" | awk '{print $1}')"
  else
    actual="$(shasum -a 256 "${tmp}/${archive}" | awk '{print $1}')"
  fi
  if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
    printf '::error::checksum mismatch for %s (expected %s, got %s)\n' \
      "$archive" "'${expected}'" "'${actual}'" >&2
    return 1
  fi
  echo "Checksum verified."

  case "$ext" in
    zip) unzip -q "${tmp}/${archive}" -d "${tmp}/unpacked" || return 1 ;;
    *)
      mkdir -p "${tmp}/unpacked" &&
        tar -xf "${tmp}/${archive}" -C "${tmp}/unpacked" || return 1
      ;;
  esac
  bin="$(find "${tmp}/unpacked" -type f \( -name nasca -o -name nasca.exe \) | head -n1 || true)"
  if [ -z "$bin" ]; then
    printf '::error::nasca binary not found inside %s\n' "$archive" >&2
    return 1
  fi

  bindir="${RUNNER_TEMP:-/tmp}/nasca-action/bin"
  mkdir -p "$bindir" || return 1
  mv "$bin" "$bindir/" || return 1
  chmod +x "$bindir"/* || true
  if [ -n "${GITHUB_PATH:-}" ]; then
    echo "$bindir" >>"$GITHUB_PATH"
  fi
  "${bindir}/$(basename "$bin")" --version
}

if install_prebuilt; then
  exit 0
fi
if [ "$method" = "auto" ]; then
  echo "Prebuilt install failed; falling back to cargo." >&2
  rm -rf "$tmp"
  tmp="" # nothing left for the exit trap
  install_cargo
  exit 0
fi
die "failed to install the prebuilt Nasca release"
