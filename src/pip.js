// Picture-in-picture: picks the video to show alone and marks it and what it is inside of for
// pip.css. Called with the address of the video that was right-clicked, if one was. Returns the
// video's shape, or nothing if the page has no video.
(function (wanted) {
  const films = () => {
    const found = [];
    const collect = (root) => {
      for (const element of root.querySelectorAll("*")) {
        if (element.localName === "video") found.push(element);
        if (element.shadowRoot) collect(element.shadowRoot);
      }
    };
    collect(document);
    return found;
  };
  const videos = films();
  // How much of it is on screen.
  const seen = (element) => {
    const box = element.getBoundingClientRect();
    const width = Math.min(box.right, innerWidth) - Math.max(box.left, 0);
    const height = Math.min(box.bottom, innerHeight) - Math.max(box.top, 0);
    return width > 0 && height > 0 ? width * height : 0;
  };
  const largest = (list) => list.reduce((best, element) => (!best || seen(element) > seen(best) ? element : best), null);
  const playing = (video) => !video.paused && !video.ended && video.readyState > 2;
  let chosen =
    videos.find((video) => wanted && video.currentSrc === wanted) ||
    largest(videos.filter(playing)) ||
    largest(videos.filter((video) => video.readyState > 0 && seen(video) > 0));
  // A player from another site is a page of its own that cannot be looked into. One that may
  // fill the screen is taken for a player, and shown whole.
  const frame = !chosen;
  if (frame) {
    const players = [...document.querySelectorAll("iframe")].filter((f) => f.allowFullscreen || /fullscreen/.test(f.allow));
    chosen = largest(players.filter((f) => seen(f) > 20000));
  }
  if (!chosen) return "";
  const marked = [chosen];
  chosen.setAttribute("r3d-pip", "");
  const mark = () => {
    for (let e = chosen.parentNode; e; e = e.parentNode || e.host) {
      if (e.nodeType === 1 && !e.hasAttribute("r3d-pip-path")) {
        e.setAttribute("r3d-pip-path", "");
        marked.push(e);
      }
    }
  };
  mark();
  // Players move their video to another place in the page when the window gets small, or start anew
  // with another one, as YouTube's does.
  let missing = 0; // Since when there is none.
  const follow = () => {
    if (!chosen.isConnected && !frame) {
      const other = films().find((video) => playing(video) || video.autoplay || video.currentSrc);
      if (!other) return void (missing ||= Date.now());
      chosen = other;
      chosen.setAttribute("r3d-pip", "");
      marked.push(chosen);
    }
    missing = 0;
    mark();
  };
  const moved = new MutationObserver(follow);
  moved.observe(document, { childList: true, subtree: true });
  globalThis.r3dPip = {
    // "playing", "paused", "frame" for a player that cannot be asked, or "gone".
    state() {
      if (!chosen.isConnected) follow();
      if (!chosen.isConnected) return Date.now() - missing < 3000 ? "paused" : "gone";
      return frame ? "frame" : chosen.paused ? "paused" : "playing";
    },
    toggle() {
      if (frame) return;
      if (chosen.paused) chosen.play();
      else chosen.pause();
    },
    end() {
      moved.disconnect();
      for (const element of marked) {
        element.removeAttribute("r3d-pip");
        element.removeAttribute("r3d-pip-path");
      }
      delete globalThis.r3dPip;
    },
  };
  const box = chosen.getBoundingClientRect();
  return JSON.stringify({ width: chosen.videoWidth || box.width, height: chosen.videoHeight || box.height, state: r3dPip.state() });
})
