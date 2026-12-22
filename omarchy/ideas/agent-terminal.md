# Idea: a visible, persistent terminal for agents

Status: not started, nothing built or tested. Written 2026-12-22 from reading the code.

## The idea

Agents in Waku run commands with a `term` tool instead of the harness's own Bash tool. The commands run in a
persistent terminal that the user can watch in the right panel, like their own terminal pane but read-only, since the
agent is driving it. Shell state (variables, working directory, virtualenvs, ssh sessions) survives between commands.
Waku's system prompt tells the agent to use it.

## Recommendation

Build it as an extra tool next to Bash, not a replacement. Start with Claude Code only, behind a setting that is off by
default. Make it the default if it holds up for a week or so of real use.

The prompt would say: `term` for builds, servers, ssh and anything stateful or worth watching; Bash for quick or
parallel lookups.

## What exists already

- The daemon can own PTYs and stream their output: `crates/waku-core/src/terminal.rs`, with `OpenTerminal`,
  `WriteTerminal`, `ResizeTerminal` and `CloseTerminal` in `crates/waku-protocol/src/protocol.rs`.
- The right panel has a terminal view (`src/terminal.rs`). It needs a read-only mode and a way to attach to a terminal
  the daemon opened. Terminal output is sent as ephemeral events that the daemon does not retain, so attaching late
  needs a bounded scrollback.
- Claude Code and pi already get Waku's system prompt (`crates/waku-core/src/agent_instructions.rs`). Claude's launch
  arguments are built in `crates/waku-core/src/driver/claude.rs`.

## Sketch

- Give Claude the tool through a small MCP server passed with `--mcp-config`. A `term` command called through Bash would
  work with any agent, but adds a second layer of quoting and still shows up as Bash.
- One persistent shell per session, started with a plain, predictable shell config.
- Markers around each command (OSC 133 style) report when it ended and its exit code.
- The agent gets clean text, without colours or progress bars and with a size limit. The user sees the real terminal.
- Besides running a command: read more output, send input, interrupt.
- A "Take over" button lets the user type, for example a sudo password, then hand the terminal back. More useful than
  strictly read-only.

## Risks to design for

- **Hangs:** a pager, a prompt or an unclosed quote blocks the shell. Needs timeouts, an interrupt, a "still running"
  result and `PAGER=cat`.
- **Parallel work:** commands sent together, or by subagents, collide in one shell. Needs a queue or separate terminals.
- **Leftover state:** a forgotten variable or `set -e` can break later commands. Needs a way to reset the shell.
- **Permissions:** existing rules and hooks written for `Bash` do not apply to a new tool. Check that Supervised mode
  still asks.
- **Habit:** a system prompt only nudges the model away from Bash. `--disallowedTools Bash` would enforce it, but also
  loses Bash's background tasks.

## Open questions

- Does a long-running MCP tool call hit a Claude Code timeout, and how is it cancelled when the user stops the turn?
- Should the terminal survive a daemon restart or a resumed session?
- What should the transcript show for a `term` call: the output, or a link to the pane?
- pi would come later, through its own extension system. Is it worth it?
