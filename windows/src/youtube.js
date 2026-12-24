// Behind its player YouTube keeps the video's thumbnail, as large as the video and blurred. WebKit's
// Windows build draws on the processor and drew that blur again for every frame of the video in
// front of it, which took longer than the video itself.
if (/(^|\.)youtube\.com$/.test(location.hostname)) {
  const style = new CSSStyleSheet();
  style.replaceSync(".player-container-background-image { display: none !important; }");
  document.adoptedStyleSheets.push(style);
}
