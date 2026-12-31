# Contributing to Verso

I maintain Verso on my own, and I can only test the hardware I have.
If you’ve tried Verso on another computer, [tell me what happened](https://github.com/GESS32/verso/issues/new?template=install-report.yml).
Even a failed installation helps me find out what needs fixing.
If you’d like to write a tool or change the code, here’s where to start.

- **Report a bug** with the [bug form](https://github.com/GESS32/verso/issues/new?template=bug.yml).
  English is preferred for reports. Russian and Chinese are welcome too.
- **Report vulnerabilities privately.** Follow [SECURITY.md](SECURITY.md). Keep them out of public issues.
- **For a small fix**, send a pull request directly.
- **For a larger change or any change to the API or tool manifest**, open an
  [issue](https://github.com/GESS32/verso/issues) first to discuss it before you start.

## What is where

| Product | Folder | Example tag | Scope in commits |
|---|---|---|---|
| Verso Station and Verso CLI | `apps/station/` | `station-v0.1.0` | `station`, `cli`, `api`, `mock`, `queue`, `pairing` and other parts |
| The window of the station | `apps/station/desktop/` | with the station | `window` |
| Verso Deck for macOS | `apps/deck/macos/` | `deck-v0.1.0` | `deck` |
| An official tool | `apps/station/tools/<name>/` | with the station | the name of the tool |
| OpenAPI and the manifest schema | `shared/api/` | with the station | `api` |
| Shared code and design | `shared/swift/`, `shared/design/` | with the products | `shared`, `design` |

Products refer to `shared/`, never to each other's code.

## Build and check

Run commands from the repository root. [AGENTS.md](AGENTS.md) lists the coding rules for everyone.

- **Write a tool.** Start with [text-stats](apps/station/examples/text-stats) and the [manifest guide](docs/tools.md).
  Your tool lives in its own folder and needs no changes here. Check it with `verso tools validate ./my-tool`,
  replacing `./my-tool` with your folder. This check works without a station.
- **Change Verso Station or Verso CLI.** Use [Docker](apps/station/README.md#develop).
  After an edit, run `apps/station/dev/run.sh dev/check.sh quick` for formatting, Clippy and unit tests.
  Append the names of affected scenarios from [AGENTS.md](AGENTS.md#checks).
  Before a pull request, run the full suite with `apps/station/dev/run.sh`.
- **Change the window of the station.** With Docker, run `apps/station/desktop/dev/check.sh`: it opens the window on a
  clean Ubuntu 26.04, on a screen nobody sees. It keeps to the libraries of that Ubuntu, without fallbacks for older ones.
- **Build a client.** Run `apps/station/dev/mock-server.sh` with Docker. The [mock](apps/station/README.md#develop)
  serves the station API at `http://127.0.0.1:8792` without a GPU.
- **Change Verso Deck.** On macOS, install the Xcode Command Line Tools and run
  `apps/deck/macos/build-app.sh --check` to check menus, messages and agent commands.
  For changes to the station client, also run `apps/deck/macos/dev/verso-check.sh`.
  It uses Docker to start the mock if it isn’t running. See [Build](apps/deck/macos/README.md#build).
- **Edit documentation or automation.** With Docker, Python 3 and `jq` installed, run `.github/scripts/check.sh`.
  It checks language, links in the repository and on the generated site, releases, secrets, workflows and shell scripts.

## Branches and commits

`main` always builds and passes the checks. Branch off it for one change. External contributors work in a fork. Name the branch
`<type>/<description>`, with an issue number if there is one. Examples include `fix/142-resume-upload` and `feat/tool-settings`.

Commits and pull request titles follow [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/), in
English.

```text
<type>[(scope)][!]: <summary>
```

| Type | For |
|---|---|
| `feat` | a new ability |
| `fix` | a correction |
| `perf` | faster, or lighter on resources |
| `refactor` | the same behavior, built differently |
| `docs`, `test`, `style` | only documentation, tests or formatting |
| `build`, `ci` | the build and dependencies, or automation |
| `chore` | upkeep that fits nothing above |
| `revert` | takes a change back. Name the commit and the reason |

Start the summary with a lowercase imperative verb. Aim for 72 characters or fewer and omit the final period.
Explain the reason in the body if it is not obvious.

```text
fix(upload): resume from the last confirmed byte
feat(queue): let users reorder pending jobs
docs: explain how to install the Ubuntu package
```

A change that breaks the public API, the CLI, the configuration or the manifest gets a `!` and a paragraph that says
how to migrate.

```text
feat(api)!: use milliseconds for job timeouts

BREAKING CHANGE: replace timeout_seconds with timeout_ms and multiply
existing values by 1000.
```

## Pull requests

- **One pull request, one problem.** It can be checked and taken back on its own. Open a draft to talk early.
- **Say what you tested and what you skipped.** Specify whether you used a mock or a real station.
- **A bug fix** comes with a test that fails without it, or with an explanation of how you checked it by hand.
- **A change of the interface** comes with pictures before and after, in the light and the dark theme.
- **A claim about speed** comes with numbers measured under the same conditions.
- **Update the documentation in the same pull request** when a command, option, API response, manifest field or path changes.
- **A change of the contract** in `shared/api/` changes its clients in this repository too.
- **Look at your own diff** for tokens, pairing codes, addresses and names of your machines.

Pull requests are merged with **Squash and merge**. The title becomes the commit in `main`.

## Languages

English is the source of every text, and code, comments and program output are in English only. Translations live in
separate files.

| What | Where |
|---|---|
| Documentation translations | `docs/lang/` |
| Translation glossary | `docs/lang/terms.json` |
| The interface of Deck | `apps/deck/macos/Resources/i18n/<language>.lproj/` |
| The window of the station | `apps/station/desktop/i18n/<language>.json` |
| Messages of the station | `apps/station/i18n/<language>.json` |
| Titles in a tool's manifest | `titles`, `summaries` and the like in `verso.json` |

If you change an English text and know the other language, change its translation as well. Otherwise, say so in the pull
request. Verso, Verso Station and Verso Deck are names and are not translated.

## Versions

Each product follows [Semantic Versioning](https://semver.org/) independently. Before 1.0, bump the minor version
for a feature or breaking change and the patch version for a fix. I create [releases](docs/releasing.md) and tags.
Never move or reuse a published tag. [GitHub Releases](https://github.com/GESS32/verso/releases) holds the release
notes. There’s no separate changelog.

## License

Verso is under the [Mozilla Public License 2.0](LICENSE), and
[so is what you contribute](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service#6-contributions-under-repository-license).
There is no agreement to sign. Send only what you have the right to give. Name the source and the license of anything
that is not yours.
