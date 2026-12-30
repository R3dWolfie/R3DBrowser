# Agent Control

In a regular window, open **Menu → Agent Control** and turn on **Allow local agents**,
or turn on **Allow agents** under **Settings → AI Agents**. Either sets `agent_control`,
which defaults to false. Install the browser on your PATH or substitute its absolute
path in the command for your client.

```sh
claude mcp add --transport stdio r3d -- R3DBrowser --mcp
codex mcp add r3d -- R3DBrowser --mcp
```

On Windows the commands are the same with the path of `R3DBrowser.exe`, in quotes.
**Settings → AI Agents** shows them with the path filled in, ready to copy.

The first tool call connects to the browser or starts it. The adapter speaks
[MCP over stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/lifecycle)
and also supports older clients that send `initialize`.

For a clean session, append `--headless` after `--mcp`. It checks the same opt-in
at startup, then runs a separate browser that nobody sees, with an empty profile of
its own. Closing the client’s stdin ends that instance and removes its temporary
profile. It skips filter updates, has none of your sign-ins and has no access to the
regular browser’s tabs through MCP. What it downloads goes with its profile.

- On Linux it runs on a private virtual display. Install Xvfb, xvfb-run, xauth and
  GTK’s X11 backend. No desktop display is needed.
- On Windows it runs on a desktop of its own that is never shown, and needs nothing
  installed. No window, taskbar entry or sound comes from it, and it does not take
  the keyboard. It needs you to be signed in to Windows. A profile that is left
  behind because the client was ended by force goes when the next one starts.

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

On Windows the only listener is a named pipe,
`\\.\pipe\r3dbrowser-agent-<your user's SID>-<a number for the data folder>`, which
exists only while access is enabled. Its access list names your user and nobody
else, so other users are refused, and so is every process in an app container,
which is what the browser's own page processes are. It refuses processes at low
integrity and anyone connecting over the network. The browser makes the pipe so
that making it fails if the name is already taken, and the adapter checks that the
pipe it opened belongs to your user before it sends anything.

A client sees only its own HTTP(S) tabs and tabs explicitly shared with it.
To share, have the client call `list_tabs`, then choose its ID in **Agent Control**
on the desired tab. Private windows and internal addresses are excluded.
A keyboard marker and a banner identify controlled tabs. **Stop**, disconnecting,
or disabling control revokes the grant. Sharing and revoking reload the tab in a
fresh view, clearing form data and back history. Save work first.

Saved-password filling is disabled. Snapshots omit password values. Never enter
secrets in a shared tab or send them to an agent. Scripts can access the page DOM,
and screenshots, console output and page text may contain sensitive information.

## On Windows

The tools, their names and their answers are the same: both versions run the same
code for them. What the engine does differently:

- **Console messages** come from a script that the browser adds to a controlled
  page, in the page's own world, because WebKit's interface for Windows hands the
  browser no console. It keeps what the page logs with `console.log`, `info`,
  `warn`, `error`, `debug`, `trace` and a failed `assert`, uncaught errors and
  unhandled promise rejections, of the top document, since that document loaded.
  Messages that WebKit itself writes, such as a blocked request or a broken
  security policy, are not among them, and the log starts anew with each page.
  A page can see that `console` was wrapped and can add lines of its own, which
  it also can by logging: treat the lines as untrusted, as all page output.
- **Processes.** A controlled tab's page runs in page processes that no ordinary
  or private tab is ever in. It has the cookies and site data of ordinary tabs, or
  of its container if you share a tab that is in one, so your sign-ins work.
  The network process, the cache and the settings are shared with all tabs.
- **Extensions** add no scripts or styles to a controlled page, cannot run code in
  it and get no messages or events from it. They can still see that the tab
  exists, with its address and title.
- **Nothing is filled in.** Saved logins, cards and addresses are neither offered
  nor filled, nothing typed there is offered to be saved, and a page's passkey
  request is refused.
- **`wait_for` with `network_idle`** counts the requests the page makes, as WebKit
  reports them, and starts counting anew when a page begins to load.
- **`navigate` with `back` or `forward`** waits up to half a second for the page to
  say whether it loads another page or only moves within the one it has.
- A dialog that a controlled page opens shows no window: the agent answers it
  with `handle_dialog`, and **Stop** closes it. A controlled page cannot open
  windows or fill the screen.
- **`--headless`** makes a desktop of Windows (`CreateDesktop`) in the session you are
  signed in to, which the same programs may use as the one you see, page processes
  in their container included, and starts the browser there. Another program of yours
  can find it by its name, as it can the pipe.
