// Everything here only adds to the page: without it, every command and link still works.
"use strict";
document.documentElement.classList.add("js");

// The visitor's system: its section comes first, and the opening says what applies to it.
const ua = navigator.userAgent;
const platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
const touchMac = /Mac/.test(platform) && navigator.maxTouchPoints > 1; // iPadOS calls itself a Mac.
const system =
  /Android|iPhone|iPad|iPod/.test(ua) || touchMac ? "phone"
  : /Win/.test(platform) ? "windows"
  : /Mac/.test(platform) ? "mac"
  : /Linux|X11|CrOS/.test(platform + " " + ua) ? "linux"
  : "";
const arm = /aarch64|arm/i.test(platform + " " + ua);

const notes = {
  windows: "You are on Windows. There is a preview for it, which updates itself. Pages are not kept apart by a sandbox there yet, as they are on Linux.",
  mac: "You are on a Mac. R3DBrowser is for Linux, and there is no Mac version yet.",
  phone: "R3DBrowser is a desktop browser for Linux. Open this page on your computer to install it.",
};
const note = notes[system] || (system === "linux" && arm
  ? "This looks like an ARM computer. Only x86-64 builds are published, so build it from source for now."
  : "");
if (note) {
  const element = document.getElementById("for-you");
  element.textContent = note + " ";
  const more = document.createElement("a");
  more.href = system === "windows" || system === "mac" ? "#" + system : "#linux";
  more.textContent = { windows: "Get the Windows preview", mac: "About a Mac version" }[system] || "Installing on Linux";
  element.append(more);
  element.hidden = false;
}
const yours = document.getElementById(system === "phone" ? "" : system);
if (yours) {
  yours.classList.add("yours");
  yours.parentElement.prepend(yours);
}

// Copy buttons. The commands can also be selected with one click.
for (const button of document.querySelectorAll("button.copy")) {
  const command = document.getElementById(button.dataset.copy);
  button.hidden = false;
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(command.textContent);
      button.textContent = "Copied";
    } catch {
      getSelection().selectAllChildren(command);
      button.textContent = "Press Ctrl+C";
    }
    clearTimeout(button.reset);
    button.reset = setTimeout(() => (button.textContent = "Copy"), 2500);
  });
}

// The latest version, from GitHub. If that fails the page keeps its plain link.
fetch("https://api.github.com/repos/R3dWolfie/R3DBrowser/releases/latest", {
  headers: { Accept: "application/vnd.github+json" },
  signal: AbortSignal.timeout ? AbortSignal.timeout(8000) : undefined,
})
  .then((response) => (response.ok ? response.json() : Promise.reject(response.status)))
  .then((release) => {
    const version = /^v?(\d+\.\d+\.\d+)$/.exec(release.tag_name || "");
    const date = new Date(release.published_at);
    if (!version || isNaN(date)) return;
    const link = document.createElement("a");
    link.href = "https://github.com/R3dWolfie/R3DBrowser/releases/tag/" + release.tag_name;
    link.textContent = "version " + version[1];
    const day = date.toLocaleDateString("en-GB", { day: "numeric", month: "long", year: "numeric" });
    document.getElementById("version").replaceChildren(link, ", released " + day);
  })
  .catch(() => {});

// The bars grow to scale the first time they come into view.
const bars = document.querySelectorAll(".bars");
if ("IntersectionObserver" in window) {
  const watch = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (entry.isIntersecting) {
        entry.target.classList.add("seen");
        watch.unobserve(entry.target);
      }
    }
  }, { threshold: 0.4 });
  bars.forEach((figure) => watch.observe(figure));
} else {
  bars.forEach((figure) => figure.classList.add("seen"));
}
