# Verso Deck for macOS

Build and test Verso Deck for macOS. The app is written in Swift. How to use it: [docs/deck.md](../../../docs/deck.md).

## Build

The Command Line Tools are enough (`xcode-select --install`); nothing is downloaded.

```sh
apps/deck/macos/build-app.sh             # build, install into ~/Applications and launch
apps/deck/macos/build-app.sh --out DIR   # build only
apps/deck/macos/build-app.sh --check     # menus, messages and agent commands, without installing
apps/deck/macos/dev/dmg.sh DIR           # the disk image of a release
apps/deck/macos/dev/verso-check.sh       # the client against a mock station (needs Docker)
apps/station/packaging/macos/verso-cli.sh             # the verso command for this Mac, built in Docker
.github/scripts/tap-test.sh verso-deck   # the Homebrew formula, in a throwaway Homebrew
```

## Where what is

| Folder | What |
|---|---|
| `Sources/App` | The app itself: the menu, the state it shows, the local server of the Atoll tab |
| `Sources/Station` | Talking to the station: the client of its API, SSH, the proxy for agents |
| `Sources/Deck` | The parts of the menu, the forms of tools and the settings window |
| `Sources/Integrations` | Links with other programs on the Mac: pi, OpenCode, OpenIDEA, Atoll |
| `Resources` | What goes into the app as it is: texts, icons, the Atoll tab, the scripts for agents |
| `dev` | Checks |

A new `.swift` file in a folder of `Sources` is built without being listed anywhere.

Texts live in `Resources/i18n/<language>.lproj/Localizable.strings`; English is the source. To add a language, copy
`en.lproj` and translate it.
