// Files for pages, where WebKitGTK gives them none: whole folders for fields with `webkitdirectory`, and what is
// dropped on a page or pasted. WebKit goes through a folder in the page's own process, which sees no files here,
// and it hides dropped files altogether (https://webkit.org/b/271957), as that process could name any file and
// get it. So the browser goes through them (src/browser/files.rs) and hands over the files, and this says which place
// each had. It runs in the page's own world in every frame, and does nothing before the user presses something or
// drags something over the page.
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

  // Files are dragged over the page. What it asks is whether they are any: WebKit only shows it an address.
  const like = (kind, own) => Object.create(kind.prototype, Object.getOwnPropertyDescriptors(own));
  const listOf = (items) => like(DataTransferItemList, { ...items, length: items.length, [Symbol.iterator]: () => items.values(), add: () => null, remove() {}, clear() {} });
  for (const type of ["dragenter", "dragover", "dragleave"]) {
    addEventListener(type, (event) => {
      const data = event.dataTransfer;
      if (!event.isTrusted || data?.types.length !== 1 || data.types[0] !== "text/uri-list") return;
      const items = listOf([like(DataTransferItem, { kind: "file", type: "", getAsFile: () => null, getAsString() {}, webkitGetAsEntry: () => null })]);
      Object.defineProperties(data, { types: { value: Object.freeze(["Files"]) }, items: { value: items } });
      Object.defineProperty(event, "dataTransfer", { value: data });
    }, true);
  }

  // What a page walks through that got a folder, in place of WebKit's own.
  const soon = (done, value) => typeof done === "function" && queueMicrotask(() => done(value));
  const entriesOf = (files, tops) => {
    const entries = new Map(), within = Symbol(), filesystem = like(FileSystem, { name: "dropped" });
    const find = (from, path) => {
      const steps = path.startsWith("/") ? [] : from.split("/").filter(Boolean);
      for (const step of path.split("/")) if (step === "..") steps.pop(); else if (step && step !== ".") steps.push(step);
      return entries.get(steps.join("/"));
    };
    const add = (path, file) => {
      if (entries.has(path)) return entries.get(path);
      const above = path && add(path.slice(0, Math.max(path.lastIndexOf("/"), 0)), null), inside = [];
      const get = (isFile) => (place, options, done, failed) => {
        const found = find(path, place ?? "");
        if (found?.isFile === isFile) soon(done, found);
        else soon(failed, new DOMException("It is not there", found ? "TypeMismatchError" : "NotFoundError"));
      };
      const both = { name: path.slice(path.lastIndexOf("/") + 1), fullPath: "/" + path, filesystem, isFile: !!file, isDirectory: !file, getParent: (done) => soon(done, above || entry) };
      const createReader = () => {
        let left = inside;
        return like(FileSystemDirectoryReader, { readEntries: (done) => (soon(done, left), left = []) });
      };
      const entry = file
        ? like(FileSystemFileEntry, { ...both, file: (done) => soon(done, file) })
        : like(FileSystemDirectoryEntry, { ...both, getFile: get(true), getDirectory: get(false), createReader });
      Object.defineProperty(entry, within, { value: inside });
      entries.set(path, entry);
      if (above) above[within].push(entry);
      return entry;
    };
    Object.defineProperty(filesystem, "root", { value: add("", null) });
    for (const [name, isFolder] of tops) if (isFolder) add(name, null);
    files.forEach((file, path) => add(path, file));
    return entries;
  };

  // They are dropped or pasted: the page gets the event anew, with the files in it. Says on the field they came
  // in whether nobody wanted them.
  document.addEventListener("r3d-files", (event) => {
    event.stopImmediatePropagation();
    const target = event.composedPath()[0], from = event.relatedTarget, [kind, places, tops] = JSON.parse(from.getAttribute("r3d"));
    const files = new Map([...from.files].map((file, i) => [places[i], file])), entries = entriesOf(files, tops);
    const data = new DataTransfer(), items = [];
    for (const [name, isFolder] of tops) {
      const file = isFolder ? new File([], name) : files.get(name);
      if (!file) continue;
      data.items.add(file);
      items.push(like(DataTransferItem, { kind: "file", type: file.type, getAsFile: () => file, getAsString() {}, webkitGetAsEntry: () => entries.get(name) }));
    }
    Object.defineProperty(data, "items", { value: listOf(items) });
    const { clientX, clientY, screenX, screenY, ctrlKey, shiftKey, altKey, metaKey } = event;
    const all = { bubbles: true, cancelable: true, composed: true }, where = { clientX, clientY, screenX, screenY, ctrlKey, shiftKey, altKey, metaKey };
    const [again, of] = kind === "drop" ? [new DragEvent("drop", { ...all, ...where }), "dataTransfer"] : [new ClipboardEvent("paste", all), "clipboardData"];
    Object.defineProperty(again, of, { value: data });
    if (!target.dispatchEvent(again)) return;
    // The page leaves it to the field they were dropped on.
    const own = new DataTransfer(), isFolders = isForFolders(target);
    const taken = isFolders ? places : places.filter((place) => !place.includes("/")).slice(0, target.multiple ? undefined : 1);
    if (kind !== "drop" || !(target instanceof HTMLInputElement) || target.type !== "file" || target.disabled || !taken.length) return from.setAttribute("r3d", "left");
    for (const place of taken) own.items.add(files.get(place));
    target.files = own.files;
    given = [...target.files];
    if (isFolders) given.forEach((file, i) => Object.defineProperty(file, "webkitRelativePath", { value: taken[i], enumerable: true, configurable: true }));
    for (const type of ["input", "change"]) target.dispatchEvent(new Event(type, { bubbles: true, composed: type === "input" }));
  }, true);
})();
