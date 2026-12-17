# Extension Compatibility

Tested **17 December 2026** on Linux with WebKitGTK 6.0 (2.54.4). All 14 Firefox packages installed. Six produced the effect under test. “Works” covers the named task on a fresh profile. “Partly” means a useful feature worked with significant limitations. A popup alone does not earn a pass for a blocker.

| Extension | AMO version | Result | What happened |
|---|---|---|---|
| Dark Reader | 4.9.137 | Works | On example.com the root background went from RGB (238, 238, 238) to (24, 26, 27) with Dark Reader styles. The popup rendered. Its attempt to inject into all existing frames failed. |
| Stylus | 2.4.19 | Works | A style installed through Stylus added a 17 px border in the requested color on example.com. Some menu items, icon updates and editor functions failed. |
| SponsorBlock | 6.1.7 | Works | The extension fetched a nonempty list of segments for YouTube video `b-MVZQAdhwE`. Playback and automatic skipping were not tested. Opening an extension URL as a regular tab failed. |
| Return YouTube Dislike | 4.1.7 | Does not work | A video and the popup loaded. No rating bar or vote response was observed. The install tab was rejected. The cause of the missing bar is unresolved. |
| Violentmonkey | 2.50.0 | Partly | An installed userscript with `@inject-into content` ran and set a unique DOM marker. Page-world scripts and request rewriting are unavailable. Some menu operations failed. |
| Bitwarden | 2026.11.1 | Does not work | The popup stayed on a spinner after WebAssembly initialization was allowed. The background timed out. Idle, authentication and cross-view APIs are incomplete. No login or vault access was attempted. |
| Privacy Badger | 2026.9.15 | Does not work | Its popup and options loaded, but the tracker request got through. Blocking callbacks and a requested script world are unavailable. |
| uBlock Origin | 1.77.4 | Does not work | The same tracker request got through. It needs blocking callbacks, Firefox content-script registration and response filtering. |
| Refined GitHub | 26.12.12 | Does not work | The module background started. No added controls were detected on its GitHub repository. Its content script imports a packaged module. The options page reported a load error and menu calls failed. The cause of the missing controls is unresolved. |
| Enhancer for YouTube | 2.0.136 | Does not work | The video loaded without the extra controls. Its script requires Firefox’s `cloneInto` and page-world access. |
| LanguageTool | 11.3.1 | Partly | Editor elements appeared in a test textarea. The popup requested unsupported all-frame injection. No correction quality or remote service was verified. |
| ClearURLs | 1.28.0 | Does not work | The `utm_source` query parameter remained. A passive request listener cannot redirect a request. |
| Tab Manager Plus for Firefox | 7.1.0 | Works | Its dynamically configured popup listed the actual Example Domain tab. Advanced menu items and window bounds notifications are missing. |
| New Tab Override | 20.0.0 | Does not work | The native blank tab remained. The browser does not implement `chrome_url_overrides`, `omnibox` or Firefox’s new-tab settings. |

## Repeat the Run

From the worktree root, run the whole set or pass AMO slugs to select cases.

```sh
scripts/extension-compat.sh
scripts/extension-compat.sh darkreader styl-us sponsorblock
```

Use `CI=1` on builders without a systemd user session. Set `XDG_RUNTIME_DIR` to a private writable directory if the builder has none. The script needs Python 3, network access and the usual headless test dependencies. It uses `nice` and five Cargo jobs. Each invocation checks AMO’s public v5 add-on endpoint for the current release, downloads missing or changed files and verifies AMO’s SHA-256 digest. The default cache is `/tmp/r3d-extension-compat-$UID`. Set `R3D_COMPAT_CACHE` to an owned directory outside the checkout to keep it elsewhere. Keep XPIs and logs outside Git.

Each package gets its own process, virtual display, D-Bus, temporary profile and test keyring through `scripts/headless.sh`. The ignored GTK test and JS instrumentation compile only in test builds. Normal test runs skip downloading extensions. The harness installs through the normal staging and activation paths. It uses a light theme, an English locale when installed and disables R3DBrowser’s own ad blocker. It opens public pages without credentials, clicks the extension button when a popup is configured, and opens declared options in the browser dialog. A package can open its own onboarding page or contact its services.

The cache holds per-slug logs and the latest run’s `results.jsonl`. Each line records one case. Inspect `installed`, `warnings`, `error`, `page`, `effect`, `content`, `background`, `popup` and `options` as applicable. A missing API lookup can be a feature check. Rejections include calls handled by extension code. The harness records bounded, deduplicated messages and errors by native view, including content subframes. It does not dump bridge arguments, response bodies, storage or field contents. A timeout, absent context or null effect is inconclusive. The exit code reports harness failures. Inspect the JSON for compatibility failures.

