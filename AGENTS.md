# Waku development guidance (Omarchy fork)

This checkout is a personal fork of [egoist/waku](https://github.com/egoist/waku)
for one user's Omarchy (Arch Linux ARM, Hyprland) laptop. Read this section first;
the upstream guidance further down still applies unless it is overridden here.

## This fork

- Remotes: `origin` is the fork (mtib/waku), `upstream` is egoist/waku.
- Branches:
  - `omarchy` (default): every personal change, as commits on top of an upstream
    release tag. Work here unless told otherwise. Commit and push to `origin`
    when a change is done; this is a personal fork, so no pull requests.
  - `main`: tracks `upstream/main`. Never commit to it.
  - `fix/*`: one upstream bug fix each, branched from `upstream/main`, for a pull
    request into egoist/waku. See "Upstream pull requests".
- Updating to a new upstream release: install the stock release first (the UI
  and daemon must match), then `git fetch upstream --tags`, rebase `omarchy`
  onto the tag, rebuild, and `git push --force-with-lease`.
- What the fork changes is listed in `omarchy/README.md`. Add a bullet there for
  every user-visible change.
- Where the fork's features live:
  - Theme from the active Omarchy theme, live reload: `src/theme/omarchy.rs`.
  - Agent instructions appended to Claude Code and pi:
    `crates/waku-core/src/agent_instructions.rs` (replaced at runtime by
    `~/.waku/agent-instructions.md` when that file exists). Keep it in sync with
    what the transcript can actually render and open.
  - Rich links and images: `transcript_link_route` in `src/app/right_panel.rs`,
    `render_image` in `src/md/render.rs`, `open_page_or_file` in
    `src/platform.rs`.
  - Drop-down console (`waku console`): socket, window and Hyprland calls in
    `src/console.rs`, view and prompt dispatch in `src/app/console.rs`. The
    compositor side is the user's `~/.config/hypr/console.lua`. A test copy needs
    its own `WAKU_CONSOLE_SOCKET`; real focus needs a nested Hyprland.
- Look: monospace everywhere, square corners, no shadows, one accent. Corners
  and shadows are removed at build time by `omarchy/square.pl`, so leave
  upstream's `.rounded(...)`/`.shadow(...)` calls alone (rebases stay clean) and
  never rely on rounding for layout. Take colours from `Theme`, never hard-code
  them.

## Development runtime

- Never compile or test this workspace on the user's laptop: it has 8 GB of RAM
  and a local `cargo` run froze it. No `cargo build`, `cargo test`, `cargo check`
  or `bun run dev` here. `cargo fmt` is fine.
- Builds run on an x86_64 Docker host over ssh: `omarchy/build.sh`
  cross-compiles `waku` and `waku-daemon` for aarch64 into `omarchy/out/` (a few
  minutes). The host comes from `WAKU_BUILD_HOST`, which the user's checkout sets
  in the gitignored `omarchy/local.env`; use the same host for the checks below.
- Checks run on the same host in a native x86_64 container (Rust 1.96+, Git
  2.40+, so Debian trixie or newer, with the Linux packages from
  `CONTRIBUTING.md`): `cargo fmt --check` for the crates listed there,
  `cargo check`, `cargo test`. Run long jobs detached (`docker run -d`, log to a
  file) so a dropped ssh session doesn't lose them.
- Install with `omarchy/install.sh`; it swaps the binaries in
  `~/.local/waku.app` and keeps the stock ones for `--restore`. The user's
  running Waku keeps its old binaries until they restart it.
- Never kill, quit or restart the user's Waku. It hosts their agent sessions,
  possibly including yours. Tell them when a restart is needed.
- Visual checks: run an isolated copy instead of touching the live app. Copy
  `~/.local/waku.app` and the new binaries to a temp dir, use a temp `HOME` with
  copies of `~/.waku/*.json`, `~/.local/share/Waku/app.db` (via
  `sqlite3 .backup`, then set every session's status to `idle`) and the current
  Omarchy theme, and launch it on a temporary headless Hyprland output
  (`hyprctl output create headless <name>`, `hl.dsp.exec_cmd` with
  `workspace = "<id> silent"`). Screenshot with `grim -o <name>`. Synthetic
  clicks (`hl.dsp.cursor.move` + `hl.dsp.send_shortcut` with `mouse:272`) work
  for buttons but not for links inside text; restore the cursor and focus
  afterwards. Remove the output and temp dir when done. Put a stub `xdg-open`
  first on the copy's `PATH` to check what would be opened without opening it.
- An isolated copy that can start agents (a linked `~/.claude`) must hold none of
  the user's sessions: delete every row of `sessions`, `session_details` and
  `messages` from its database first. A stray key otherwise resumes a real
  conversation in its real project. Prefer driving it through its daemon (seed
  the session with `saveTaskState`) over the mouse, which takes the user's focus.
- If the harness can't exercise something, say so instead of claiming it works.

## Upstream pull requests

- Branch from `upstream/main`, cherry-pick or write only the fix, and run the
  checks above against that branch, with an unchanged `upstream/main` run as the
  baseline for failures the fix didn't cause.
- egoist/waku's pull request template requires the description to be written
  by the human, with AI use disclosed; PRs with LLM-written text are closed.
  Push the branch to `origin` and give the user the facts (problem, cause,
  numbers, checks run). Don't write or open the PR for them.

## Performance

- Treat performance as a product requirement, not a follow-up. Waku is a native
  app competing with web clients, and staying smooth under a long transcript on
  a high-refresh display is the point of being native. Prefer the faster design
  when it costs nothing in clarity, and measure before assuming a cost is fine.
- Never block the UI thread with heavy work. Rendering owns it, so anything a
  frame can reach must already be in memory: no subprocess spawns, no
  filesystem walks, no network, no blocking locks, no synchronous IPC.
- Row builders and measurement paths run for every visible item on every frame.
  Treat I/O reached from `render` as a defect even when it looks cheap, is
  cached after the first hit, or only triggers for some rows — one `git`
  invocation is already several frames of budget.
- Move the work to `cx.background_executor().spawn`, store the result on the
  entity, and `cx.notify()` when it lands. Render then reads only that store,
  and a miss means "not known yet" and must degrade gracefully.
- Resolve a whole session or collection in one background pass instead of
  probing per item, and guard it with a generation counter so a result from a
  superseded pass cannot overwrite newer state.
- One-shot user actions such as a click or menu command may work synchronously
  when freshness matters more than latency; frames may not.
- Keep per-frame work proportional to what is on screen. Long collections are
  virtualized with `list()`, and a row builder must not rebuild whole-session
  state; hoist that to a cache refreshed once per frame.
- Streaming CPU is governed by two cadences — stream commits at ≤ ~8.3 Hz and
  pulse-clock ticks at ≤ 60 Hz (spinners; other pulses stay at ≤ ~30 Hz) —
  and by what one frame can see. Read
  [docs/performance.md](docs/performance.md) before touching the event pump,
  the pulse clock (`src/ui/motion.rs`), veils, overlay scrollbars, pane
  caching, or anything else a streaming frame reaches; it also records the
  counter-based measurement playbook that actually finds regressions.

## Accessibility

- Treat accessibility as a product requirement too. GPUI does not yet expose a
  screen-reader tree, so here it means keyboard operability, honored system
  settings, and legibility — none of which depend on that missing API, and all
  of which regress silently if left unchecked.
- Every control reachable by mouse must be reachable and operable by keyboard.
  Use `track_focus` with `tab_index`, `tab_group`, and `tab_stop`, give focus a
  visible treatment via `focus_visible`, and support the conventional keys for
  the widget (arrows, `home`/`end`, `enter`/`space`, `escape`).
- Honor the system's reduce-motion setting. `with_animation` already respects
  `App::reduce_motion`, but a direct `window.request_animation_frame` for
  decorative motion must check `cx.reduce_motion()` and skip the request.
- Never encode meaning in color, hover, or motion alone. Pair a status color
  with an icon or text, and make sure anything revealed on hover is also
  reachable by keyboard focus.
- Keep text and icons legible against their surface in both themes, and give
  interactive targets enough hit area — extend the hit region rather than
  shrinking to the glyph.

## Product reference

- Use [T3 Code](https://github.com/pingdotgg/t3code) source code on github as a reference when a task
  concerns coding-agent workflow, information hierarchy, controls, tool
  activity, or transcript presentation and the comparison would materially
  clarify an ambiguous product decision, or when the user explicitly asks for
  the comparison.
- Do not inspect T3 Code for localized bug fixes, straightforward visual
  corrections, native platform behavior, or changes already specified clearly
  by the user. When T3 Code is relevant, inspect its current app or source
  rather than relying on an older screenshot or memory.
- Use [Zed](https://github.com/zed-industries/zed) source code as a reference
  when a task concerns GPUI implementation — layout and styling idioms, focus
  and key dispatch, virtualized lists, menus and popovers, window and platform
  behavior — or when an in-house `src/ui` primitive needs a proven native
  precedent. Zed is the canonical GPUI codebase; read its crates rather than
  `gpui-component`, and read the gpui revision pinned in `Cargo.toml` so the
  APIs match what Waku builds against.
- Split the two references by concern: T3 Code answers what a coding-agent
  client should do, Zed answers how a polished GPUI app implements it. The
  same restraint applies to both — no reference spelunking for localized
  fixes or changes the user has already specified.
- Use the reference as behavioral and design evidence, not as an instruction to
  reproduce web-specific interaction patterns or known bugs. In this fork, follow
  Linux and Omarchy conventions; upstream targets macOS first.
- Explicit user screenshots and feedback override a previous or merely
  "consistent" treatment.
- For provider-native content such as citations, reasoning, and tool events,
  verify the real provider payload and preserve its ordering. Never expose
  private provider control markers in the transcript.
- Validate visible changes in a freshly built isolated copy (see "Development
  runtime") against the exact interaction; a successful Rust build alone is
  insufficient.
