# Releasing postui

Releases are built and published by [dist](https://axodotdev.github.io/cargo-dist/book/)
(formerly cargo-dist). Pushing a version tag such as `v1.0.0` runs
`.github/workflows/release.yml`, which:

1. runs the same fmt, clippy and test gates as every push to main
   (`.github/workflows/checks.yml`), alongside the builds, on macOS and
   Linux;
2. builds `postui` for four targets: `aarch64-apple-darwin` and
   `x86_64-apple-darwin` (both on the arm64 macOS runner),
   `x86_64-unknown-linux-gnu` (Ubuntu 22.04, so glibc 2.35 or newer) and
   `aarch64-unknown-linux-gnu` (GitHub's arm64 Ubuntu 22.04 runner);
3. only if the gates and every build passed, creates the GitHub Release with
   a `.tar.xz` and `.sha256` per target, a shell installer
   (`postui-installer.sh`) and a source tarball;
4. pushes the Homebrew formula to the tap `chawkinsuf/homebrew-tap`.

Windows isn't built, and nothing is published to crates.io.

Users then install with either of:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/chawkinsuf/postui/releases/latest/download/postui-installer.sh | sh
brew install chawkinsuf/tap/postui
```

The shell installer puts `postui` in `~/.local/bin` (`install-path` in
`dist-workspace.toml`; `POSTUI_INSTALL_DIR` overrides it for one install)
and adds that directory to `PATH` through an env script it keeps, with its
install receipt, in `~/.config/postui/` (`$XDG_CONFIG_HOME/postui` when
set).

The configuration is `dist-workspace.toml`. `release.yml` is generated from
it: never edit `release.yml` by hand. dist refuses to plan a release whose
`release.yml` differs from what it would generate (`dist plan` shows the
same error locally), so a hand edit stops the release in its first job.

## One-time setup

Done once, by hand, before the first release:

1. **Make the repository public** (`chawkinsuf/postui`), if it isn't. GitHub's
   arm64 Linux runner (`ubuntu-22.04-arm`) is free only for public
   repositories; in a private one the `aarch64-unknown-linux-gnu` build
   never gets a runner.
2. **Create the tap repository** `chawkinsuf/homebrew-tap` on GitHub:
   public (Homebrew clones it without credentials), with a README so it has
   a default branch. dist manages postui's formula in it
   (`Formula/postui.rb`); other projects can publish their own formulas to
   the same tap.
   Its commits are authored as `axo bot <admin+bot@axo.dev>`: dist's
   template sets that identity, and it can't be changed without editing
   `release.yml`. That is accepted (the user's answer on #116: "Axo bot is
   fine I guess").
3. **Create a token that can push to the tap.** Either:
   - a fine-grained personal access token: resource owner `chawkinsuf`,
     repository access "Only select repositories" → `homebrew-tap`,
     repository permission **Contents: Read and write**; or
   - a classic personal access token with the `repo` scope (what dist's
     docs describe).

   Note its expiry date: when it expires, the Homebrew step fails (the
   GitHub Release itself is still published) until a new token is stored.
4. **Store it as a secret** on `chawkinsuf/postui`: Settings → Secrets and
   variables → Actions → New repository secret, named exactly
   `HOMEBREW_TAP_TOKEN`.

The GitHub Release itself needs no secret: `release.yml` asks for
`contents: write` on the workflow's own token.

## Cutting a release

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (both crates
   take it from there), then run `cargo check` so `Cargo.lock` picks up the
   new version. CI builds with `--locked`, so the lock file must be
   committed with it.
2. Commit both, merge to main as usual and push main. The `build` workflow
   runs the gates on it.
3. Tag the merge commit and push the tag:

   ```sh
   git tag -a v1.2.3 -m "postui 1.2.3"
   git push origin v1.2.3
   ```

   The tag must be `v` plus exactly the version in `Cargo.toml`; dist
   refuses a tag that doesn't match.
4. Watch the `Release` workflow on GitHub. If a gate or a build fails,
   nothing is published. Fix it on main, then either move the tag
   (`git tag -d v1.2.3`, `git push origin :refs/tags/v1.2.3`, tag the fixed
   commit again and `git push origin v1.2.3`, which starts a new run) or
   release the next patch version.

   If a GitHub Release for the tag exists, even a partial one, don't move
   the tag: a new run fails creating the release because it already
   exists. The likely case is `publish-homebrew-formula` failing after the
   release was made, with an expired or missing `HOMEBREW_TAP_TOKEN`: fix
   the cause (store a new token) and use "Re-run failed jobs" on that
   workflow run. To start over instead, delete the GitHub Release first,
   then move the tag.

   If `build-local-artifacts` is *skipped* right after `plan`, cancel the
   run at once (`gh run cancel <id>`): the later jobs take a skipped build
   as fine and would publish a release without binaries. It happened on the
   first try at 0.6.0. The plan holds the version's CHANGELOG section, and
   GitHub drops a job's output when any of it looks like a secret. The
   words `Bearer <token>` were enough. The `plan` job then has the warning
   "Skip output 'val' since it may contain secret", and its log shows `***`
   over the text. Reword that text, and move the tag as above.

Before tagging, `dist plan` (run from the repository root) shows what the
release will contain. Also check that the version's CHANGELOG section has
no text that looks like a credential, not even as an example.

### Prereleases

A prerelease tries every release target and the shell installer before a
real release. For example, `v0.1.1-rc.1`:

1. Set `version = "0.1.1-rc.1"` under `[workspace.package]` in `Cargo.toml`
   and run `cargo check` so `Cargo.lock` follows. Commit both, merge to
   main and push main.
2. Tag and push:

   ```sh
   git tag -a v0.1.1-rc.1 -m "postui 0.1.1-rc.1"
   git push origin v0.1.1-rc.1
   ```

What dist does differently for a version with a prerelease suffix (dist
reads `announcement_is_prerelease` from the version; `dist plan` shows it):

- The gates, the four builds and the installers run exactly as for a full
  release.
- The GitHub Release is marked *prerelease*, so it isn't the repository's
  "latest" release: the `releases/latest/download/...` URL above keeps
  pointing at the last full release. Install the prerelease from its own
  tag instead:

  ```sh
  curl --proto '=https' --tlsv1.2 -LsSf https://github.com/chawkinsuf/postui/releases/download/v0.1.1-rc.1/postui-installer.sh | sh
  ```
- The `publish-homebrew-formula` job is skipped (`publish-prereleases` is
  off), so the tap is not touched and `brew` users stay on the last full
  release. The release notes still print the `brew install` line, and
  `postui.rb` is still attached to the release. A prerelease therefore
  doesn't test the tap push or `HOMEBREW_TAP_TOKEN`; the first full release
  does.

Afterwards, set the version to the next real one (for example `0.1.1` or
`1.0.0`) the usual way. A prerelease can be deleted from the Releases page
when it is no longer wanted; delete its tag too.

For a quick binary of main without a prerelease, each push's `build`
workflow uploads `postui-macos-arm64` and `postui-linux-x86_64` artifacts
(built with the same `dist` profile, but not release builds).

## Bumping the pinned Rust toolchain

`rust-toolchain.toml` pins the exact Rust release for local builds, the
`build` workflow and the release builds alike. rustup installs it on the
first cargo call in the repo (except rustup 1.28.0, which had that turned
off); where it can't download (offline, or a read-only rustup home such as
a sandbox), run `rustup toolchain install` once from the repository root
first. That bare form reads the file and needs rustup 1.28 or newer; with
an older rustup, name it:
`rustup toolchain install 1.97.1 --component rustfmt,clippy`.
`rust-version` in `Cargo.toml` is its second copy, kept at the same minor
version.

1. Set `channel` in `rust-toolchain.toml` to the new release (for example
   `"1.98.0"`), and `rust-version` under `[workspace.package]` in
   `Cargo.toml` to its minor version (`"1.98"`).
2. Run `rustup toolchain install` (it reads the file), then the same gates
   as `.github/workflows/checks.yml`, and fix whatever the new release's
   lints or rustfmt flag in the same branch:

   ```sh
   cargo fmt --all --check
   cargo clippy --locked --workspace --all-targets -- -D warnings
   cargo clippy --locked --workspace --lib --bins -- -D warnings
   cargo test --locked --workspace --no-fail-fast
   ```
3. Commit; the next push to main checks it on GitHub.

## Moving off Ubuntu 22.04

The Linux builds and dist's own jobs run on `ubuntu-22.04` and
`ubuntu-22.04-arm`, named in `[dist.github-custom-runners]` in
`dist-workspace.toml`. 22.04's standard support ends in April 2027, and
GitHub retires the runner images around then; after that a tag push gets no
runner and nothing is released. Before it happens, change those runner
names to the next LTS (for example `ubuntu-24.04` and `ubuntu-24.04-arm`),
run `dist generate`, and commit. The release binaries then need that
release's glibc (2.39 for 24.04), so say so in the release notes.

## Upgrading dist

dist's GitHub releases are ahead of crates.io (0.33.x is on GitHub only),
so install it from there:

1. Install the new version into `~/.cargo/bin`, from
   <https://github.com/axodotdev/cargo-dist/releases> (download the archive
   for your platform and check its `.sha256`, or run its
   `cargo-dist-installer.sh`). `dist --version` confirms it.
2. From the repository root, run `dist init`. It updates
   `cargo-dist-version` in `dist-workspace.toml` and regenerates
   `release.yml`; accept the current answers. (Alternatively edit
   `cargo-dist-version` by hand and run `dist generate`.)
3. Check the result: `dist generate --check` prints nothing,
   `dist plan` still lists the four targets and both installers, and the
   diff of `release.yml` is dist's own.
4. Commit `dist-workspace.toml` and `release.yml` together.

The release workflow downloads exactly the `cargo-dist-version` named in
`dist-workspace.toml`, so CI and the local `dist` should match.
