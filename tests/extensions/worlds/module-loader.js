import(browser.runtime.getURL("modules/start.js")).then(module => {
    document.documentElement.dataset.module = module.version();
});
window.wrappedJSObject.copyProbe = cloneInto({enabled:true},window);
const tag = document.createElement("script");
tag.src = browser.runtime.getURL("page.js");
tag.dataset.probe = "ok";
document.head.appendChild(tag);
