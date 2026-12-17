# Releasing Nasca

Checklist for cutting a `nasca` release. Everything is manual today;
`cargo-dist` will automate the GitHub release assets once it is wired into CI.

## 0. Preconditions

- [ ] `version` in `Cargo.toml` matches the release and `Cargo.lock` is up to
      date (`cargo build --locked` succeeds).
- [ ] `CHANGELOG.md` has an entry for the version under its heading.
- [ ] `docs/release-notes/vX-Y-Z.mdx` covers features, fixes, and known limits
      (it is published at `https://vimanam.dev/nasca/release-notes/vX-Y-Z/`).
- [ ] Release prep (version, `CHANGELOG.md`, release notes) is expected to be
      uncommitted at this point; `main` is up to date with `origin/main`.

## 1. Verify

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo publish --dry-run --locked
(cd site && npm ci --no-audit --no-fund && npm run build)
```

## 2. Commit and tag

```bash
git add -A
git commit -m "release: v0.1.0"
git tag -fa v0.1.0 -m "nasca 0.1.0"
git push origin main
git push origin v0.1.0
```

Release prep may already have created a local annotated tag `v0.1.0` (it is
**not** pushed). `-f` moves it onto the release commit; skip the `tag` line if
no tag exists yet.

Never move a tag that has already been pushed or used for a GitHub release.

## 3. Publish to crates.io

Create a token at <https://crates.io/settings/tokens> (scopes: `publish-new`,
`publish-update`) and either run `cargo login` (stores it in
`~/.cargo/credentials.toml`) or export `CARGO_REGISTRY_TOKEN` for the session.
Never commit the token.

Confirm the name is still free, then publish:

```bash
curl -s https://crates.io/api/v1/crates/nasca   # 404 / "does not exist" = free
cargo publish --dry-run --locked
cargo publish --locked
```

Publishing is effectively irreversible: a published version cannot be
overwritten or reused, and yanking only hides it. Double-check the version and
the packaged file list (`cargo package --list --locked`) first.

## 4. GitHub release

The release binary is built locally until `cargo-dist` is configured:

```bash
cargo build --release --locked
strip target/release/nasca   # optional; shrinks the asset
# Plain-markdown notes: strip the MDX frontmatter and Starlight components.
sed '1,/^---$/d; /^---$/d' docs/release-notes/v0-1-0.mdx \
  | sed 's/<[A-Z][A-Za-z]*[^>]*>//g' > /tmp/nasca-release-notes.md
# Replace the asset triple with your build target.
gh release create v0.1.0 \
  --title "Nasca 0.1.0" \
  --notes-file /tmp/nasca-release-notes.md \
  target/release/nasca#nasca-x86_64-unknown-linux-gnu
```

`--notes-file` must be plain Markdown, not the MDX page: GitHub shows MDX
frontmatter as text and does not render `<Badge>` components. The asset
triple `path#asset-name` uses this maintainer's Linux target
(`x86_64-unknown-linux-gnu`); substitute the platform you built.

Once cargo-dist is added, pushing the tag runs the release workflow instead:
it builds the platform archives and shell installer and attaches them to the
release, so do not create the release by hand then.

## 5. After the release

- [ ] Check the crates.io page and the docs.rs build.
- [ ] Check that the docs deployment picked up the release notes.
- [ ] Announce and close the tracking issue.
