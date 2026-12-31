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

  // Dark ink and nothing behind it, as many a site's name is drawn: turned back it would be dark on
  // dark, so it stays turned around with the page. Told by a look at 32 x 32 points of it. A picture
  // of another site is not to be read, and a photograph has more colours than ink.
  const INK = "r3d-ink", SIDE = 32, seen = new WeakMap();
  let pen = null;
  const isInk = (image) => {
    const from = image.currentSrc;
    if (/\.jpe?g($|\?)/i.test(from) || !(from.startsWith("data:") || from.startsWith(location.origin + "/"))) return false;
    if (image.naturalWidth * image.naturalHeight > 2e6) return false;
    pen ??= Object.assign(document.createElement("canvas"), { width: SIDE, height: SIDE }).getContext("2d", { willReadFrequently: true });
    let points;
    try {
      pen.clearRect(0, 0, SIDE, SIDE);
      pen.drawImage(image, 0, 0, SIDE, SIDE);
      points = pen.getImageData(0, 0, SIDE, SIDE).data;
    } catch {
      pen = null; // It took in what is not to be read, and stays shut.
      return false;
    }
    let clear = 0, ink = 0, dark = 0;
    const colours = new Map();
    for (let i = 0; i < points.length; i += 4) {
      const [red, green, blue, there] = points.subarray(i, i + 4);
      if (there < 25) {
        clear++;
        continue;
      }
      const colour = ((red >> 3) << 10) | ((green >> 3) << 5) | (blue >> 3);
      colours.set(colour, (colours.get(colour) || 0) + there);
      ink += there;
      if (0.299 * red + 0.587 * green + 0.114 * blue < 115) dark += there;
    }
    const most = [...colours.values()].sort((a, b) => b - a).slice(0, 4).reduce((sum, one) => sum + one, 0);
    return clear > (SIDE * SIDE) / 5 && ink > 1000 && dark > ink * 0.9 && most > ink * 0.7;
  };
  const findInk = (image) => {
    if (!image.complete || !image.naturalWidth || seen.get(image) === image.currentSrc) return;
    seen.set(image, image.currentSrc);
    image.toggleAttribute(INK, isInk(image));
  };

  // A picture that an element's own style puts behind it is not to be turned around. They are
  // looked for a few times after something may have come: a rule of dark.css that looks into
  // styles would slow every script down that sets one.
  const PICTURE = "r3d-picture", LAYERS = "r3d-layers", SOON = 500, LAST = 4000;
  let pause = 0;
  const pictures = () => {
    for (const element of document.querySelectorAll(`[style*="url("], [${PICTURE}]`)) {
      element.toggleAttribute(PICTURE, element.style.backgroundImage.includes("url("));
    }
    for (const image of document.images) findInk(image);
    // What WebKit may put together by itself: dark-layers.css says why that matters.
    document.documentElement.toggleAttribute(LAYERS, !!document.querySelector("iframe, canvas, video, embed, object"));
  };
  const later = () => setTimeout(() => {
    pause = pause < LAST ? pause * 2 : 0;
    if (!document.documentElement?.hasAttribute(ATTRIBUTE)) pause = 0;
    else pictures();
    if (pause) later();
  }, pause);
  const picturesSoon = () => {
    const running = pause > 0;
    pause = SOON;
    if (!running) later();
  };

  // A light frame in a light page of the same site is turned around with that page. Any other is
  // turned back by the page around it, and a light one then turns itself: that is right too, but
  // two pictures as large as the frame are made and turned for each one that is shown.
  const WITH_PAGE = "r3d-with-page";
  const holder = () => (frameElement?.localName === "iframe" ? frameElement : null);

  const set = (dark) => {
    const root = document.documentElement, frame = holder(), was = root.getAttribute(ATTRIBUTE);
    const together = dark && !!frame?.ownerDocument.documentElement.hasAttribute(ATTRIBUTE) && !frame.closest(`[${PICTURE}]`);
    frame?.toggleAttribute(WITH_PAGE, together);
    if (dark) {
      pictures();
      picturesSoon();
      // White behind a page that names no colour, to be turned dark with the rest. A frame stays
      // see-through.
      const how = together ? "inside" : self === top && behind(root) === null ? "bare" : "";
      if (was !== how) root.setAttribute(ATTRIBUTE, how);
    } else {
      root.removeAttribute(ATTRIBUTE);
      root.removeAttribute(LAYERS);
    }
    // What holds for the frames in here hangs on this. Those of other sites are not to be reached.
    if (dark !== (was !== null) && !stopped) {
      for (const inner of document.querySelectorAll("iframe")) inner.contentDocument && inner.contentWindow.r3dDark?.look();
    }
  };

  const look = (sure) => {
    if (!stopped && document.documentElement && (sure || styled())) set(light());
  };
  // Only when the page is about to be drawn, and its styles and layout are worked out anyway:
  // asked for in between, they are worked out once more for each time.
  const lookSoon = () => {
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(() => {
      waiting = false;
      look(document.readyState === "complete");
    });
  };

  // A page can change its colours later, as with a dark switch of its own. Those are kept on
  // these two.
  const watch = new MutationObserver(lookSoon);
  const watched = (element) => element && watch.observe(element, { attributes: true, attributeFilter: ["class", "style", "data-theme", "data-color-mode", "data-bs-theme"] });

  const tell = (message) => {
    for (let i = 0; i < frames.length; i++) frames[i].postMessage(message, "*");
  };
  globalThis.r3dDark = {
    look() {
      look(document.readyState === "complete");
    },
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

  for (const event of ["scroll", "click", "keydown", "load", "visibilitychange"]) {
    document.addEventListener(event, () => document.documentElement?.hasAttribute(ATTRIBUTE) && picturesSoon(), { capture: true, passive: true });
  }

  // Before it is first drawn.
  document.addEventListener("load", (event) => {
    if (event.target.localName === "img" && document.documentElement.hasAttribute(ATTRIBUTE)) findInk(event.target);
  }, true);

  // The next page in this frame says for itself what it is.
  addEventListener("pagehide", () => holder()?.removeAttribute(WITH_PAGE));

  watched(document.documentElement);
  if (document.readyState === "complete") {
    watched(document.body);
    look(true);
  } else {
    // Before the page is first drawn, so that a light page does not flash white.
    lookSoon();
    document.addEventListener("DOMContentLoaded", () => {
      watched(document.body);
      lookSoon();
    });
    addEventListener("load", () => {
      lookSoon();
      // Pages that choose their colours with a script are done a little later.
      setTimeout(lookSoon, 1500);
    });
  }
}
