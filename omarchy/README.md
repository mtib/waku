# Waku for Omarchy

A fork of [egoist/waku](https://github.com/egoist/waku), branch `omarchy`, patched for the
[Omarchy](https://omarchy.org) desktop on aarch64 Linux.

## What changes

- **Look:** colours follow the active Omarchy theme (`~/.local/state/omarchy/current/theme/colors.toml`) and change
  while Waku runs. Grey themes such as vantablack use a single orange accent, `#ff5a36`. Monospace everywhere,
  square corners, no shadows.
- **Terminal:** the built-in terminal uses the `[colors-dark]` overrides in `~/.config/foot/foot.ini` on dark themes.
- **No browser surface:** on Linux it never had a web view, so it is gone from the right panel.
- **Images in replies:** Markdown images from absolute paths, `~/` and `file://` URLs render inline. Clicking an
  image opens it in its default app.
- **Image files:** picking an image in the Files panel shows it, scaled down to fit, instead of failing to read it
  as text. Clicking it opens it in its default app. Needs a local workspace.
- **Session keys:** Ctrl+Up and Ctrl+Down open the previous and next session in the sidebar's visible order,
  from anywhere in the window except the terminal, which keeps those keys.
- **Links:** `file://` links to `.html` and `.pdf` open as a Chromium app window on the current workspace
  (`omarchy-launch-webapp`); other image links open in their default app. Plain paths still open the source viewer.
- **Agents are told:** Claude Code and pi start with `--append-system-prompt` describing the above
  (`crates/waku-core/src/agent_instructions.rs`). Text in `~/.waku/agent-instructions.md` replaces it.
- **Sessions without a project:** once started, they show no project chip under the composer (and no checkout chip at all), and no folder or
  "No project" in the sidebar. "Local" is called "Primary checkout".
- **Session titles:** sessions you have not renamed get a title (under 60 characters) from a one-shot
  `claude --print` on the newest Haiku, matching the style of your own session names and continuing a naming scheme
  you started (`orbit fe: …`, `orbit be: …`), 10 seconds after the first prompt or when the first turn ends, whichever is first.
  Long sessions are renamed from their recent messages after 4 more turns and 15 minutes. Provider titles no
  longer replace a generated one; a rename of your own always wins. Needs Claude Code installed.
- **Word and line drags:** dragging after a double click in a reply or code block keeps the whole double-clicked word
  and extends by whole words, in either direction; after a triple click it extends by lines (upstream anchors the drag
  at the word's start and loses the word when you drag left).
- **Long messages:** a prompt or reply of more than 2,000 characters shows its first part, cut between paragraphs where
  possible, with a "Show more" button for the rest, also while the reply is still arriving. Copying takes the whole
  message, and find opens a message when the match is in its hidden part. Switching session closes them again.
- **Drop-down console:** `waku console` opens a small second window of the running Waku, meant for a scratchpad. Type a
  prompt and Enter sends it to a new session, or to a recent one picked with Ctrl+Up and Ctrl+Down. Tab searches titles and
  transcripts; Enter there, or Ctrl+O, opens the session in the main window. Prompts go the same way as the composer's, so
  a busy session queues them, but slash commands Waku handles itself (`/goal`, `/resume`, `/fast`) and attachments only
  work in the main window. Escape, Ctrl+W and Ctrl+Q only hide it. Without a running Waku the command starts it. Needs
  Hyprland to hide itself and to focus the main window (`src/console.rs`, `src/app/console.rs`).
- **Numbered lists:** the number column fits its widest number, so "10." no longer breaks across two lines.
- **Messages while waiting on background tasks:** Enter queues them behind earlier ones, as during any other turn
  (upstream sends them at once). Ctrl+Enter or a queued message's Steer button still sends right away.
- **Queued messages carry their time:** the agent gets a short note with a message that waited in the queue: when it was
  queued, when it arrived, and how the agent's latest message at that moment began, so it can tell whether later work
  already settled it. The transcript shows only what you wrote. Slash commands go without a note.
- **Agents see the queue:** while Claude Code works, its next tool result tells it what you queued, once per message, and
  when you delete or edit one it was told about. Starting a background task brings up whatever is still queued. It can also read the queue (`queue_peek`) and take a message early
  (`queue_take`), for example a correction, or something quick before a long wait. A taken message appears in the
  transcript like one you steered; the rest arrive after the turn as usual, and a message you edited, sent or removed
  first can't be taken. The tools run in the daemon over Claude Code's own stream. An agent that only waits for a
  background task runs no tools, so it can't look then (`crates/waku-core/src/driver/message_queue.rs`).
- **Empty send resumes:** after a restart or a stop, the send button (or Enter in the empty composer) picks up what was
  left: a turn that was cut off gets "Continue where you left off.", with queued messages following when it ends; if the
  turn had ended, the next queued message is sent. With nothing left to do the button stays disabled.
- **Long sessions with many pictures keep saving:** the daemon stores each picture an agent reads and passes on a
  reference. Upstream sends every picture back inline on each save, until the save passes the 48 MiB message limit and
  the app loses its daemon for good ("Could not save local state"). A lost connection to a running daemon is now
  restored without touching its agents, and a message over the limit fails with an error instead.
- **Working sessions first:** in the sidebar, sessions with a turn in progress (working, waiting for you or for background
  tasks) are listed above the settled ones, and stay under today however long the turn runs.
- **Waits for the usage limit:** when a Claude subscription window (5 hours or a week) is used up mid-turn, the session
  waits and continues by itself half a minute after the reset time Claude Code reported. A row above the composer says
  when, with "Continue now" and "Don't continue"; the sidebar shows an hourglass and the time. Messages you send
  meanwhile are queued and follow once the interrupted turn is done; Ctrl+Enter sends one right away. The wait survives
  a restart of Waku, which has to be running for the session to continue. Sessions waiting for the same reset start ten
  seconds apart (`src/app/usage_wait.rs`).
- **Artifacts:** a right-panel surface with the pictures, logs and other files the agent read in the session, newest
  first, with a filter per type. Pictures (including screenshots a tool returned) open as the agent saw them, even if the
  file changed since. Agents read most text through the shell, so those files are worked out from the commands (`cat`,
  `tail`, `sed -n`, `grep`, `jq` and the like) and listed while they exist; files read over ssh, through globs or inside
  scripts are missed. Times are those of the message before the read (`src/app/artifacts.rs`,
  `src/app/command_reads.rs`).
- **Updater off:** installing removes the self-update marker, since an update would replace the patched build.

## Build and install

Waku's release tarball must already be installed in `~/.local/waku.app` (`curl -fsSL https://waku.sh/install.sh | sh`),
at the version this branch is based on.

Put `WAKU_BUILD_HOST=<x86_64 ssh host with Docker>` in `omarchy/local.env` (gitignored) or the environment.

```sh
omarchy/build.sh               # cross-compiles waku and waku-daemon on $WAKU_BUILD_HOST
omarchy/install.sh             # then restart Waku
omarchy/install.sh --restore   # back to the stock binaries and updater
```

`build.sh` runs `square.pl` on the build copy only, which strips rounded corners and shadows from the GPUI builder
chains. Keeping that out of the commits makes rebasing onto a new upstream release simple:

```sh
git fetch upstream --tags && git rebase v<version> omarchy
```
