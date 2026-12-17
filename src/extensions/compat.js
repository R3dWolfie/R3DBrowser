// Test world only. Observe feature detection without manufacturing APIs.
const entries = new Set();
function record(kind, text) {
    const value = kind + " " + String(text).slice(0,240);
    if (entries.size >= 100 || entries.has(value)) return;
    entries.add(value);
    bridge.postMessage(JSON.stringify([key,"diagnostic",[value]])).catch(()=>{});
}
record("context", window === top ? "top" : "frame");
addEventListener("error", e => record("error", e.message + " " + e.filename + ":" + e.lineno));
addEventListener("unhandledrejection", e => record("unhandled", e.reason));
function trace(root, path = "") {
    for (const [name, value] of Object.entries(root)) {
        if (value && typeof value === "object" && !value.addListener)
            root[name] = trace(value,path + name + ".");
    }
    return new Proxy(root, {get(target, key, receiver) {
        if (typeof key === "string" && !(key in target) && !["lastError","then","__esModule"].includes(key))
            record("missing",path + key);
        return Reflect.get(target, key, receiver);
    }});
}
const fetchOriginal = globalThis.fetch;
globalThis.fetch = async function(...args) {
    const url = String(args[0]?.url || args[0]);
    const api = url.includes("/skipSegments/") ? "segments" :
        url.includes("returnyoutubedislikeapi.com/votes") ? "votes" : null;
    if(api) record("request",api);
    const response = await fetchOriginal.apply(this,args);
    if(api) {
        record("status",api+" "+response.status);
        if(response.ok) response.clone().json().then(data => {
            if (api === "segments" && Array.isArray(data) && data.some(item => item.videoID === "b-MVZQAdhwE" && item.segments?.length))
                record("received",api);
            if (api === "votes" && typeof data.dislikes === "number") record("received",api);
        }).catch(()=>{});
    }
    return response;
};
globalThis.browser = globalThis.chrome = trace(ext);
if (page) {
    addEventListener("securitypolicyviolation", e => record("csp", e.violatedDirective));
    for (const method of ["instantiate", "instantiateStreaming"]) {
        const original = WebAssembly[method];
        WebAssembly[method] = async function(...args) {
            const result = await original.apply(this,args);
            record("completed",method);
            return result;
        };
    }
}
