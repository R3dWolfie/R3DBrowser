function receiveCopies(channel) {
    const owned = new Set();
    document.addEventListener(channel, event => {
        if (typeof event.detail !== "string") return;
        const [name, value] = JSON.parse(event.detail);
        if (typeof name !== "string" || (name in window && !owned.has(name))) return;
        Object.defineProperty(window, name, {configurable:true, enumerable:true, writable:true, value});
        owned.add(name);
    });
}
