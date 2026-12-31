// Whole folders for pages, for fields with `webkitdirectory`. WebKit goes through the folder in the page's own
// process, which sees no files here: the page would get nothing. So the browser goes through it
// (src/browser/folders.rs) and hands over the files, and this says which place each had in the folder. It
// runs in the page's own world in every frame, and does nothing before the user presses something: until
// then no page can open a window for files anyway.
(() => {
  if (!("webkitdirectory" in HTMLInputElement.prototype)) return;
  let field = null, given = null;
  const isForFolders = (e) => e instanceof HTMLInputElement && e.type === "file" && e.webkitdirectory;
  const tell = (input) => {
    if (!isForFolders(input)) return;
    field = input;
    document.dispatchEvent(new CustomEvent("r3d-folder"));
  };
  const start = (event) => {
    if (!event.isTrusted) return;
    for (const type of ["pointerdown", "keydown"]) removeEventListener(type, start, true);
    addEventListener("click", (event) => tell(event.composedPath()[0]), true);
    // One that is in no document, as many pages make for a moment, tells only itself of its click.
    const before = (of, name, when) => {
      const own = of[name];
      if (own) of[name] = new Proxy(own, { apply: (own, self, all) => (when(self) && tell(self), Reflect.apply(own, self, all)) });
    };
    before(HTMLElement.prototype, "click", (self) => !self.isConnected);
    before(HTMLInputElement.prototype, "showPicker", () => true);
  };
  for (const type of ["pointerdown", "keydown"]) addEventListener(type, start, true);

  // The places of the files, in their order, which come before the files do.
  document.addEventListener("r3d-folder-places", (event) => {
    const input = field, places = JSON.parse(event.detail);
    input?.addEventListener("input", () => {
      given = [...input.files]; // Kept, or what is written on them would be lost.
      if (given.length === places.length) given.forEach((file, i) => Object.defineProperty(file, "webkitRelativePath", { value: places[i], enumerable: true, configurable: true }));
    }, { capture: true, once: true });
  });
})();
