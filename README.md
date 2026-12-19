# Waku, personal fork

This is my personal fork of [Waku](https://github.com/egoist/waku) by
[egoist](https://github.com/egoist), a native desktop app for working with local
coding agents. For Waku itself (installing it, documentation, issues and
contributions), go to the original repository: **https://github.com/egoist/waku**.

This fork adjusts Waku to my own setup and workflow: an
[Omarchy](https://omarchy.org) laptop on aarch64 Linux, with Claude Code and pi
as agents. It is for my personal use. It isn't released, supported or kept in
step with every upstream change, and it's no replacement for the original.

## What's different

- The look follows the active Omarchy theme: monospace, square corners, one
  accent colour.
- Agents are told what the transcript can show, and local images, pages and
  files open where I can see them.
- Small workflow additions, such as image previews in the Files panel and
  Ctrl+Up/Ctrl+Down to switch sessions.

The full list, and how it is built and installed, is in
[omarchy/README.md](omarchy/README.md). Notes for coding agents working on this
fork are in [AGENTS.md](AGENTS.md).

Fixes that are useful for everyone go upstream as pull requests to
egoist/waku, on their own `fix/*` branches.

## Branches

- `omarchy` (default): the personal changes on top of an upstream release.
- `main`: tracks upstream `main`.
- `fix/*`: single fixes offered upstream.

## License

Waku is licensed under the [GNU General Public License v3.0 only](LICENSE), and
so is this fork.
