// Only WebKit-matched subframes get a receiver. Keep the full API out of
// otherwise untouched frames until a script actually needs it.
function frame(handler, texts) {
    if (window === top) return;
    const random = crypto.getRandomValues(new Uint32Array(5));
    const id = 1 + random[0] % 2147483646;
    Object.defineProperty(globalThis,handler,{value:id});
    const key = id + ":" + random.slice(1).join("-");
    const bridge = webkit.messageHandlers[handler];
    // As in the shim.
    const answered = answer => {
        if (!texts) return answer;
        const {value, error} = JSON.parse(answer);
        if (error !== undefined) throw Error(error);
        return value;
    };
    const send = async (method,args=[]) => answered(await bridge.postMessage(JSON.stringify([key,method,args])));
    async function start() {
        await send("frame",[location.href, parent === top]);
        for (;;) {
            const packet = await send("wait");
            if (!packet) return;
            const {response,sources} = packet;
            try {
                let value;
                for (const source of sources) value = await (0,eval)(source);
                await send("respond",[response,value]);
            } catch (e) {
                await send("respond",[response,null,String(e)]);
            }
        }
    }
    addEventListener("pagehide",()=>send("leave").catch(()=>{}));
    addEventListener("pageshow",e=>{if(e.persisted) start().catch(()=>{});});
    start().catch(()=>{});
}
