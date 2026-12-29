// Gives pages `navigator.mediaSession`, which WebKit's Windows port has not: the way a site says what
// is playing, and what its own buttons for the next and the last piece do. It runs in the page's own
// world and tells the bridge (media-bridge.js), which decides nothing on its word but what is shown.
(() => {
  if ("mediaSession" in navigator) return;
  const ACTIONS = ["play", "pause", "seekbackward", "seekforward", "previoustrack", "nexttrack", "skipad", "stop", "seekto", "togglemicrophone", "togglecamera", "hangup", "previousslide", "nextslide"];
  const handlers = new Map();
  let metadata = null, state = "none";
  const tell = () => {
    const { title = "", artist = "", album = "", artwork = [] } = metadata ?? {};
    const picture = artwork.at(-1)?.src ?? "";
    document.dispatchEvent(new CustomEvent("r3d-media", { detail: JSON.stringify({ title, artist, album, picture, actions: [...handlers.keys()] }) }));
  };

  class MediaMetadata {
    constructor(init = {}) {
      const text = (value) => (value === undefined ? "" : String(value));
      this.title = text(init.title);
      this.artist = text(init.artist);
      this.album = text(init.album);
      const picture = ({ src, sizes = "", type = "" }) => Object.freeze({ src: new URL(src, document.baseURI).href, sizes, type });
      this.artwork = Object.freeze([...(init.artwork ?? [])].map(picture));
    }
  }

  class MediaSession {
    get metadata() { return metadata; }
    set metadata(value) {
      if (value !== null && !(value instanceof MediaMetadata)) throw new TypeError("metadata is not a MediaMetadata");
      metadata = value;
      tell();
    }
    get playbackState() { return state; }
    set playbackState(value) {
      if (["none", "paused", "playing"].includes(value)) state = value;
    }
    setActionHandler(action, handler) {
      if (!ACTIONS.includes(action)) throw new TypeError(`${action} is not a media session action`);
      if (handler === null) handlers.delete(action); else handlers.set(action, handler);
      tell();
    }
    setPositionState() {}
    setMicrophoneActive() { return Promise.resolve(); }
    setCameraActive() { return Promise.resolve(); }
  }

  const session = new MediaSession();
  Object.defineProperty(Navigator.prototype, "mediaSession", { get: () => session, enumerable: true, configurable: true });
  for (const [name, value] of Object.entries({ MediaMetadata, MediaSession })) {
    Object.defineProperty(window, name, { value, writable: true, configurable: true });
  }
  document.addEventListener("r3d-media-action", (event) => {
    const handler = handlers.get(event.detail);
    if (!handler) return;
    event.preventDefault();
    handler({ action: event.detail });
  });
})();
