// Dark pages: finds out whether this page is light once its own styles are in, and if so marks
// it for the style sheet that turns it dark (dark.css). A page that is dark already costs these
// looks and no more. Runs in every frame: each decides for itself.
const kind = document.contentType;
if ((kind === "text/html" || kind === "application/xhtml+xml") && !globalThis.r3dDark) {
  const ATTRIBUTE = "r3d-dark";
  let stopped = false, waiting = false;

  // How light a colour is, from 0 to 1, as getComputedStyle writes it. Nothing for one that is
  // seen through.
  const shade = (color) => {
    const open = color.indexOf("(");
    const n = color.slice(open + 1).split(/[\s,\/)]+/).map(parseFloat).filter((x) => !isNaN(x));
    if (open < 0 || n.length < 3 || (n.length > 3 && n[3] < 0.5)) return null;
    if (color.startsWith("rgb")) return (0.299 * n[0] + 0.587 * n[1] + 0.114 * n[2]) / 255;
    if (color.startsWith("color")) return 0.299 * n[0] + 0.587 * n[1] + 0.114 * n[2];
    if (color.startsWith("ok")) return n[0];
    return n[0] / 100; // lab and lch
  };
  const behind = (element) => shade(getComputedStyle(element).backgroundColor);

  // Until its style sheets are in, a page looks light whatever it is.
  const styled = () => {
    for (const link of document.querySelectorAll('link[rel~="stylesheet" i]')) {
      if (link.href && !link.sheet && !link.disabled && (!link.media || matchMedia(link.media).matches)) return false;
    }
    return true;
  };

  const light = () => {
    const root = document.documentElement, body = document.body;
    // A page that says it has a dark scheme is drawn dark by WebKit where it names no colour.
    const declared = getComputedStyle(root).colorScheme + " " + (document.querySelector('meta[name="color-scheme" i]')?.content || "");
    if (/\bdark\b/.test(declared) && (!/\blight\b/.test(declared) || matchMedia("(prefers-color-scheme: dark)").matches)) return false;
    let found = (body && behind(body)) ?? behind(root);
    // No colour: white is behind a page. A frame shows what is behind it, and was written for
    // a light page if its text is dark.
    found ??= self === top || shade(getComputedStyle(body || root).color) < 0.5 ? 1 : 0;
    // Many pages are one box over everything, and that box has the colour.
    if (found > 0.5 && body) {
      for (let e = document.elementFromPoint(innerWidth / 2, innerHeight / 2); e && e !== body && e !== root; e = e.parentElement) {
        const own = behind(e);
        if (own !== null) {
          found = own;
          break;
        }
      }
    }
    return found > 0.5;
  };

  const set = (dark) => {
    const root = document.documentElement;
    if (!dark) return root.removeAttribute(ATTRIBUTE);
    // White behind a page that names no colour, to be turned dark with the rest. A frame stays
    // see-through.
    const how = self === top && behind(root) === null ? "bare" : "";
    if (root.getAttribute(ATTRIBUTE) !== how) root.setAttribute(ATTRIBUTE, how);
  };

  const look = (sure) => {
    if (!stopped && document.documentElement && (sure || styled())) set(light());
  };

  // A page can change its colours later, as with a dark switch of its own. Those are kept on
  // these two.
  const watch = new MutationObserver(() => {
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(() => {
      waiting = false;
      look(document.readyState === "complete");
    });
  });
  const watched = (element) => element && watch.observe(element, { attributes: true, attributeFilter: ["class", "style", "data-theme", "data-color-mode", "data-bs-theme"] });

  const tell = (message) => {
    for (let i = 0; i < frames.length; i++) frames[i].postMessage(message, "*");
  };
  globalThis.r3dDark = {
    // The setting or the site's switch went off: the page as it was, here and in its frames.
    stop() {
      stopped = true;
      set(false);
      tell("r3d-dark-stop");
    },
    start() {
      stopped = false;
      look(true);
      tell("r3d-dark-start");
    },
  };
  addEventListener("message", (event) => {
    if (self === top || event.source !== parent) return;
    if (event.data === "r3d-dark-stop") r3dDark.stop();
    if (event.data === "r3d-dark-start") r3dDark.start();
  });

  watched(document.documentElement);
  if (document.readyState === "complete") {
    watched(document.body);
    look(true);
  } else {
    // Before the page is first drawn, so that a light page does not flash white.
    requestAnimationFrame(() => look(false));
    document.addEventListener("DOMContentLoaded", () => {
      watched(document.body);
      look(false);
    });
    addEventListener("load", () => {
      look(true);
      // Pages that choose their colours with a script are done a little later.
      setTimeout(() => look(true), 1500);
    });
  }
}
