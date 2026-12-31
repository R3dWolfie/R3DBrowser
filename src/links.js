// Links lose what only tells a site where a visitor came from as they are used: clicked, gone to with
// Enter, dragged, or given the menu that can copy them. LISTS are those of core/src/links.rs, whose
// `cleaned` does the same for addresses that come from elsewhere. Runs in every frame, in a world of its own.
const cleaned = (address) => {
  const end = (address + "#").indexOf("#"), start = address.indexOf("?");
  if (start < 0 || start > end || !/^https?:/i.test(address)) return address;
  const lower = address.toLowerCase();
  if (LISTS.leftAlone.some((word) => lower.includes(word))) return address;
  const host = "." + new URL(address).hostname;
  const names = LISTS.sites.filter(([site]) => host.endsWith("." + site)).reduce((all, [, more]) => all.concat(more), LISTS.names);
  const follows = (piece) => {
    const name = piece.split("=")[0].toLowerCase();
    return names.some((one) => (one.endsWith("*") ? name.startsWith(one.slice(0, -1)) : name === one));
  };
  const pieces = address.slice(start + 1, end).split("&"), kept = pieces.filter((piece) => !follows(piece));
  if (kept.length === pieces.length) return address;
  return address.slice(0, start) + (kept.length ? "?" + kept.join("&") : "") + address.slice(end);
};
const clean = (event) => {
  const from = event.target.shadowRoot ? event.composedPath()[0] : event.target;
  const link = from.closest?.("a[href], area[href]");
  if (!link || !link.href.includes("?")) return;
  const address = cleaned(link.href);
  if (address !== link.href) link.href = address;
};
// What a press leads to. First and last: a page can put them back in as the link is clicked. Listened for only
// then, as every click that a script makes would come by here as well, and some pages live on those.
const later = (listen) => {
  for (const type of ["click", "auxclick", "dragstart", "contextmenu"]) for (const capture of [true, false]) listen(type, use, { capture, passive: true });
};
const use = (event) => {
  clean(event);
  if (event.isTrusted) setTimeout(later, 0, removeEventListener);
};
const press = (event) => {
  if (!event.isTrusted || (event.type === "keydown" && !["Enter", "ContextMenu", "F10"].includes(event.key))) return;
  clean(event);
  later(addEventListener);
};
for (const type of ["pointerdown", "keydown"]) addEventListener(type, press, { capture: true, passive: true });
