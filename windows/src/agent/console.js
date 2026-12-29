// Keeps the latest console messages of a controlled page for its agent. WebKit's interface for
// Windows hands none to the browser, so this runs in the page's own world, where console is. The
// page can therefore add lines of its own, which it also can by logging. The lines stay here, so
// that a noisy page sends the browser nothing, until driver.rs asks for them with an event.
(() => {
  const lines = [];
  const text = value => {
    if (typeof value === "string") return value;
    try {
      if (value instanceof Error) return String(value);
      const json = JSON.stringify(value);
      return json === undefined ? String(value) : json;
    } catch {
      try { return String(value); } catch { return "[object]"; }
    }
  };
  const note = (level, parts) => {
    try {
      lines.push(level + ": " + parts.map(text).join(" ").slice(0, 1000));
      if (lines.length > 80) lines.shift();
    } catch {}
  };
  for (const [name, level] of [["log", "log"], ["info", "info"], ["warn", "warn"], ["error", "error"], ["debug", "debug"], ["trace", "log"]]) {
    const real = console[name];
    if (typeof real !== "function") continue;
    console[name] = function (...parts) {
      note(level, parts);
      return real.apply(this, parts);
    };
  }
  console.assert = (real => function (passed, ...parts) {
    if (!passed) note("error", ["Assertion failed", ...parts]);
    return real.apply(this, [passed, ...parts]);
  })(console.assert);
  addEventListener("error", event => {
    if (event instanceof ErrorEvent) note("error", [event.message + (event.filename ? " (" + event.filename + ":" + event.lineno + ")" : "")]);
  });
  addEventListener("unhandledrejection", event => note("error", ["Unhandled Promise Rejection: " + text(event.reason)]));
  document.addEventListener("r3d-console", () => {
    document.dispatchEvent(new CustomEvent("r3d-console-lines", { detail: JSON.stringify(lines) }));
  });
})();
