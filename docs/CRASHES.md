# Crash reports

At its first start R3DBrowser asks once whether it may send crash reports by itself: **Send Reports**
or **No, Thanks**. The settings can change that. Whoever does not say yes is asked when there is one:

After a crash, R3DBrowser asks whether to send a report: **Send**, **Always Send** or
**Don't Send**. Nothing is sent before that answer, and "Don't Send" lets that crash go.
After "Always Send", reports go without asking, and a note says so, with a button that stops it.
Windows only so far. The Linux version will use the same server and the same report.

## What a report holds

Every field, and nothing else; the server refuses a report with any other
(`server/src/crashes.rs`, `core/src/crash.rs`):

| Field | Example |
|---|---|
| `version` | `0.2.1` (`before 0.2.1` for a crash of a version installed earlier) |
| `platform`, `os` | `windows`, `Windows 11 Home 23H2 (22631.4602)` |
| `engine` | `webkit-own-331445-3`, the WebKit build it ran on |
| `graphics` | `Intel(R) UHD Graphics 31.0.101.2111`, each card with its driver's version |
| `process` | `R3DBrowser.exe`, or one of WebKit's: `WebKitWebProcess.exe` and so on |
| `kind` | `crash` (the system saw it) or `panic` (our own code noticed something impossible) |
| `code`, `module`, `module_version`, `offset` | `0xc0000005` in `WebKit2.dll` at `0x13a4f2c` |
| `panic` | For a panic: the place in our source, then its message with every address, path and email address taken out. When the window froze: for how long, and where the program was stuck, as `frozen in WebKit2.dll+1a2b: for 7 s, ntdll.dll+9d3 WebKit2.dll+1a2b+3c4d` |
| `date` | `2026-12-27`: the day, not the time |

No page, address, history, path, user or computer name, and nothing typed. The question window
shows the report whole before it is sent.

## Where it comes from

On Windows, from Windows' own record of crashes: the Application log, event 1000 ("Application
Error"). It has every crash, WebKit's processes included, and those that a program cannot catch
itself. The browser takes only those of programs in its own folder, from the last two weeks, at
start and a few seconds after a page crashed. It remembers the last one it reported, in
`crashes/last-seen` in its profile. Panics of its own code it notes in `crashes/` when they
happen.

A window that does not answer for five seconds is no crash for Windows, which only offers to close
the program. A thread of the browser's own looks for that (`windows/src/freeze.rs`) and notes which
calls the main thread was in: the names of the program files, some of which may be of other
programs that put themselves into every window, and the places in them.

## Where it goes

`POST https://sync.r3dwolfie.com/v1/crash`, the sync server. It needs no account and keeps
nothing about the sender: the address a report came from is counted in memory for its rate
limit (10 an hour from one network, 600 from all), as for every request, and not stored. The
newest 20,000 reports are kept.

To see them, on the server:

    docker exec r3dsync r3dsync crashes 7

lists the last seven days' crashes by cause, the most frequent first, with the versions they
came from and the newest report of each.
