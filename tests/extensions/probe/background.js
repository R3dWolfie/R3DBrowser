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
browser.webNavigation.onCommitted.addListener(({url}) => {globalThis.committed = url;});
browser.webNavigation.onDOMContentLoaded.addListener(({url}) => {globalThis.domReady = url;});
browser.webNavigation.onHistoryStateUpdated.addListener(({url}) => {globalThis.pushed = url;});
browser.webRequest.onBeforeRequest.addListener(({url}) => {globalThis.observed = url;}, {urls:["http://127.0.0.1/test"]});
browser.webRequest.onCompleted.addListener(({statusCode}) => {globalThis.completed = statusCode;}, {urls:["http://127.0.0.1/test"]});
browser.tabs.onCreated.addListener(({id}) => {globalThis.createdTab = id;});
browser.tabs.onRemoved.addListener(id => {globalThis.removedTab = id;});
