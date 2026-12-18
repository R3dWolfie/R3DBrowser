// Fingerprinting protection. What a page reads back from a canvas, from WebGL and from audio
// differs a little from one computer to the next, and that tells them apart. Here a little noise
// goes into those answers: the same all session on one site, another on the next site, so the
// answers are no use for following someone around. The screen is reported as a common size.
//
// This runs in the page's own world at the start of every document and frame, because that is
// where these functions live; the page can therefore find it if it looks hard enough. It holds
// one secret, `seed`, which belongs to this site alone: the browser makes it from the site's
// name and a key that never leaves the browser, so reading it tells a site nothing about what
// another site got. What it uses later is called through `apply`, so a page that replaces
// `call` or `WeakMap.prototype.get` gets neither the seed nor the engine's own functions out
// of it.
//
// Every document pays for this, used or not: about a third of a millisecond and some 150 kB.
// Hence what is put off until a page draws; see "Canvas and WebGL".
(SITE, seed) => {
  "use strict";
  const apply = Reflect.apply, describe = Object.getOwnPropertyDescriptor, define = Object.defineProperty, above = Object.getPrototypeOf;

  // The seed is for the site the tab shows. A document of another one (the browser changes the
  // script while a tab goes elsewhere) gets a seed of its own, which is gone with the document.
  try {
    const all = location.ancestorOrigins, top = all && all.length ? all[all.length - 1] : origin;
    const rest = top.slice(top.indexOf("://") + 3), port = rest.indexOf(":", rest.indexOf("]") + 1);
    const host = port < 0 ? rest : rest.slice(0, port);
    if (!SITE || (host !== SITE && !host.endsWith("." + SITE))) seed = 0;
  } catch {
    seed = 0;
  }
  seed ||= (Math.random() * 0x100000000) | 1;

  // ---- The noise ----

  const typed = above(Uint8Array.prototype), Bits = Uint32Array;
  const kindOf = describe(typed, Symbol.toStringTag).get, lengthOf = describe(typed, "length").get;
  const bufferOf = describe(typed, "buffer").get, offsetOf = describe(typed, "byteOffset").get;
  const whole = { __proto__: null, Uint8Array: 1, Uint8ClampedArray: 1, Int8Array: 1, Uint16Array: 1, Int16Array: 1, Uint32Array: 1, Int32Array: 1 };

  // Changes the lowest bit of a few of `values`, which hold `per` numbers for each pixel or
  // sample. Which ones depends on the seed alone, so that reading the same thing twice gives the
  // same answer. A value equal to the one before it stays: flat colour, empty space and silence
  // are the same on every computer, and pages that look a thing up by its exact colour go on
  // working. Fewer than 256 pixels stay as they are for the same reason: a page that asks what
  // is under the mouse reads a few. Returns whether anything changed.
  const blur = (values, per, from = 0, to) => {
    const kind = apply(kindOf, values, []);
    // Fractions are changed through their bits.
    const a = kind === "Float32Array" ? new Bits(apply(bufferOf, values, []), apply(offsetOf, values, []), apply(lengthOf, values, [])) : whole[kind] ? values : null;
    if (!a) return false;
    const length = apply(lengthOf, a, []);
    if (!(to <= length)) to = length;
    if (!(from >= 0) || to - from < 256 * per) return false;
    let s = seed, changed = false;
    for (let i = from + per * (1 + (s & 15)); i < to; i += per * (1 + (s >>> 27))) {
      s ^= s << 13;
      s ^= s >>> 17;
      s ^= s << 5;
      // One of red, green and blue; never how see-through a pixel is.
      const k = i + (per < 3 ? 0 : (s >>> 8) % 3), value = a[k];
      // Not infinity either, which one bit more would turn into no number at all.
      if (value !== a[k - per] && (value & 0x7f800000) !== 0x7f800000) {
        a[k] = value ^ 1;
        changed = true;
      }
    }
    return changed;
  };

  // ---- Standing in for the engine's functions ----

  const natives = new WeakMap(); // Ours, and the function of the engine each stands in for.
  const get = WeakMap.prototype.get, set = WeakMap.prototype.set;
  // Puts `make(native)` where `proto[name]` is, with its name, its length and the same kind of
  // property. Asked for its source, it shows the engine's.
  const replace = (proto, name, make, part = "value") => {
    const property = describe(proto, name), native = property?.[part];
    if (typeof native !== "function") return;
    const ours = make(native);
    define(ours, "name", { value: native.name, configurable: true });
    define(ours, "length", { value: native.length, configurable: true });
    apply(set, natives, [ours, native]);
    define(proto, name, { ...property, [part]: ours });
  };
  // Functions are written as methods and getters: those cannot be called with `new` and have no
  // `prototype`, like the engine's.
  const getter = (answer) => (native) => describe({ get f() { apply(native, this, []); return answer(); } }, "f").get;
  replace(Function.prototype, "toString", (native) => ({ f() { return apply(native, apply(get, natives, [this]) ?? this, arguments); } }).f);

  // ---- Canvas and WebGL ----

  // A document that never draws pays for none of this. The functions that read a canvas are
  // replaced when the page first asks for something to draw with, once for each kind of it:
  // most documents never do, and making WebGL's functions alone would double what this script
  // costs each of them. The price is that a page which takes, say, `getImageData` from
  // `CanvasRenderingContext2D.prototype` before it asks for its first context holds the
  // engine's own. The scripts that fingerprint everyone ask the context they draw with.
  const kinds = new WeakMap(); // What a kind of context is made from, and the engine's functions for reading a canvas with it.
  // How many numbers a pixel takes in what readPixels hands out: by format, or one if packed.
  const parts = { __proto__: null, 0x1908: 4, 0x8d99: 4, 0x1907: 3, 0x8d98: 3, 0x8227: 2, 0x8228: 2, 0x190a: 2 };
  const packed = { __proto__: null, 0x8033: 1, 0x8034: 1, 0x8363: 1, 0x8368: 1, 0x8c3b: 1, 0x8c3e: 1, 0x84fa: 1 };
  let pixelsOf; // Gives the pixels of an ImageData.
  const prepare = (context) => {
    const kind = above(context), known = apply(get, kinds, [kind]);
    if (known) return known;
    const tools = { draw: kind.drawImage, read: kind.getImageData, write: kind.putImageData };
    apply(set, kinds, [kind, tools]);
    replace(kind, "getImageData", (native) => ({ f() {
      const image = apply(native, this, arguments);
      pixelsOf ??= describe(above(image), "data").get;
      blur(apply(pixelsOf, image, []), 4);
      return image;
    } }).f);
    replace(kind, "readPixels", (native) => ({ f(x, y, w, h, format, type, pixels, offset) {
      const result = apply(native, this, arguments);
      const per = packed[type] ? 1 : parts[format] || 1, from = offset >>> 0;
      blur(pixels, per, from, from + w * h * per);
      return result;
    } }).f);
    // Pixels read into a buffer of the graphics card come out here.
    replace(kind, "getBufferSubData", (native) => ({ f(target, at, into, offset, length) {
      const result = apply(native, this, arguments);
      if (target === 0x88eb) blur(into, 4, offset >>> 0, length ? (offset >>> 0) + length : undefined);
      return result;
    } }).f);
    return tools;
  };
  // For a canvas in the page and for one that is not: what hands out contexts tells us of each,
  // and what gives a canvas as a picture gives a copy with the noise in it.
  const canvases = (Canvas, blank) => {
    if (!Canvas) return;
    const width = describe(Canvas.prototype, "width"), height = describe(Canvas.prototype, "height"), contextOf = Canvas.prototype.getContext;
    // The copy, or nothing if no pixel changes or the canvas may not be read.
    const still = (canvas) => {
      try {
        const w = apply(width.get, canvas, []), h = apply(height.get, canvas, []);
        if (w * h < 256) return;
        const copy = blank();
        apply(width.set, copy, [w]);
        apply(height.set, copy, [h]);
        const context = apply(contextOf, copy, ["2d"]), tools = prepare(context);
        apply(tools.draw, context, [canvas, 0, 0]);
        const image = apply(tools.read, context, [0, 0, w, h]);
        pixelsOf ??= describe(above(image), "data").get;
        if (!blur(apply(pixelsOf, image, []), 4)) return;
        apply(tools.write, context, [image, 0, 0]);
        return copy;
      } catch {}
    };
    replace(Canvas.prototype, "getContext", (native) => ({ f() {
      const context = apply(native, this, arguments);
      if (context !== null && typeof context === "object") prepare(context);
      return context;
    } }).f);
    const encoded = (native) => ({ f() { return apply(native, still(this) || this, arguments); } }).f;
    for (const name of ["toDataURL", "toBlob", "convertToBlob"]) replace(Canvas.prototype, name, encoded);
  };
  const page = document, element = Document.prototype.createElementNS, Offscreen = self.OffscreenCanvas;
  canvases(self.HTMLCanvasElement, () => apply(element, page, ["http://www.w3.org/1999/xhtml", "canvas"]));
  canvases(Offscreen, () => new Offscreen(1, 1));

  // ---- Audio ----

  const Sound = self.AudioBuffer?.prototype;
  if (Sound) {
    const noisy = new WeakMap(); // Buffers, and which of their channels have the noise.
    const samples = Sound.getChannelData;
    // A channel's samples are the buffer's own, not a copy: the noise goes into them once.
    const channel = (buffer, asked) => {
      const data = apply(samples, buffer, asked), at = asked[0] >>> 0, had = apply(get, noisy, [buffer]) | 0;
      if (at < 31 && !(had & (1 << at))) {
        apply(set, noisy, [buffer, had | (1 << at)]);
        blur(data, 1);
      }
      return data;
    };
    replace(Sound, "getChannelData", () => ({ f() { return channel(this, arguments); } }).f);
    replace(Sound, "copyFromChannel", (native) => ({ f(into, at) {
      try { channel(this, [at]); } catch {}
      return apply(native, this, arguments);
    } }).f);
  }
  const heard = (native) => ({ f(into) { const result = apply(native, this, arguments); blur(into, 1); return result; } }).f;
  for (const name of ["getFloatFrequencyData", "getByteFrequencyData", "getFloatTimeDomainData", "getByteTimeDomainData"]) {
    replace(self.AnalyserNode?.prototype ?? {}, name, heard);
  }

  // ---- The computer ----

  // WebKit says 8 for every computer with eight processors or more; here for the others too.
  replace(Navigator.prototype, "hardwareConcurrency", getter(() => 8), "get");
  // The screen is the smallest common one that the window fits on, and the window is at its
  // corner: how large the monitors are and where the window is on them is nobody's business.
  // How many pixels make a CSS pixel stays true, as pages are laid out by it.
  const outer = ["outerWidth", "outerHeight"].map((name) => (describe(self, name) ?? describe(Window.prototype, name)).get);
  const common = [[1366, 768], [1536, 864], [1920, 1080], [2560, 1440], [3840, 2160]];
  const screenSize = (side) => () => {
    const w = apply(outer[0], self, []), h = apply(outer[1], self, []);
    for (let i = 0; i < 5; i++) if (common[i][0] >= w && common[i][1] >= h) return common[i][side];
    return side ? h : w;
  };
  for (const [name, side] of [["width", 0], ["height", 1], ["availWidth", 0], ["availHeight", 1]]) replace(Screen.prototype, name, getter(screenSize(side)), "get");
  for (const name of ["availLeft", "availTop"]) replace(Screen.prototype, name, getter(() => 0), "get");
  for (const name of ["screenX", "screenY", "screenLeft", "screenTop"]) replace(describe(self, name) ? self : Window.prototype, name, getter(() => 0), "get");
}
