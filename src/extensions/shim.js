function install({id, handler, manifest, messages, page, language}) {
    if (globalThis.browser?.runtime?.id === id) return;
    const bridge = globalThis.webkit.messageHandlers[handler];
    const token = () => Array.from(crypto.getRandomValues(new Uint32Array(4))).join("-");
    const key = token();
    const send = async (method, args = []) => bridge.postMessage(JSON.stringify([key, method, args]));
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
    function event(name) {
        const listeners = new Set();
        if (name) events.set(name, listeners);
        return {
            addListener(f) { listeners.add(f); if (name) subscribe(); },
            removeListener(f) { listeners.delete(f); if (name) subscribe(); },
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
    const runtime = api("runtime",["sendMessage", ...(page ? ["openOptionsPage"] : [])],
        ["onMessage","onConnect", ...(page ? ["onInstalled"] : [])]);
    Object.assign(runtime, {
        id,
        getURL: path => "r3dext://"+id+"/"+String(path || "").replace(/^\/+/, ""),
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
            if (name === "@@bidi_dir") return /^(ar|he|fa|ur)/.test(language) ? "rtl" : "ltr";
            const entry = messages[name.toLowerCase()];
            if (!entry?.message) return "";
            const values = Array.isArray(substitutions) ? substitutions : [substitutions];
            const placeholders = Object.fromEntries(Object.entries(entry.placeholders || {}).map(([k,v]) => [k.toLowerCase(), v.content]));
            return entry.message.replace(/\$(\w+)\$/g, (_,k) => placeholders[k.toLowerCase()] || "")
                .replace(/\$(\$|\d+)/g, (_,k) => k === "$" ? "$" : values[Number(k)-1] ?? "");
        }
    };
    const ext = {runtime,i18n};
    const has = permission => manifest.permissions?.includes(permission);
    if (has("storage")) {
        ext.storage = api("storage",[],["onChanged"]);
        for (const area of ["local","sync","session"])
            ext.storage[area] = api("storage."+area,["get","set","clear","remove","getBytesInUse"],["onChanged"]);
    }
    if (page) {
        ext.tabs = api("tabs",["query","get","create","update","remove","sendMessage","executeScript","insertCSS"],
            ["onUpdated","onActivated"]);
        ext.tabs.connect = (target, options) => makePort({id:token(),name:options?.name || ""},undefined,target);
        if (has("scripting")) ext.scripting = api("scripting",["executeScript","insertCSS"]);
        if (has("cookies")) ext.cookies = api("cookies",["get","getAll","set","remove"]);
        if (has("alarms")) ext.alarms = api("alarms",["create","get","getAll","clear","clearAll"],["onAlarm"]);
        if (has("notifications")) ext.notifications = api("notifications",["create","clear"]);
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
        ext.permissions = api("permissions",["contains","getAll","request","remove"]);
        ext.commands = api("commands",["getAll"],["onCommand"]);
        if (manifest.action || manifest.browser_action)
            ext.action = ext.browserAction = api("action",["setTitle","getTitle","setBadgeText","getBadgeText",
                "setBadgeBackgroundColor","getBadgeBackgroundColor","setIcon","setPopup","getPopup","enable","disable","openPopup"],["onClicked"]);
    }
    globalThis.chrome = globalThis.browser = ext;
}
