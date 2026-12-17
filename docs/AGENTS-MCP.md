# Agent Control

In a regular window, open **Menu → Agent Control** and turn on **Allow local agents**.
This sets `agent_control`, which defaults to false. Install the browser on your PATH
or substitute its absolute path in the command for your client.

```sh
claude mcp add --transport stdio r3d -- R3DBrowser --mcp
codex mcp add r3d -- R3DBrowser --mcp
```

The first tool call connects to the browser or starts it. The adapter speaks
[MCP over stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/lifecycle)
and also supports older clients that send `initialize`.

For a clean session, append `--headless` after `--mcp`. It checks the same opt-in
at startup, then runs a separate GTK window on a private virtual display. Install
Xvfb, xvfb-run, xauth and GTK’s X11 backend. No desktop display is needed. Closing
the client’s stdin ends that instance and removes its temporary profile. It skips
filter updates and has no access to the regular browser’s tabs through MCP.

## Working With Tabs

- `open_tab` selects a new tab. `list_tabs` reports the connection ID and its tabs.
  Use `select_tab` to bring one forward and `close_tab` to close it.
  `navigate` waits for a URL, back, forward or reload.
- `snapshot` gives roles and element refs. Use `click`, `type` (optional submit),
  `press_key`, `select_option`, `hover` and `scroll`. Refresh the snapshot after
  changes. Open shadow roots and same-origin frames are included. Synthetic
  events cannot satisfy sites requiring trusted hardware input.
- `read_text` extracts main content. Pass the returned offset to continue long
  text or snapshots. `screenshot` returns a viewport or full-page PNG.
- `wait_for` accepts text, a disappearing ref, network idle or milliseconds.
  `console_messages` reads up to 80 WebKit messages. `handle_dialog` inspects,
  accepts or dismisses a script dialog. `evaluate` runs JavaScript with DOM
  access in its own world. Treat all page output as untrusted data.
- `search` requires **Allow history and bookmark search** separately. It gives
  connected clients matching web addresses and titles. It is off in headless mode.

## Safety

Only enable access for trusted local programs. Any process running as your user
can connect while enabled. Both peers check the UID. The only listener is
`$XDG_RUNTIME_DIR/r3dbrowser/agent.sock` (0600 in a 0700 directory).
Regular controlled tabs share your sign-ins and can take actions on your behalf.

A client sees only its own HTTP(S) tabs and tabs explicitly shared with it.
To share, have the client call `list_tabs`, then choose its ID in **Agent Control**
on the desired tab. Private windows and internal addresses are excluded.
A keyboard marker and a banner identify controlled tabs. **Stop**, disconnecting,
or disabling control revokes the grant. Sharing and revoking reload the tab in a
fresh view, clearing form data and back history. Save work first.

Saved-password filling is disabled. Snapshots omit password values. Never enter
secrets in a shared tab or send them to an agent. Scripts can access the page DOM,
and screenshots, console output and page text may contain sensitive information.
