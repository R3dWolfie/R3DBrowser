// Between a page and the browser, for passkeys. This runs in the isolated world at the start of
// every top document, where the page cannot reach it. Only something in this very document can
// send it an event, so what it hands on comes from the top frame and no other; and the browser's
// answer comes back to this document's own promise, so it reaches the document that asked or
// nobody. Nothing is run in the page for it, which would count as the user's click there.
document.addEventListener("r3d-passkeys", async (e) => {
  // A string comes over from the page's world as it is. Anything else is not for us.
  if (typeof e.detail !== "string" || e.detail.length > 262144) return;
  // Whether the user has just clicked or typed in the page is asked here, where the page cannot
  // answer for them.
  const active = navigator.userActivation?.isActive ?? true;
  const answer = await webkit.messageHandlers.r3dpasskeys.postMessage(JSON.stringify({ origin: self.origin, active, text: e.detail })).catch(() => "");
  if (answer) document.dispatchEvent(new CustomEvent("r3d-passkeys-reply", { detail: answer }));
});