The style and userscript probes send the packages’ own install messages from their options views, then check the resulting page independently. These messages and DOM selectors can change with a release. The SponsorBlock probe checks the response to the extension’s own request for the matching video ID and segments. The blocker probes fetch the Google Analytics library without credentials, referrer or execution before and after installation. Compare the control request before attributing failures to an extension. Live pages, regional consent screens, network failures and experiments can change the results.

## Supported APIs and Limits

Both `browser` and `chrome` expose the supported subset, including promises, callbacks and callback-scoped `runtime.lastError`. Some listener objects exist for compatibility even when the browser never generates that event. The following table lists implemented behavior.

| Area | Available behavior |
|---|---|
| Packages and resources | Manifest v2 and v3, folders, ZIP, XPI and CRX containers. Packaged pages use `r3dext://` URLs. Public resources require manifest access and a normal browsing view. Public frames are sandboxed and have no extension bridge. |
| Content scripts | Isolated worlds, HTTP(S) match and exclusion patterns, wildcard hosts, static all-frame injection, start/end and deferred idle scripts. JS-only declarations can use include/exclude globs. No main world, file, blob, about:blank inheritance or glob-filtered CSS. |
| Runtime | ID, manifest, URL, platform and browser info, options, uninstall URL, installed/update events, startup on first background wake, internal messages, ports and disconnects. Frame numbers are routing hints. No external or native messaging, shared background Window object or native Firefox wrappers. |
| Background | Packaged pages, script lists and classic or module worker entries run in a dedicated document. Idle documents are released after about 30–40 seconds. Views of one activation share an ephemeral network session. Native host grants constrain CSP and WebKit’s CORS allowlist. Explicitly declared WebAssembly is allowed in owned pages. No worker lifecycle, synchronous `importScripts` or offscreen API. |
| Storage | `get`, `getKeys`, `getBytesInUse`, `set`, `remove`, `clear`, area and global changes. Local and sync share an on-device store. Session is per activation. Managed is read-only with no configured policy. No cloud sync or session access-level controls. |
| Tabs | Query, get, create/update HTTP(S) tabs, remove, messaging and ports, created/removed/activated/updated events. Dedicated pages have no current tab. PNG visible-tab capture requires `<all_urls>` or a current user-granted `activeTab`. |
| Windows | `get`, `getCurrent`, `getLastFocused`, `getAll` with population, focus and state updates, and notifications when normal windows open, close or gain focus. No window creation or removal methods, positioning or bounds events. |
| Scripting | Top-frame isolated `executeScript` and `insertCSS`, including legacy tab methods. Register, update, list and unregister packaged scripts and CSS for future documents. Persistent registrations recheck files and grants at activation. No arbitrary frame targeting. |
| Navigation | Top-frame `getFrame` and `getAllFrames`, before navigation, commit, DOM ready, completion, failure, history and fragment events on granted sites. |
| Requests | Passive `webRequest` start, send, response, completion and failure events with URL/type filters, approximate types and a limited header subset. No cookies, authentication headers, request bodies or response streams in these events. |
| Rules | Static and dynamic `declarativeNetRequest` block rules via WebKit filters. Supports simple URL filters, case sensitivity, first/third party and selected resource types. Dynamic updates reject unsupported batches. No redirects, header modification or exception precedence. |
| Other | Manifest action/browserAction popups, icons by path, titles, badges and colors, enable/disable, clicks, simple context menus, commands and shortcuts, alarms, notification create/clear, URL-scoped cookies, i18n messages, substitutions, language and direction. Permission queries reflect manifest declarations. Optional permissions cannot be granted. |

### What WebKit Can Block

The [WebView resource signal](https://webkitgtk.org/reference/webkitgtk/stable/signal.WebView.resource-load-started.html) reports loads to the UI process. It has no synchronous cancellation result. A separate native web-process extension can [cancel or modify requests before sending](https://webkitgtk.org/reference/webkitgtk-web-process-extension/stable/signal.WebPage.send-request.html). That hook cannot await this runtime’s asynchronous background JavaScript and reproduce Firefox’s full blocking and response-filtering contract. The runtime ignores callback return values. It converts representable declarative rules using [WebKit’s filter store](https://webkitgtk.org/reference/webkitgtk/stable/method.UserContentFilterStore.save.html). Arbitrary listener code has no general conversion to those rules.

Private windows and agent-controlled tabs are excluded from extension injection, tab access, request observation and extension filters. Browser-side handlers identify the calling view and privilege level. Web pages never receive a privileged API through a public resource. A working popup does not establish blocking, autofill or account compatibility.
