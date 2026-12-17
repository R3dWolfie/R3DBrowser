browser.runtime.onInstalled.addListener(info => { globalThis.installed = info.reason; });
browser.runtime.onConnect.addListener(port => {
    port.onMessage.addListener(message => port.postMessage(port.name + message));
});
browser.runtime.onMessage.addListener(async (message, sender) => {
    await browser.storage.local.set({answer:42});
    const {answer} = await chrome.storage.local.get("answer");
    return message + answer + ":" + sender.tab.id;
});
browser.action.onClicked.addListener(tab => {globalThis.clicked = tab.id;});
browser.tabs.onActivated.addListener(event => {globalThis.active = event.tabId;});
browser.tabs.onUpdated.addListener((id, change) => {globalThis.updated = change.status;});
browser.commands.onCommand.addListener(name => {globalThis.command = name;});
browser.alarms.onAlarm.addListener(alarm => {globalThis.alarmName = alarm.name;});
