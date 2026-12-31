// Between a page and the browser, for files.js: in a world of its own, in every frame.
(() => {
  const ask = (what) => webkit.messageHandlers.r3dfiles.postMessage(what).catch(() => "");

  // A field for a folder. The question goes out before WebKit asks for files, and its answer comes back before they do.
  document.addEventListener("r3d-folder", async () => {
    const places = await ask("folder");
    if (places) document.dispatchEvent(new CustomEvent("r3d-folder-places", { detail: places }));
  });

  // Files that are dropped or pasted, which WebKitGTK hides from pages. The frame they are dragged over asks for
  // them beforehand, and is told where each has its place once they are dropped. The files themselves can only come from
  // WebKit: out of a field for files in the page's own document, which the browser opens and answers.
  const field = () => Object.assign(document.createElement("input"), { type: "file", multiple: true });
  let dropped = null;
  const give = async (kind, said, target, where) => {
    const { key, places, tops } = JSON.parse(said), files = places.length ? await (self === top ? dropped : from(key)) : field();
    files.setAttribute("r3d", JSON.stringify([kind, places, tops]));
    (target.isConnected ? target : document).dispatchEvent(new MouseEvent("r3d-files", { ...where, relatedTarget: files, bubbles: true, composed: true }));
    if (files.getAttribute("r3d") === "left" && kind === "drop") ask("open");
  };
  // How WebKit shows files of other programs: as addresses, and nothing else beside them.
  const areFiles = (event, data) => event.isTrusted && data?.types.length === 1 && data.types[0] === "text/uri-list";
  let at = null, asking = false;
  const over = async (event) => {
    if (!areFiles(event, event.dataTransfer)) return;
    const { clientX, clientY, screenX, screenY, ctrlKey, shiftKey, altKey, metaKey } = event;
    at = [event.composedPath()[0], { clientX, clientY, screenX, screenY, ctrlKey, shiftKey, altKey, metaKey }];
    if (event.type !== "dragenter" || asking) return;
    asking = true;
    const said = await ask("drop");
    asking = false;
    if (said) give("drop", said, ...at);
  };
  for (const type of ["dragenter", "dragover"]) addEventListener(type, over, true);
  addEventListener("paste", async (event) => {
    if (!areFiles(event, event.clipboardData)) return;
    event.stopImmediatePropagation();
    event.preventDefault();
    const target = event.composedPath()[0], said = await ask("paste");
    if (said) give("paste", said, target, {});
  }, true);

  // From one frame to another there is no way but messages, which the page is not to see. Whoever has the key was
  // told by the browser.
  const hear = (key, act) => addEventListener("message", function heard(event) {
    if (event.data?.r3dFiles !== key) return;
    event.stopImmediatePropagation();
    removeEventListener("message", heard, true);
    act(event);
  }, true);
  const from = (key) => new Promise((done) => {
    hear(key, (event) => done(Object.assign(field(), { files: event.data.files })));
    top.postMessage({ r3dFiles: key }, "*");
  });
  // The browser calls this in the page itself, for whichever frame it is, and answers what the field asks.
  globalThis.r3dFiles = (key) => {
    const files = field();
    dropped = new Promise((done) => files.addEventListener("change", () => done(files), { once: true }));
    hear(key, ({ source, origin }) => dropped.then(() => source.postMessage({ r3dFiles: key, files: files.files }, origin === "null" ? "*" : origin)));
    files.click();
  };
})();
