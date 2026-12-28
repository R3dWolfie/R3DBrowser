// Tells the browser which icons the page names for itself, the best first: WebKit's interface for
// Windows does not. Runs where the page cannot reach it.
(() => {
  const RIGHT = 32;
  let said = "", left = 10;
  const look = () => {
    const icons = [...document.querySelectorAll("link[rel~=icon i][href], link[rel~=apple-touch-icon i][href]")].map((link) => {
      const size = Math.max(0, ...(link.getAttribute("sizes") ?? "").split(/\s+/).map((s) => parseInt(s) || 0));
      const vector = /\.svg($|\?)/i.test(link.href) || link.type === "image/svg+xml";
      // Large enough but not much larger; one that does not say its size after those; drawings, which may not be readable, last.
      return { address: link.href, order: vector ? 9000 : size >= RIGHT ? size - RIGHT : size ? 5000 - size : 4000 };
    });
    icons.sort((a, b) => a.order - b.order);
    const addresses = [...new Set(icons.map((icon) => icon.address))].slice(0, 4);
    if (/^https?:$/.test(location.protocol)) addresses.push(new URL("/favicon.ico", location.href).href);
    const text = JSON.stringify({ type: "icons", page: location.href, addresses });
    if (text === said || !addresses.length || !left--) return;
    said = text;
    webkit.messageHandlers.r3dbrowser.postMessage(text);
  };
  look();
  let waiting = 0;
  new MutationObserver(() => (waiting ||= setTimeout(() => { waiting = 0; look(); }, 500))).observe(document.head ?? document.documentElement, {
    childList: true, subtree: true, attributeFilter: ["href", "rel"],
  });
})();
