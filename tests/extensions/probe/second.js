browser.storage.onChanged.addListener((changes, area) => {
    if (changes.answer) document.documentElement.dataset.changed = area + changes.answer.newValue;
});
browser.runtime.onMessage.addListener((message, sender, respond) => {
    setTimeout(() => respond(message + " received"), 10);
    return true;
});
addEventListener("DOMContentLoaded", async () => {
    const state = document.documentElement.dataset;
    try {
        state.first = first;
        state.hello = chrome.i18n.getMessage("hello", "World");
        state.invalid = String(!!globalThis.invalidMatch);
        if (top !== self) return;
        state.result = await browser.runtime.sendMessage("ping");
        const port = chrome.runtime.connect({name:"echo"});
        port.onMessage.addListener(value => { state.port = value; port.disconnect(); });
        port.postMessage("test");
        chrome.storage.sync.get("answer", obj => {state.callback = obj.answer;});
    } catch (e) { state.error = String(e); }
});
