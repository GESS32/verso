# Making a release

How I release Verso. The station (with Verso CLI) and Deck are released on their own, each from a tag on a commit of
`main`; versions follow [CONTRIBUTING.md](../CONTRIBUTING.md#versions).

Before the first release, make [the signing key](#the-signing-key) and [set up the repository](#settings-of-the-repository).
Before every tag, [try it](#try-it-before-the-tag).

## Station and CLI

1. In a pull request, set `version` in `apps/station/Cargo.toml`, run `apps/station/dev/run.sh cargo update --workspace`
   and merge. A prerelease is `0.1.0-rc.1`; `alpha` and `beta` work the same way.
2. Tag the merged commit. The text of the tag begins the release notes:

   ```sh
   git tag -a station-v0.1.0-rc.1 COMMIT
   git push origin station-v0.1.0-rc.1
   ```

   First wait until the job `packages` of that commit is green in `main`: a tag cannot be moved, so a failure after it costs a
   version. [CI](../.github/workflows/ci.yml) builds the packages of every commit of `main` for amd64 and arm64, installs each on
   the runner's own Ubuntu 24.04 and in clean containers with 24.04 and 26.04, upgrades to it from the releases before, opens the
   [window](window.md) on a clean 26.04, installs both from an APT repository made for the check, and starts the `verso` command
   on a Mac with Intel, where it also checks the signature of its Apple silicon half.
3. [Release Station](../.github/workflows/release-station.yml) checks the tag, takes those packages and makes a **draft** release.
4. Edit the notes of the draft, then approve the job `site`. It builds and signs the APT repository and installs from it
   on clean systems. Nothing is online yet.
5. The job `publish` follows by itself: it checks that no newer release came out meanwhile, puts the site online and
   publishes the release. A release that is not a prerelease then goes into the [Homebrew tap](#homebrew-tap) as the
   formula `verso`.

Releases of the station take turns, and one that waits for approval holds those behind it. If you give one up, reject its
job or cancel the run, and delete the draft. If the publication failed, run the failed jobs again within a week. If another release
came out meanwhile, that stops with an error, as the site would lose the newer packages: run all the jobs again.
If the release itself is out by then, only the formula may be missing: run [Homebrew tap](#homebrew-tap) by hand.

A fix of an older version, such as 0.1.5 after 0.2.0, stays a release of its own: it does not become “Latest”, and the
Homebrew formula and the documentation keep the newer one.

A prerelease goes into the channel `beta` only, a release into `stable` and `beta`. The site carries the documentation
of the latest release that is not a prerelease.

The repository keeps nothing between releases: it is built each time from the packages of the last five releases and
three prereleases on GitHub. So a published release is not deleted and its files are not changed; a bad one is replaced
by the next version.

## Deck

1. In a pull request, set the version in `apps/deck/VERSION` and merge.
2. Tag the commit `deck-v0.1.0`. For a prerelease only the tag says so, `deck-v0.1.0-beta.1`: macOS wants three numbers.
3. [Release Deck](../.github/workflows/release-deck.yml) makes a draft with the disk image for both kinds of Mac. Edit
   its notes and publish it. It stays a prerelease on GitHub until the app is signed with a Developer ID.
4. Publishing it writes the formula `verso-deck` into the [Homebrew tap](#homebrew-tap), unless it is a
   prerelease such as `deck-v0.1.0-beta.1`.

## Homebrew tap

The formulas are templates in [`.github/tap`](../.github/tap); edit them there, not in
[GESS32/homebrew-tap](https://github.com/GESS32/homebrew-tap). [Homebrew tap](../.github/workflows/tap.yml) fills in the
version and the checksum, installs the formula from the tap, tests it and only then pushes. If it failed, run it again
by hand on the tag of the release.

`verso-deck` is built on the user's Mac: an app that is not signed by Apple gets no security prompt that way. `verso`
installs the ready binary, as building it needs Rust and several minutes.

## Try it before the tag

```sh
apps/station/dev/run.sh dev/deb.sh          # the package
apps/station/dev/package-check.sh           # the next two on both Ubuntus at once; its arguments are older packages to upgrade from
apps/station/dev/deb-check.sh ubuntu:24.04  # on a clean Ubuntu; a second argument is an older package to upgrade from
apps/station/dev/kernel-check.sh            # the sandbox under the real kernel of Ubuntu 24.04, in a virtual machine
apps/station/dev/service-check.sh           # the service under systemd, and an upgrade by apt during a job
apps/station/desktop/dev/deb.sh             # the package of the window, then deb-check.sh beside it: on a clean 26.04
apps/station/packaging/apt/test.sh          # the APT repository and install.sh, with a throwaway key
apps/deck/macos/dev/dmg.sh /tmp/dmg               # the disk image, on a Mac
.github/scripts/tap-test.sh verso-deck      # the formula, on a Mac, in a throwaway Homebrew
apps/station/packaging/macos/verso-cli.sh --archive /tmp/cli   # the command for a Mac; its formula: tap-test.sh verso /tmp/cli/verso-*.tar.gz
.github/scripts/check.sh                    # links, language, secrets, workflows, scripts
```

## The signing key

The key signs the index of the APT repository. The public half goes out with the site; whoever installed Verso trusts
that key only, so **a lost or changed key cuts everybody off from updates** until they run `install.sh` again.

Make it on a trusted computer and keep a copy offline:

```sh
umask 077
docker run --rm ubuntu:24.04 bash -ec 'exec 3>&1 >/dev/null
  apt-get update -qq; apt-get install -y -qq gnupg 2>/dev/null
  gpg --batch --passphrase "" --quick-generate-key "Verso APT repository" rsa4096 sign never
  gpg --batch --armor --export-secret-keys >&3' > verso-apt-private.asc
```

The whole text of the file is the secret `APT_SIGNING_KEY`. Check the copy, then delete the file from the computer.

It has no passphrase, as nobody is there to type one, and no end date, as a new date would have to reach every
installation.

## Settings of the repository

| Where | What |
|---|---|
| Environment `release` | me as the required reviewer; only tags `station-v*`; the secret `APT_SIGNING_KEY` |
| Environment `github-pages` | only tags `station-v*` |
| Environment `homebrew-tap` | only tags `station-v*` and `deck-v*`; the secret `TAP_DEPLOY_KEY`: the private half of an SSH key that is a deploy key with write access of `homebrew-tap` |
| Repository `homebrew-tap` | public, with any first commit: the workflow brings its README and formulas |
| Pages | the source is GitHub Actions |
| Rules for tags `*-v*` | only I create them, nobody moves or deletes them |
| Rules for `main` | pull requests only; required checks: `station`, `window`, `deck`, `texts`, `title` |
| Actions | workflows get read permissions by default; approval for the first run from every outside contributor |
