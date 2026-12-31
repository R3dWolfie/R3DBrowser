// Between a page and the browser, for folders.js: in a world of its own, in every frame. The question goes
// out before WebKit asks for files, and its answer comes back before they do.
document.addEventListener("r3d-folder", async () => {
  const places = await webkit.messageHandlers.r3dfolder.postMessage("").catch(() => "");
  if (places) document.dispatchEvent(new CustomEvent("r3d-folder-places", { detail: places }));
});
