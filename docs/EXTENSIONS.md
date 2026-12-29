# Extension Compatibility

What extensions can do is the same code on Linux and Windows. The table is from Linux; on Windows no real extension was tried yet. What differs there is under [On Windows](#on-windows).

Tested **17 December 2026** on Linux with WebKitGTK 6.0 (2.54.4). All 14 AMO packages installed. **10 worked for the named task, 1 worked partly and 3 failed.** The previous run scored 4, 2 and 8. An extension can pass one check and still have unsupported features. In particular, the Bitwarden check ends at the login screen.

| Extension | AMO version | Result | What happened |
|---|---|---|---|
| Dark Reader | 4.9.137 | Works | Its styles changed the example.com background from RGB (238, 238, 238) to (24, 26, 27). Injection into a document already navigating away can still be rejected. |
| Stylus | 2.4.19 | Works | A style installed through Stylus added a 17 px border of the expected color. Some icon and editor APIs remain unavailable. |
| SponsorBlock | 6.1.7 | Works | Received a nonempty segment list for video `b-MVZQAdhwE`. Playback and skipping were not tested. |
| Return YouTube Dislike | 4.1.7 | Works | With browsing activity consent, the votes request succeeded and a rating bar appeared on YouTube. No vote was cast. |
| Violentmonkey | 2.50.0 | Works | Both page and content userscripts ran. A GM value advanced from 1 to 2 on reload. Clicking a registered command in the popup changed the page. Request rewriting remains unavailable. |
| Bitwarden | 2026.11.1 | Works | Reached the email screen from the welcome page. A local login form loaded the autofill script. Monitoring stayed off and no fill offer appeared while signed out. No credentials, vault or account were used. |
| Privacy Badger | 2026.9.15 | Does not work | The tracker loaded before and after installation. Its decisions depend on synchronous request callbacks. Some dynamic script matching options are also unsupported. |
| uBlock Origin | 1.77.4 | Does not work | The tracker still loaded. It depends on Firefox request and response filtering and content script APIs. R3DBrowser already has a built-in ad blocker. |
| Refined GitHub | 26.12.12 | Works | The packaged module initialized and added controls on its public repository after approval for its translation site. Token-dependent features were unavailable. |
| Enhancer for YouTube | 2.0.136 | Works | Its page script received settings and added player controls. |
| LanguageTool | 11.3.1 | Partly | Editor elements appeared in the test textarea. Background startup reported a missing update event and blocked network requests. Corrections were not verified. |
| ClearURLs | 1.28.0 | Does not work | The test URL kept `utm_source`. The extension needs a synchronous redirect decision. |
| Tab Manager Plus for Firefox | 7.1.0 | Works | Its popup listed the actual Example Domain tab. Window bounds events remain unavailable. |
| New Tab Override | 20.0.0 | Works | After approval, a new tab opened the extension’s settings. Setting a custom URL opened example.com in a regular web view without the page bridge. |

## Adding and Updating

`core/src/extensions/store.js` runs in a script world of its own on addons.mozilla.org and the Chrome Web Store, and puts "Add to R3DBrowser" where the store's own button was. The page cannot reach it, and it can only ask. `core/src/extensions/store.rs` takes the extension from the address the tab shows, downloads it from the store itself, checks it against the SHA-256 digest the store publishes and the extension's ID, and asks the user in one native dialog. That dialog also holds what the extension would change: the search engine, new tabs, private windows. Signatures are not verified.

- **Open pages** the extension has scripts for are loaded again. One with typed text, sound or a camera in use is kept, and the scripts run in it late, in the top frame only.
- **Chrome Web Store**: if [Mozilla's own list](https://addons.mozilla.org/api/v5/addons/browser-mappings/?browser=chrome) of matching extensions names one, the Firefox version is installed instead. Packages made only for Chrome often miss something.
- **Updates**: once a day, for extensions added from a store, if "Update automatically" is on. A version that wants more access is put to the user, once per version.
- **Search engines** (`chrome_settings_overrides.search_provider`) join the list in Settings and leave with the extension. The one used before comes back. Search suggestions, keywords and engines that need POST are not supported.

Tested on 17 December 2026 with the real stores and real mouse clicks: Kagi Search, Dark Reader, uBlock Origin and SponsorBlock on addons.mozilla.org (the last two up to the dialog or button), Dark Reader and Google Translate on the Chrome Web Store (up to the dialog), and an update of Kagi Search from 0.7.7 to 0.7.8. Kagi's sign-in in private windows was checked with a made-up token up to the header being set. Whether Kagi then signs in was not tested, as that takes an account.

## On Windows

The code in `core/src/extensions/` and the pages in `widgets/src/extensions/` are the ones the Linux version has. `windows/src/extensions/` is what this version does its own way, on WebKit's C interface with our patch `0024`. These things differ:

- **Scripts**: ordinary tabs share one set of scripts, style sheets and rules, so an extension is connected to all of them at once. Private windows have a set of their own, with the browser's scripts and rules and nothing of an extension.
- **Popups** have a small window of their own under the button, as large as their page and at most 800 by 600. It closes with Esc or when another window is used. **Options** open in a tab.
- **Notifications** are shown in the browser's own line under the tabs, one at a time, and not by Windows.
- **Pictures of a page** (`tabs.captureVisibleTab`) are refused: the C interface has no way to one.
- **Cookies**: `cookies.onChanged` comes up to four seconds late. WebKit does not tell of changes where it uses curl, so they are looked for while an extension listens.
- **`executeScript` in the extension's own world** evaluates each file by itself. What one declares with `const`, `let` or `class` at its top is not there for the next. Declared content scripts are not affected.
- **A script that fails in the page's own world** (`world: "MAIN"` with files) counts as one that returned nothing: WebKit does not say.
- **Where ads are allowed** on a site, the rules of extensions do not hold there either. WebKit's switch is for all rules.
- **File names**: a package may not have names that Windows takes for another file or a device, such as `aux.js` or one that ends with a dot. A file is only found by the exact name it has.
- `runtime.getPlatformInfo` says `win`, and a manifest's `windows` keys come before its `default` ones.

Its tests with real pages are `extensions_run` and `a_store_page_adds_an_extension` (`windows/src/extensions/tests.rs`), with the sample extension of the Linux tests and a store on the same computer. GitHub's Windows machines run them.

## Kagi Translate

Only the Linux version offers this. On Windows the extension can be added like any other.

R3DBrowser offers to translate pages with [Kagi Translate](https://addons.mozilla.org/firefox/addon/kagi-translate/), version 0.1.12 when this was written. `src/browser/translate.rs` notices the language of the page in front and shows the offer. The translation is the extension's work alone: the browser adds it from Mozilla's store like any other, checks only whether Kagi's session cookie exists, and then runs the extension's own `translate_page` command, as its shortcut Alt+Shift+T would. The browser never calls Kagi's servers, whose translation interface is private and signed by the extension. If a language is chosen under Settings > General, it is written to the extension's `kagi_translate_default_target_language` setting before each translation.

Tested on 18 December 2026 with the package from addons.mozilla.org and no account: it installs, its options and popup open, and its command shows Kagi's own sign-in notice on a local French page. With a made-up session cookie the translation bar appeared with English as the target, and Kagi's server refused the request, as it should. A translation with a real account was not tested. `scripts/extension-compat.sh kagi-translate` repeats the first part, and `R3D_REAL_KAGI=1` with the ignored test `browser::translate::tests::kagi_translate_itself` goes from the offer through the store to Kagi's sign-in.

## Setup and Diagnosis

- **Bitwarden** mistook WebKit’s Safari user agent for the Safari extension environment and waited for a native companion. Firefox packages now see a Firefox-compatible user agent in dedicated extension documents only. This let the background finish starting without inventing authentication or idle events. The probe skips the default-manager prompt, follows Log in to the empty email field and stops. Bitwarden checks for an active user before starting autofill monitoring.
- **Return YouTube Dislike** checks Firefox’s optional `browsingActivity` permission before requesting counts. Enable counts in the extension and review the native prompt. The harness requests only that category. The extension’s own opt-in screen groups counts and voting and requests additional categories.
- **Refined GitHub** needs both a packaged module and a translation download before it starts. In **Settings → Extensions**, choose **Allow a site…** under Refined GitHub, enter `https://refined-github.github.io`, approve and reload GitHub. Access covers the whole origin. **Reset** removes optional grants and restarts the extension.
- **Enhancer for YouTube** copies settings into the page and appends its own public script. WebKit did not run that custom-scheme script tag. The isolated loader now checks the package, current tab and public resource declaration before executing the script with page privileges.
- **Violentmonkey** needs working page injection, storage, tab messaging and menus. Its userscript commands live inside its own popup. Right-click an extension button for native action menu items.
- **New Tab Override** uses an extension page as a tab and then updates that tab. Installation asks once when a package first declares a `chrome_url_overrides.newtab` replacement. Keeping the current page is the default. Use the switch under the extension in Settings to change the choice. Disabling or removing the selected extension restores normal new tabs. Private windows ignore the override. The native blank tab keeps no web process.

## Repeat the Run

From the worktree root, run the whole set or pass AMO slugs to select cases.

```sh
scripts/extension-compat.sh
scripts/extension-compat.sh darkreader styl-us sponsorblock
```

Use `CI=1` on builders without a systemd user session. Set `XDG_RUNTIME_DIR` to a private writable directory if the builder has none. The script needs Python 3, network access and the usual headless test dependencies. It uses `nice` and five Cargo jobs. Each invocation checks AMO’s public v5 add-on endpoint for the current release, downloads missing or changed files and verifies AMO’s SHA-256 digest. The default cache is `/tmp/r3d-extension-compat-$UID`. Set `R3D_COMPAT_CACHE` to an owned directory outside the checkout to keep it elsewhere. Keep XPIs and logs outside Git.

Each package gets its own process, virtual display, D-Bus, temporary profile and test keyring through `scripts/headless.sh`. The ignored GTK test and JS instrumentation compile only in test builds. Normal test runs skip downloading extensions. The harness installs through the normal staging and activation paths. It uses a light theme, an English locale when installed and disables R3DBrowser’s own ad blocker. It opens public pages without credentials, clicks the extension button when a popup is configured, and opens declared options in the browser dialog. A package can open its own onboarding page or contact its services.

The cache holds per-slug logs and the latest run’s `results.jsonl`. Each line records one case. Inspect `installed`, `warnings`, `error`, `page`, `effect`, `content`, `background`, `popup` and `options` as applicable. A missing API lookup can be a feature check. Rejections include calls handled by extension code. The harness records bounded, deduplicated messages and errors by native view, including content subframes. It does not dump bridge arguments, response bodies, storage or field contents. A timeout, absent context or null effect is inconclusive. The exit code reports harness failures. Inspect the JSON for compatibility failures.

The harness accepts the native test prompts for Return YouTube Dislike, Refined GitHub and New Tab Override only in their disposable profiles. Inspect `consent`, `initialized`, `firstOpen`, `secondOpen`, `command`, `custom` and `autofill` alongside `effect`. Bitwarden’s form is served on loopback and the password field is only focused. The New Tab Override probe writes a test URL through the extension’s own storage API.

The style and userscript probes send the packages’ own install messages from their options views, then check the resulting page independently. These messages and DOM selectors can change with a release. The SponsorBlock probe checks the response to the extension’s own request for the matching video ID and segments. The blocker probes fetch the Google Analytics library without credentials, referrer or execution before and after installation. Compare the control request before attributing failures to an extension. Live pages, regional consent screens, network failures and experiments can change the results.

## Supported APIs and Limits

Both `browser` and `chrome` expose the supported subset, including promises, callbacks and callback-scoped `runtime.lastError`. Some listener objects exist for compatibility even when the browser never generates that event. The following table lists implemented behavior.

| Area | Available behavior |
|---|---|
| Packages and resources | Manifest v2 and v3, folders, ZIP, XPI and CRX containers. Packaged pages use `r3dext://` URLs. Public resources require manifest access and a normal browsing view. Public frames are sandboxed and have no extension bridge. |
| Content scripts | Isolated and MAIN worlds, HTTP(S) match and exclusion patterns, wildcard hosts, static all-frame injection, start/end and deferred idle scripts. JS-only declarations can use include/exclude globs. No file, blob, about:blank inheritance or glob-filtered CSS. |
| Runtime | ID, manifest, URL, platform and browser info, options, uninstall URL, installed/update events, startup on first background wake, internal messages, ports and disconnects. Frame numbers are routing hints. No external or native messaging, shared background Window object or native Firefox wrappers. |
| Background | Packaged pages, script lists and classic or module worker entries run in a dedicated document. Idle documents are released after about 30–40 seconds. Views of one activation share an ephemeral network session. Native host grants constrain CSP and WebKit’s CORS allowlist. Explicitly declared WebAssembly is allowed in owned pages. No worker lifecycle, synchronous `importScripts` or offscreen API. |
| Storage | `get`, `getKeys`, `getBytesInUse`, `set`, `remove`, `clear`, area and global changes. Local and sync share an on-device store. Session is per activation, and open to content scripts until `setAccessLevel` closes it. Managed is read-only with no configured policy. No cloud sync. |
| Tabs | Query, get, create/update HTTP(S) and own packaged tabs, remove, messaging and ports, created/removed/activated/updated events. Only an owned tab has a current tab among extension views. PNG visible-tab capture requires `<all_urls>` or a current user-granted `activeTab`. |
| Windows | `get`, `getCurrent`, `getLastFocused`, `getAll` with population, focus and state updates, and notifications when normal windows open, close or gain focus. `create` opens its addresses in tabs of the current window. No removal, positioning or bounds events. |
| Scripting | Isolated `executeScript` and `insertCSS` in the top frame, all eligible frames or specific frame IDs, including legacy tab methods. Direct MAIN execution is top-frame only. Register, update, list and unregister packaged scripts and CSS for future documents. Persistent registrations recheck files and grants at activation. Static and registered MAIN scripts support matching subframes. |
| Navigation | `getFrame` and `getAllFrames` include registered HTTP(S) subframes on granted hosts. Top-frame events cover before navigation, commit, DOM ready, completion, failure, history and fragment events on granted sites. |
| Requests | Passive `webRequest` start, send, response, completion and failure events with URL/type filters, approximate types and a limited header subset. No cookies, authentication headers, request bodies or response streams in these events. |
| Rules | Static and dynamic `declarativeNetRequest` block rules via WebKit filters. Supports simple URL filters, case sensitivity, first/third party and selected resource types. Dynamic updates reject unsupported batches. Rules that set request headers work for pages that open (`main_frame`), not for what a page loads, and not for headers such as Cookie or Host. They are checked again at every redirect. With `declarativeNetRequestWithHostAccess` only header rules work. No redirects, other header changes or exception precedence. |
| Other | Manifest action/browserAction popups, icons by path, titles, badges and colors, enable/disable, clicks, nested context and action menus, checkboxes, radio items, separators, commands, shortcuts, alarms, notification create/clear and clicks during the current activation, URL-scoped cookies and `cookies.onChanged` while the background page is awake (a change never wakes it), i18n messages, substitutions, language and direction. Read-only homepage settings. Omnibox commands, tab groups, containers and session restoration are unavailable. |

### Script and Permission Boundaries

The installer links literal `import(browser.runtime.getURL("file.js"))` and `chrome` equivalents in isolated scripts on a worker. It reads only bounded package files. It handles simple line-based relative imports, exports and `import.meta.url`. Computed imports, top-level await and full live binding or cycle semantics are outside this subset. Packaged pages use WebKit’s native module loader.

MAIN scripts get no runtime bridge. The limited `cloneInto` and `wrappedJSObject` support copies JSON values one way into new page properties. It cannot read privileged objects back or expose callable extension functions via `exportFunction`. Generic function forwarding would give page code a way to invoke privileged code. Frame IDs route messages within an extension. Host access and the actual web view determine eligibility.

An owned tab uses a dedicated view bound only to its extension. Opening a typed, linked or restored package URL does not confer that authority. Changing to a website creates an ordinary view. Inactive new tabs defer view creation. Packaged tabs are omitted from session and closed-tab history.

Native confirmation is required for optional HTTP(S) hosts, supported optional APIs (`tabs`, `activeTab`, `cookies`, `notifications`, `scripting`) and Firefox data collection categories. Only manifest-declared requests can be granted. Data categories report user consent to the extension. They cannot police what an extension sends to a permitted server. Existing documents keep their original network policy. Reopen extension pages and reload affected websites after a grant. Revoking site access retires those views and registrations.

### What WebKit Can Block

The [WebView resource signal](https://webkitgtk.org/reference/webkitgtk/stable/signal.WebView.resource-load-started.html) reports loads to the UI process. It has no synchronous cancellation result. A separate native web-process extension can [cancel or modify requests before sending](https://webkitgtk.org/reference/webkitgtk-web-process-extension/stable/signal.WebPage.send-request.html). That hook cannot await this runtime’s asynchronous background JavaScript and reproduce Firefox’s full blocking and response-filtering contract. A background `onBeforeRequest` listener with blocking permission, representable URL and resource type filters and a literal unconditional return such as `() => ({cancel:true})` can be compiled ahead of time. Filtering starts once WebKit installs the rule. Removing that listener updates the filter. The runtime never runs code speculatively to guess a rule. Other callback return values have no effect. It also converts representable declarative rules using [WebKit’s filter store](https://webkitgtk.org/reference/webkitgtk/stable/method.UserContentFilterStore.save.html). Installation warns about these limits for Privacy Badger, ClearURLs and uBlock Origin. There is no native query rewriting. Removing parameters can invalidate signed URLs and requires reliable handling of methods and redirects.

Private windows and agent-controlled tabs are excluded from extension injection, tab access, request observation and extension filters. The one exception is request headers, in private windows, for extensions the user allowed there. Browser-side handlers identify the calling view and privilege level. Web pages never receive a privileged API through a public resource. A working popup does not establish blocking, autofill or account compatibility.
