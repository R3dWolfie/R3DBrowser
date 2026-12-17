export function read() {
    return chrome.runtime.getManifest().version + ':' + import.meta.url.endsWith('/modules/version.js');
}
