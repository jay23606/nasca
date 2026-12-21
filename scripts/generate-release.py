#!/usr/bin/env python3
"""Generate the cargo-dist release workflow with a green-commit guard.

dist owns .github/workflows/release.yml, but four local adjustments are kept
here instead of being hand-edited into the generated file:

* the guard below, run before any dist command, requires full green CI for the
  exact release commit (see scripts/require-green-ci.py);
* dist refuses to regenerate CI that its own config marks `allow-dirty`, so the
  snapshot drops that exemption (the real dist-workspace.toml keeps it);
* the release workflow only runs for `v*` tags, not every semver-looking tag;
* a `publish-crate` job publishes the tagged version to crates.io after the
  GitHub release succeeds (skipped when that version is already published), so
  a release does not need a manual `cargo publish`.

Generation happens in an isolated snapshot of the tracked and unignored files,
so `--check` never edits the worktree.
"""

import argparse
import difflib
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = Path(".github/workflows/release.yml")
DIST_TAG_PATTERN = "      - '**[0-9]+.[0-9]+.[0-9]+*'\n"
TAG_PATTERN = "      - 'v*'\n"
# dist's host job permits skipped builds, but requires the plan job to succeed.
GUARD = """      - name: Require successful CI for the exact release commit
        env:
          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}
        run: python3 scripts/require-green-ci.py
"""


def generate():
    if shutil.which("dist") is None:
        raise SystemExit("dist not found on PATH; install cargo-dist 0.34.0")
    files = (
        subprocess.check_output(
            ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
            cwd=ROOT,
        )
        .decode()
        .split("\0")
    )
    with tempfile.TemporaryDirectory(prefix="nasca-release-") as scratch:
        snapshot = Path(scratch)
        for name in set(files) - {""}:
            source = ROOT / name
            if source.is_file():
                destination = snapshot / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, destination)
        config = snapshot / "dist-workspace.toml"
        config.write_text(
            config.read_text().replace('allow-dirty = ["ci"]', "allow-dirty = []")
        )
        # The snapshot has no .git of its own. If TMPDIR is inside this
        # repository, git would otherwise discover the real repository above
        # it and dist could rewrite the worktree instead of the snapshot.
        # A ceiling at the snapshot's parent stops discovery there (git never
        # searches the ceiling directory itself).
        env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(snapshot.parent)}
        subprocess.run(
            ["dist", "generate", "--mode", "ci"], cwd=snapshot, check=True, env=env
        )
        workflow = (snapshot / WORKFLOW).read_text()
    anchor = "      - name: Install dist\n"
    if workflow.count(anchor) != 2:
        raise RuntimeError(
            "cargo-dist template changed; review the pre-plan guard insertion"
        )
    workflow = workflow.replace(anchor, GUARD + anchor, 1)
    plan_permissions = "  plan:\n    runs-on: \"ubuntu-22.04\"\n"
    if workflow.count(plan_permissions) != 1:
        raise RuntimeError(
            "cargo-dist plan job changed; review the guard permissions"
        )
    workflow = workflow.replace(
        plan_permissions,
        "  plan:\n"
        "    permissions:\n"
        "      actions: read\n"
        "      contents: write\n"
        "    timeout-minutes: 15\n"
        "    runs-on: \"ubuntu-22.04\"\n",
    )
    if workflow.count(DIST_TAG_PATTERN) != 1:
        raise RuntimeError(
            "cargo-dist tag trigger changed; review the v* tag narrowing"
        )
    workflow = workflow.replace(DIST_TAG_PATTERN, TAG_PATTERN)
    workflow = insert_publish_crate_job(workflow)
    return "# Regenerate with: python3 scripts/generate-release.py\n" + workflow


def insert_publish_crate_job(workflow):
    """Append the crates.io publish job after the cargo-dist jobs.

    Pinned action revisions are reused from the generated workflow so this
    stays in step with dist's own pins. The version check makes retries safe:
    a re-run after a partial failure skips an already-published version
    instead of failing on it.
    """
    checkout = next(
        (
            line.strip().removeprefix("- ")
            for line in workflow.splitlines()
            if "uses: actions/checkout@" in line
        ),
        None,
    )
    # The release workflow itself needs no Rust toolchain (dist ships
    # prebuilt binaries), so reuse the pin the test CI already installs.
    ci = (ROOT / ".github/workflows/ci.yml").read_text()
    toolchain = next(
        (
            line.strip()
            for line in ci.splitlines()
            if "uses: dtolnay/rust-toolchain@" in line
        ),
        None,
    )
    if checkout is None or toolchain is None:
        raise RuntimeError(
            "cargo-dist template changed; review the publish-crate job pins"
        )
    job = f"""
  publish-crate:
    needs:
      - host
    # The GitHub release must exist first, and a failed build must not publish
    # a crate. The version check below makes re-runs idempotent.
    if: ${{{{ always() && needs.host.result == 'success' }}}}
    runs-on: "ubuntu-22.04"
    permissions:
      contents: read
    steps:
      - {checkout}
        with:
          persist-credentials: false
      - {toolchain}
        with:
          toolchain: stable
      - name: Publish to crates.io
        env:
          CARGO_REGISTRY_TOKEN: ${{{{ secrets.CARGO_REGISTRY_TOKEN }}}}
        run: |
          version=$(sed -n 's/^version = "\\(.*\\)"/\\1/p' Cargo.toml | head -1)
          if curl -fsS -o /dev/null "https://crates.io/api/v1/crates/nasca/${{version}}"; then
            echo "nasca ${{version}} is already on crates.io; nothing to publish"
          else
            cargo publish --locked
          fi
"""
    return workflow.rstrip("\n") + "\n" + job


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    workflow = generate()
    path = ROOT / WORKFLOW
    if args.check:
        existing = path.read_text()
        if existing != workflow:
            print(
                "".join(
                    difflib.unified_diff(
                        existing.splitlines(True),
                        workflow.splitlines(True),
                        fromfile=str(WORKFLOW),
                        tofile="expected release workflow",
                    )
                ),
                end="",
            )
            parser.exit(1, "Run python3 scripts/generate-release.py\n")
    else:
        path.write_text(workflow)


if __name__ == "__main__":
    main()
