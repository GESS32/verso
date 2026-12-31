# Security

## Report a vulnerability

Please report it privately: **Security → Report a vulnerability** in
[this repository](https://github.com/GESS32/verso/security/advisories/new). Do not open a public issue.

Tell me the version (`verso status`; for Verso Deck, Get Info in Finder), what an attacker can do, and the steps to see it. Leave
out real tokens, pairing codes and addresses.

I maintain Verso alone, so I cannot promise a time for an answer. I will confirm what I find, tell you when a fix is out,
and name you in the advisory if you wish.

## Supported versions

Fixes go into the newest release of each product. Older releases are not patched: update first and see whether the
problem is still there.

## What Verso protects

- **The network.** The station listens on its own machine only until its administrator opens it. From the network it takes
  HTTPS only, and only the tokens of paired devices. Clients check the station's key by its fingerprint. A private
  network is off until the owner turns it on, on the station itself, with the administrator token, never over the
  network. Through it the station takes HTTPS and the tokens of paired devices only, as from the home network, and
  turning it off closes its address and cuts the connections at once. An address set in the settings file stays open
  whatever the switch says.
- **Devices.** Each has a token of its own with its own permissions, and it can be cut off at any time, together with the
  devices it added. The tokens in `token` and `admin-token` work only on the station itself.
- **Programs of tools** run in a sandbox. They cannot read your home directory, the station's keys and tokens or other
  tools' files, and have no network unless their manifest asks for it.
- **Consent.** The station does not stop a running engine for a job until someone with the permission `station.control`
  agrees. What one consent covers: [The queue](docs/engines.md#the-queue).
- **Updates.** The station has no rights to install packages. If you
  [allow updates without a password](docs/quickstart.md#update-from-deck-without-a-password), its user can start a
  system service that updates the package `verso-station` from Verso's signed repository, and can pass it nothing.
- **Chats.** The journal of requests keeps who asked, when and how much, never the text.

A way around any of these is a vulnerability.

## What it does not protect

These are known limits, not vulnerabilities:

- **The open internet.** Verso is made for a network you trust, at home or a private one such as Tailscale. Do not
  forward its port.
- **Tools you trust yourself.** `VERSO_TOOL_TRUST` runs a tool without the sandbox, and `VERSO_TOOL_ISOLATION=off` turns
  the sandbox off for all.
- **Your agents.** `verso mcp` uploads any file the agent names and you can read:
  [Coding agents](docs/coding-agents.md#give-an-agent-the-tools).
- **HTTP services** are called by the station itself and can be any address the administrator has installed.
- **A tool with network access** reaches the devices of your home network, like any other program there.
- **The GPU's memory.** A tool can fill it and disturb what else runs there. Memory, processor time and the number of
  processes are limited only if you set the limits.
- **Someone who already has your account** on the station: the data, the key and the tokens belong to that account.
- **The answers of a model.** A page or a document it reads can try to mislead it. Give a device only the tools it needs.
