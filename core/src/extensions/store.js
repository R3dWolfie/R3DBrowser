// Runs on the pages of the two extension stores, in a world of its own that pages cannot reach.
// It shows the button and passes on the click. What gets installed is read from the tab's address
// by the browser, which asks the user first.
(() => {
    let shown = "", state = null, host = null;

    const ask = async (what) => {
        const answer = await webkit.messageHandlers.r3dstore.postMessage(what);
        if (typeof answer !== "string") return answer;
        // On Windows an answer is a text, as in the shim.
        const {value, error} = JSON.parse(answer);
        if (error !== undefined) throw Error(error);
        return value;
    };
    const el = (tag, text, style) => {
        const e = document.createElement(tag);
        e.textContent = text;
        Object.assign(e.style, style);
        return e;
    };
    const hide = (e) => e?.style.setProperty("display", "none", "important");

    // Where the store has its own button, which has to go, and what ours should look like.
    function place() {
        const mozilla = document.querySelector(".Addon-extension .InstallButtonWrapper");
        if (mozilla) {
            document.querySelectorAll(".Addon-extension .QRCard").forEach(hide);
            const theirs = mozilla.querySelector(".Button");
            return {theirs: mozilla, look: theirs?.className || "Button Button--action Button--puffy", style: {width: "100%", minWidth: "17em", whiteSpace: "nowrap"}};
        }
        if (!/^\/detail\//.test(location.pathname)) return null;
        // Class names here change with every release of the store. Its "Add to Chrome" is the only
        // button near the title that is switched off.
        let box = document.querySelector("main h1, h1");
        while (box && !box.querySelector("button[disabled], button[data-r3d]")) box = box.parentElement;
        const theirs = box?.querySelector("button[disabled], button[data-r3d]");
        if (!theirs) return null;
        theirs.dataset.r3d = "";
        return {theirs, look: "", style: {
            font: "500 14px/20px 'Google Sans', Roboto, sans-serif", color: "#fff", background: "#0b57d0",
            border: "0", borderRadius: "100px", padding: "10px 24px", cursor: "pointer", whiteSpace: "nowrap",
        }};
    }

    async function act(what) {
        if (state?.busy) return;
        const path = shown;
        state = {...state, busy: what};
        draw();
        const answer = await ask(what).catch(() => ask("state"));
        if (path === shown) {
            state = answer;
            draw();
        }
    }

    function draw() {
        const at = state && place();
        if (!at) return host?.remove();
        hide(at.theirs);
        const look = JSON.stringify(state);
        if (host?.isConnected && host.previousElementSibling === at.theirs && host.dataset.look === look) return;
        host?.remove();
        host = el("div", "", {display: "grid", gap: "8px", justifyItems: "center"});
        host.dataset.look = look;
        const text = state.busy === "add" ? "Adding…" : state.installed ? "Added to R3DBrowser" : "Add to R3DBrowser";
        const main = el("button", text, at.style);
        main.className = at.look;
        main.type = "button";
        main.disabled = Boolean(state.busy || state.installed);
        if (main.disabled) Object.assign(main.style, {opacity: "0.6", cursor: "default"});
        // Only the user's own click counts, not one a page or an extension makes up.
        main.addEventListener("click", (e) => e.isTrusted && act("add"));
        host.append(main);
        if (state.installed) {
            const remove = el("button", "Remove", {
                font: "inherit", fontSize: "13px", color: "inherit", background: "none", border: "0",
                textDecoration: "underline", cursor: "pointer", opacity: "0.8",
            });
            remove.type = "button";
            remove.addEventListener("click", (e) => e.isTrusted && act("remove"));
            host.append(remove);
        }
        at.theirs.after(host);
    }

    async function refresh(tries = 5) {
        const path = location.pathname;
        if (state?.busy) return;
        const answer = await ask("state").catch(() => null);
        if (path !== shown || state?.busy) return;
        // The browser may not have noticed yet that this page has arrived.
        if (!answer && place() && tries > 0) setTimeout(refresh, 300, tries - 1);
        state = answer;
        draw();
    }

    // Both stores change pages without loading a new one.
    let timer = 0;
    function changed() {
        timer = 0;
        if (location.pathname !== shown) {
            shown = location.pathname;
            state = null;
            refresh();
        }
        document.querySelectorAll(".GetFirefoxBanner").forEach(hide); // "You'll need to download Firefox."
        draw();
    }
    new MutationObserver(() => timer ||= setTimeout(changed, 30)).observe(document, {childList: true, subtree: true});
    // It may have been removed in the settings meanwhile.
    addEventListener("focus", () => refresh());
    changed();
})();
