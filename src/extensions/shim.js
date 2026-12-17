function install({id, handler, manifest, messages, page, language, platform, version, background}) {
    if (globalThis.browser?.runtime?.id === id) return;
    const bridge = globalThis.webkit.messageHandlers[handler];
    const token = () => Array.from(crypto.getRandomValues(new Uint32Array(4))).join("-");
    const key = (window === top ? 0 : 1 + crypto.getRandomValues(new Uint32Array(1))[0] % 2147483646) + ":" + token();
    const send = async (method, args = []) => bridge.postMessage(JSON.stringify([key, method, args]));
    if (background) addEventListener("load", () => send("ready").catch(()=>{}), {once:true});
    const events = new Map(), ports = new Map();
    let listening = false;

    function subscribe() {
        const names = [...events].filter(([, listeners]) => listeners.size).map(([name]) => name);
        send("listen", names).catch(() => {});
        if (!listening) {
            listening = true;
            receive().catch(() => {}).finally(() => { listening = false; });
        }
    }
    function matchesRequest(pattern, url) {
        if (pattern === "<all_urls>") return true;
        const parts = /^(https?|\*):\/\/([^/]+)(\/.*)$/.exec(pattern);
        if (!parts) return false;
        const [,scheme,host,path] = parts;
        if (scheme !== "*" && scheme+":" !== url.protocol) return false;
        if (host !== "*" && host !== url.hostname && !(host.startsWith("*.") &&
                (url.hostname === host.slice(2) || url.hostname.endsWith(host.slice(1))))) return false;
        const pieces = path.split("*").map(p => p.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"));
        return new RegExp("^"+pieces.join(".*")+"$").test(url.pathname + url.search);
    }
    function accepts(filter, details) {
        if (!filter) return true;
        if (filter.types && !filter.types.includes(details.type)) return false;
        if (filter.tabId != null && filter.tabId !== details.tabId) return false;
        const url = new URL(details.url);
        if (filter.urls && !filter.urls.some(p => matchesRequest(p,url))) return false;
        if (filter.url && !filter.url.some(rule => Object.entries(rule).every(([key, value]) => {
            if (key === "schemes") return value.includes(url.protocol.slice(0,-1));
            const part = /^(host|url|path|query)(Contains|Equals|Prefix|Suffix|Matches)$/.exec(key);
            if (!part) return false;
            const s = {host:url.hostname,url:url.href,path:url.pathname,query:url.search.slice(1)}[part[1]];
            switch (part[2]) {
                case "Contains": return s.includes(value);
                case "Equals": return s === value;
                case "Prefix": return s.startsWith(value);
                case "Suffix": return s.endsWith(value);
                case "Matches": return new RegExp(value).test(s);
            }
        }))) return false;
        return true;
    }
    const filters = new WeakMap();
    function event(name) {
        const listeners = new Set();
        const rules = new Map();
        if (name?.startsWith("webRequest.") || name?.startsWith("webNavigation.")) filters.set(listeners, rules);
        if (name) events.set(name, listeners);
        return {
            addListener(f,filter) { listeners.add(f); if (filter && filters.has(listeners)) rules.set(f,filter); if (name) subscribe(); },
            removeListener(f) { listeners.delete(f); rules.delete(f); if (name) subscribe(); },
            hasListener: f => listeners.has(f),
            hasListeners: () => listeners.size > 0,
            emit(...args) {
                for (const f of listeners) {
                    try { f(...args); } catch (_) {}
                }
            }
        };
    }
    function dispatch({name, args, response, port, message, close}) {
        if (port) {
            const p = ports.get(port);
            if (!p) return;
            if (close) { ports.delete(port); p.onDisconnect.emit(p); }
            else p.onMessage.emit(message, p);
            return;
        }
        if (name === "runtime.onConnect") args = [makePort(args[0],args[1])];
        let pending = false, done = false;
        const reply = (value, error) => {
            if (done || !response) return;
            done = true;
            send("respond", [response, value, error]).catch(() => send("respond", [response,null,"Invalid response"]).catch(() => {}));
        };
        for (const f of events.get(name) || []) {
            try {
                if (!accepts(filters.get(events.get(name))?.get(f),args[0])) continue;
                const result = response ? f(...args, reply) : f(...args);
                if (result === true) pending = true;
                if (result?.then) {
                    pending = true;
                    result.then(reply, e => reply(null,String(e)));
                }
            } catch (e) { reply(null, String(e)); }
        }
        if (!pending) reply();
    }
    async function receive() {
        for (;;) {
            const packet = await send("wait");
            if (!packet) return;
            dispatch(packet);
        }
    }
    addEventListener("pagehide", () => { if (listening) send("leave").catch(() => {}); });
    addEventListener("pageshow", e => { if (e.persisted) subscribe(); });

    function makePort({id, name}, sender, target) {
        subscribe();
        const port = {
            name, sender, onMessage:event(), onDisconnect:event(),
            postMessage(message) {
                if (!ports.has(id)) throw Error("Port disconnected");
                ready.then(() => send("port", [id, message])).catch(failed);
            },
            disconnect() {
                ports.delete(id);
                ready.then(() => send("disconnect", [id])).catch(() => {});
            }
        };
        ports.set(id,port);
        const ready = sender ? Promise.resolve() : target === undefined
            ? send("runtime.connect", [{id,name}]) : send("tabs.connect", [target,{id,name}]);
        function failed(error) {
            if (!ports.delete(id)) return;
            port.error = error;
            port.onDisconnect.emit(port);
        }
        ready.catch(failed);
        return port;
    }

    function api(namespace, methods, listeners = []) {
        const result = {};
        for (const method of methods) result[method] = (...args) => {
            const callback = typeof args.at(-1) === "function" ? args.pop() : null;
            const promise = (async () => {
                if (method === "sendMessage" && namespace === "runtime" && args.length > 1 && typeof args[0] === "string") {
                    if (args[0] === id) args.shift();
                    else if (args[1] !== null && (typeof args[1] !== "object" || Object.keys(args[1]).length))
                        throw Error("External messages are unavailable");
                }
                if (namespace === "scripting" && args[0]?.func)
                    args[0] = {...args[0], func:String(args[0].func)};
                return send(namespace+"."+method,args);
            })();
            if (!callback) return promise;
            promise.then(callback, error => {
                runtime.lastError = {message:error.message || String(error)};
                try { callback(); } finally { delete runtime.lastError; }
            });
        };
        for (const name of listeners) result[name] = event(namespace+"."+name);
        return result;
    }
    const runtime = api("runtime",["sendMessage", ...(page ? ["openOptionsPage","setUninstallURL"] : [])],
        ["onMessage","onConnect", ...(page ? ["onInstalled","onStartup","onMessageExternal","onConnectExternal"] : [])]);
    Object.assign(runtime, {
        id,
        getURL: path => new URL("/"+String(path || "").replace(/^\/+/, ""), "r3dext://"+id+"/").href,
        getManifest: () => JSON.parse(JSON.stringify(manifest)),
        connect(...args) {
            if (typeof args[0] === "string" && args.shift() !== id) throw Error("External ports are unavailable");
            return makePort({id:token(),name:args[0]?.name || ""});
        }
    });
    const i18n = {
        getUILanguage: () => language,
        getAcceptLanguages(callback) { return callback ? callback([language]) : Promise.resolve([language]); },
        getMessage(name, substitutions = []) {
            if (name === "@@extension_id") return id;
            if (name === "@@ui_locale") return language.replace("-", "_");
            const rtl = /^(ar|he|fa|ur)(-|$)/.test(language);
            if (name === "@@bidi_dir") return rtl ? "rtl" : "ltr";
            if (name === "@@bidi_reversed_dir") return rtl ? "ltr" : "rtl";
            if (name === "@@bidi_start_edge") return rtl ? "right" : "left";
            if (name === "@@bidi_end_edge") return rtl ? "left" : "right";
            const entry = messages[name.toLowerCase()];
            if (!entry?.message) return "";
            const values = Array.isArray(substitutions) ? substitutions : [substitutions];
            const placeholders = Object.fromEntries(Object.entries(entry.placeholders || {}).map(([k,v]) => [k.toLowerCase(), v.content]));
            return entry.message.replace(/\$(\w+)\$/g, (_,k) => placeholders[k.toLowerCase()] || "")
                .replace(/\$(\$|\d+)/g, (_,k) => k === "$" ? "$" : values[Number(k)-1] ?? "");
        }
    };
    function localResult(value, callback) {
        if (!callback) return Promise.resolve(value);
        queueMicrotask(() => callback(value));
    }
    runtime.getPlatformInfo = callback => localResult({os:"linux",arch:platform},callback);
    runtime.getBrowserInfo = callback => localResult({name:"R3DBrowser",vendor:"R3D",version},callback);
    const ext = {runtime,i18n,extension:{getURL:runtime.getURL,inIncognitoContext:false}};
    if (page) {
        ext.extension.isAllowedFileSchemeAccess = cb => localResult(false,cb);
        ext.extension.isAllowedIncognitoAccess = cb => localResult(false,cb);
        // Dedicated WebViews cannot share Window objects.
        ext.extension.getBackgroundPage = () => background ? window : null;
        runtime.getBackgroundPage = cb => localResult(ext.extension.getBackgroundPage(),cb);
    }
    const has = permission => manifest.permissions?.includes(permission);
    if (has("storage")) {
        ext.storage = api("storage",[],["onChanged"]);
        for (const area of ["local","sync","session","managed"])
            ext.storage[area] = api("storage."+area,["get","set","clear","remove","getBytesInUse","getKeys"],["onChanged"]);
        ext.storage.local.QUOTA_BYTES = ext.storage.session.QUOTA_BYTES = 10485760;
        ext.storage.sync.MAX_ITEMS = 512;
        ext.storage.sync.QUOTA_BYTES_PER_ITEM = 8192;
        ext.storage.sync.QUOTA_BYTES = 102400;
    }
    if (page) {
        ext.tabs = api("tabs",["query","get","create","update","remove","sendMessage","executeScript","insertCSS","captureVisibleTab"],
            ["onUpdated","onActivated","onCreated","onRemoved","onMoved","onAttached","onDetached","onReplaced"]);
        ext.tabs.getCurrent = cb => localResult(undefined,cb);
        ext.tabs.TAB_ID_NONE = -1;
        ext.windows = api("windows",["get","getAll","getCurrent","getLastFocused","update"],["onCreated","onRemoved","onFocusChanged"]);
        Object.assign(ext.windows,{WINDOW_ID_NONE:-1,WINDOW_ID_CURRENT:-2});
        if (has("webRequest")) {
            ext.webRequest = api("webRequest",[],["onBeforeRequest","onBeforeSendHeaders","onSendHeaders","onHeadersReceived","onResponseStarted","onCompleted","onErrorOccurred"]);
            ext.webRequest.ResourceType = Object.fromEntries(["main_frame","sub_frame","image","script","stylesheet","media","font","xmlhttprequest","other"].map(t=>[t.toUpperCase(),t]));
            ext.webRequest.OnResponseStartedOptions = {RESPONSE_HEADERS:"responseHeaders"};
            ext.webRequest.OnBeforeRequestOptions = {};
            ext.webRequest.OnBeforeSendHeadersOptions = {REQUEST_HEADERS:"requestHeaders"};
            ext.webRequest.OnHeadersReceivedOptions = {RESPONSE_HEADERS:"responseHeaders"};
        }
        if (has("webNavigation")) ext.webNavigation = api("webNavigation",["getFrame","getAllFrames"],
            ["onDOMContentLoaded","onCreatedNavigationTarget","onBeforeNavigate","onCommitted","onCompleted","onHistoryStateUpdated","onReferenceFragmentUpdated","onErrorOccurred"]);

        ext.tabs.connect = (target, options) => makePort({id:token(),name:options?.name || ""},undefined,target);
        if (has("scripting")) ext.scripting = api("scripting",["executeScript","insertCSS",
            "getRegisteredContentScripts","registerContentScripts","unregisterContentScripts","updateContentScripts"]);
        if (has("declarativeNetRequest")) ext.declarativeNetRequest = api("declarativeNetRequest",["getDynamicRules","updateDynamicRules"]);
        if (has("cookies")) ext.cookies = api("cookies",["get","getAll","set","remove"]);
        if (has("alarms")) ext.alarms = api("alarms",["create","get","getAll","clear","clearAll"],["onAlarm"]);
        if (has("notifications")) ext.notifications = api("notifications",["create","clear"],["onClicked","onClosed","onButtonClicked"]);
        if (has("contextMenus") || has("menus")) {
            const menus = api("contextMenus",["create","remove","removeAll","update"],["onClicked"]);
            const create = menus.create;
            menus.create = (props, callback) => {
                const item = {...props, id:props.id ?? token()};
                if (item.onclick) {
                    const click = item.onclick;
                    menus.onClicked.addListener((info,tab) => { if (info.menuItemId === item.id) click(info,tab); });
                    delete item.onclick;
                }
                create(item, callback || (() => {}));
                return item.id;
            };
            ext.menus = ext.contextMenus = menus;
        }
        ext.permissions = api("permissions",["contains","getAll","request","remove"],["onAdded","onRemoved"]);
        ext.commands = api("commands",["getAll"],["onCommand"]);
        if (manifest.action || manifest.browser_action)
            ext.action = ext.browserAction = api("action",["setTitle","getTitle","setBadgeText","getBadgeText",
                "setBadgeBackgroundColor","getBadgeBackgroundColor","setBadgeTextColor","getBadgeTextColor","setIcon","setPopup","getPopup","enable","disable","openPopup"],["onClicked"]);
    }
    globalThis.chrome = globalThis.browser = ext;
}
