// Tells the browser what plays in the page, for the keys and the panel of Windows that are about it,
// and does what they ask. In a world of its own, which the page cannot see.
(() => {
  const post = (message) => webkit.messageHandlers.r3dbrowser.postMessage(JSON.stringify(message));
  let last = null; // The film or sound that was started last.
  let about = {};
  const tell = () => post({ type: "media", playing: Boolean(last && !last.paused && !last.ended), film: last instanceof HTMLVideoElement, ...about });
  document.addEventListener("r3d-media", (event) => {
    try {
      const { title, artist, album, picture, actions } = JSON.parse(event.detail);
      about = { title, artist, album, picture, actions };
    } catch {
      return;
    }
    tell();
  });
  for (const what of ["play", "pause", "ended"]) {
    document.addEventListener(what, (event) => {
      if (what === "play") last = event.target;
      if (event.target === last) tell();
    }, true);
  }
  globalThis.r3dMedia = (action) => {
    // What the site says its button does comes first.
    if (!document.dispatchEvent(new CustomEvent("r3d-media-action", { detail: action, cancelable: true }))) return;
    if (!last?.isConnected) last = [...document.querySelectorAll("video, audio")].find((one) => !one.paused) ?? last;
    if (action === "play") last?.play();
    if (action === "pause" || action === "stop") last?.pause();
  };
})();
