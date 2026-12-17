// One way only. The receiving script has page privileges and gets JSON, never
// wrappers, references to extension functions, or a WebKit message handler.
function installCloning(channel) {
    if (window.wrappedJSObject) return;
    const copies = new WeakSet();
    globalThis.cloneInto = value => {
        const copy = JSON.parse(JSON.stringify(value));
        if (copy && typeof copy === "object") copies.add(copy);
        return copy;
    };
    globalThis.XPCNativeWrapper = value => value;
    globalThis.wrappedJSObject = new Proxy(Object.create(null), {
        set(target, name, value) {
            if (typeof name !== "string" || typeof value === "function" ||
                (value && typeof value === "object" && !copies.has(value))) return false;
            target[name] = value;
            document.dispatchEvent(new CustomEvent(channel, {detail:JSON.stringify([name,value])}));
            return true;
        }
    });
}
