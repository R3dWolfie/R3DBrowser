// Runs in an isolated world in the top frame of every page: pages cannot see or call it.
(() => {
  const post = (message) => webkit.messageHandlers.r3dbrowser.postMessage(JSON.stringify(message));

  // ---- What a field is for ----

  const NOT_TYPED_IN = ["hidden", "checkbox", "radio", "submit", "button", "reset", "image", "file", "range", "color", "search"];
  // The words of an `autocomplete` attribute that browsers fill in.
  const PARTS = new Set([
    "cc-name", "cc-given-name", "cc-family-name", "cc-number", "cc-exp", "cc-exp-month", "cc-exp-year", "cc-csc",
    "name", "given-name", "family-name", "organization", "street-address", "address-line1", "address-line2",
    "address-line3", "address-level1", "address-level2", "postal-code", "country", "country-name", "tel", "tel-national", "email",
  ]);
  // For fields without one: looked for in the field's name, id, label and placeholder. In this order.
  const PATTERNS = [
    ["cc-csc", /\bcv[vc]2?\b|card.?cv|csc\b|security.?code|card.?verif|prüf/],
    ["cc-exp", /\bmm\W{0,3}(yy|jj|aa)/],
    ["cc-exp-month", /(exp|card|cc|valid).{0,24}(month|\bmm\b)/],
    ["cc-exp-year", /(exp|card|cc|valid).{0,24}(year|\byy(yy)?\b)/],
    ["cc-exp", /\bexp(iry|iration|ires|\b)|(card|cc).?exp|valid.?(thru|until|to\b)/],
    ["cc-name", /name.{0,6} on .{0,6}card|card.?(holder|owner)|\bcc.?name|card.?name/],
    ["cc-number", /\b(cc|card|credit.?card|debit.?card).?(number|num|no)\b|card.?number|\bcc.?num/],
    ["email", /e-?mail/],
    ["tel", /phone|mobile|\btel\b/],
    ["given-name", /(first|given).?name|\bfname\b/],
    ["family-name", /(last|family).?name|surname|\blname\b/],
    ["organization", /company|organi[sz]ation|business.?name/],
    ["address-line3", /addr.{0,12}(3|three)/],
    ["address-line2", /addr.{0,12}(2|two)|apartment|\bapt\b|\bsuite\b/],
    ["address-line1", /addr.{0,12}(1|one)|street|\baddress\b/],
    ["postal-code", /post.?(al)?.?code|\bzip|eircode/],
    ["address-level2", /\b(city|town|suburb|locality)\b/],
    ["address-level1", /\b(state|province|region|county)\b/],
    ["country", /\bcountry\b/],
    ["name", /full.?name|your.?name|\bname\b/],
  ];
  const NOT_A_CARD = /gift|loyalty|library|member|reward|identity/;

  const tokens = (e) => (e.getAttribute("autocomplete") ?? "").toLowerCase().split(/\s+/);
  // "cardNumber" and "card_number" both become "card number".
  const words = (e) =>
    [e.name, e.id, e.placeholder, e.getAttribute("aria-label"), ...[...(e.labels ?? [])].map((l) => l.textContent.slice(0, 60))]
      .filter((text) => typeof text === "string")
      .map((text) => text.replace(/([a-z])([A-Z])/g, "$1 $2").replace(/[_\-.[\]]+/g, " ").toLowerCase())
      .join(" | ");
  const isCode = (e) => tokens(e).some((t) => t === "one-time-code" || t === "cc-csc") || /\botp\b|one.?time/.test(words(e)) || PATTERNS[0][1].test(words(e));
  const isPassword = (e) => e instanceof HTMLInputElement && e.type === "password" && !isCode(e);
  const isText = (e) => e instanceof HTMLInputElement && ["text", "email", "tel"].includes(e.type);

  const part = (e) => {
    const said = tokens(e).findLast((t) => PARTS.has(t));
    if (said) return { name: said, sure: true };
    const text = words(e);
    const found = PATTERNS.find(([, pattern]) => pattern.test(text))?.[0];
    if (found === "cc-number" && NOT_A_CARD.test(text)) return null;
    return found ? { name: found, sure: false } : null;
  };

  // The user can see and change it. Nothing is ever filled in anywhere else, or a page could
  // collect more than it shows.
  const fillable = (e) => {
    if (!e.isConnected || e.disabled || e.readOnly) return false;
    if (!e.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const box = e.getBoundingClientRect();
    if (box.width < 8 || box.height < 8 || box.right + scrollX <= 0 || box.bottom + scrollY <= 0) return false;
    for (let up = e.parentElement; up; up = up.parentElement) {
      const size = up.getBoundingClientRect();
      if ((size.width < 2 || size.height < 2) && getComputedStyle(up).overflow !== "visible") return false;
    }
    return true;
  };

  // The fields that belong together: those of the form or, without one, of the page.
  const context = (e) => e.form ?? e.getRootNode();
  const fields = (where) =>
    [...where.querySelectorAll("input, select, textarea")].filter((e) => !NOT_TYPED_IN.includes(e.type) && (where instanceof HTMLFormElement || !e.form));

  // ---- Logins ----

  const NEW = /\bnew\b|confirm|repeat|again|retype|re.?enter|verify/;
  const SIGN_UP = /sign.?up|regist|create.?account|join/;
  const isNew = (secret, secrets) => {
    const said = tokens(secret);
    if (said.includes("new-password")) return true;
    if (said.includes("current-password")) return false;
    if (NEW.test(words(secret))) return true;
    const form = secret.form;
    if (form && SIGN_UP.test([form.id, form.getAttribute("name"), form.getAttribute("action")].filter((t) => typeof t === "string").join(" ").toLowerCase())) return true;
    // Two are a new password and its repeat; with three, the first is the old one.
    const plain = secrets.filter((s) => !tokens(s).includes("current-password"));
    return secrets.length >= 2 && (plain.length < 3 || plain.indexOf(secret) > 0);
  };
  // The login form in `where`: the fields for the name, the password, and new passwords.
  const loginIn = (where) => {
    const inputs = fields(where).filter((e) => isText(e) || isPassword(e)).filter(fillable);
    const secrets = inputs.filter(isPassword);
    const fresh = secrets.filter((s) => isNew(s, secrets));
    const secret = secrets.find((s) => !fresh.includes(s));
    let user = null;
    if (secrets.length) {
      const before = inputs.slice(0, inputs.indexOf(secret ?? fresh[0])).filter(isText);
      user = before.findLast((e) => tokens(e).includes("username")) ?? before.at(-1) ?? null;
    } else {
      // The first step of a sign-in in two steps.
      const signIn = /log.?in|sign.?in|auth|account/i.test(location.hostname + location.pathname);
      user = inputs.find((e) => tokens(e).includes("username"))
        ?? (signIn ? inputs.find((e) => /\b(user ?(name|id)?|login( ?(name|id|fmt))?|identifier)\b/.test(words(e)) || e.type === "email") : null)
        ?? null;
    }
    return { user, secret, fresh };
  };

  // ---- Cards and addresses ----

  // The fields of a card or an address in `where`, by what they are for.
  const walletIn = (where, group) => {
    const found = new Map();
    let sure = false;
    for (const e of fields(where)) {
      const is = isPassword(e) ? null : part(e);
      if (!is || is.name === "cc-csc" || is.name.startsWith("cc-") !== (group === "card") || !fillable(e)) continue;
      sure ||= is.sure;
      if (!found.has(is.name)) found.set(is.name, e);
    }
    // Guesses alone must add up to something: one field called "name" is no address.
    const enough = group === "card" ? found.has("cc-number") : sure || found.size >= 3;
    return enough ? found : new Map();
  };

  const groupOf = (e) => {
    const where = context(e);
    if (isText(e) || isPassword(e)) {
      const { user, secret, fresh } = loginIn(where);
      if (e === secret || (e === user && !fresh.length)) return "login";
      if (fresh.includes(e)) return "new-password";
    }
    return ["card", "address"].find((group) => [...walletIn(where, group).values()].includes(e)) ?? null;
  };

  // ---- The list under a field ----

  // `fill.js` runs in this world too and uses these.
  const typed = new WeakSet(); // Fields holding something the user typed.
  const shared = { field: null, typed, context, fields, fillable, loginIn, walletIn, tokens, isPassword, login: false };
  globalThis.r3dforms = shared;

  let open = null; // Where the field was when the browser was told about it.
  let gesture = -Infinity; // When the user last clicked or pressed a key.
  let focused = null; // What had the focus before the last click.
  const place = (e) => {
    const { left, top, width, height } = e.getBoundingClientRect();
    const view = visualViewport;
    return { left: left - view.offsetLeft, top: top - view.offsetTop, width, height, view: innerWidth, scale: view.scale };
  };
  const tell = (e, group) => {
    shared.field = e;
    open = place(e);
    const value = isPassword(e) ? "" : e.value;
    post({ type: "field", group, value, secret: isPassword(e), empty: !e.value || !typed.has(e), most: e.maxLength, ...open });
  };
  const gone = (blur) => {
    if (open) post({ type: "field-gone", blur });
    open = null;
  };
  const opens = (e) => {
    if (!(e instanceof HTMLInputElement || e instanceof HTMLTextAreaElement) || !fillable(e)) return;
    const group = groupOf(e);
    if (group) tell(e, group);
  };
  const target = (event) => event.composedPath()[0];

  addEventListener("pointerdown", (e) => {
    if (e.isTrusted) [gesture, focused] = [performance.now(), document.activeElement];
  }, true);
  addEventListener("keydown", (e) => {
    if (!e.isTrusted) return;
    gesture = performance.now();
    // The browser takes this key for itself while its list is open.
    if (e.key === "ArrowDown" && !e.isComposing && target(e) instanceof HTMLInputElement) opens(target(e));
  }, true);
  addEventListener("click", (e) => {
    // Focusing by a click opens the list; so does clicking a field that had the focus already.
    if (e.isTrusted && target(e) === focused) opens(focused);
  }, true);
  document.addEventListener("focusin", (e) => {
    const field = target(e);
    if (!(field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement)) return;
    look(true);
    // Pages move the focus as they like. Only the user's own doing opens a list.
    if (e.isTrusted && performance.now() - gesture < 1000) opens(field);
  });
  addEventListener("blur", (e) => {
    if (target(e) === shared.field || e.target === window) gone(true);
  }, true);
  const moved = () => {
    if (!open) return;
    const now = place(shared.field);
    if (["left", "top", "width", "view", "scale"].some((k) => Math.abs(now[k] - open[k]) > 1)) gone(false);
  };
  addEventListener("scroll", moved, { capture: true, passive: true });
  addEventListener("resize", moved);

  // ---- Finding login forms ----

  const inputs = document.getElementsByTagName("input"); // Kept current by WebKit, and cheap to ask.
  const seen = new WeakSet(); // Fields the browser was told about.
  const looked = new WeakSet(); // Fields looked at, so that a busy page costs next to nothing.
  let name = ""; // Typed into the first step of a sign-in in two steps.
  let tries = 0;
  const look = (again) => {
    let waiting = false;
    const places = new Set();
    for (const e of inputs) {
      if (looked.has(e) && !again) continue;
      if (!looked.has(e)) tries = 0;
      looked.add(e);
      if (e.type === "password" || tokens(e).includes("username") || (isText(e) && /user|login|email|identifier/i.test(`${e.name} ${e.id} ${e.type}`))) places.add(context(e));
    }
    for (const where of places) {
      const { user, secret, fresh } = loginIn(where);
      const main = secret ?? (fresh.length ? null : user);
      if (main && !seen.has(main)) {
        seen.add(main);
        post({ type: "login-form", fill: true, name, user: Boolean(user) });
      } else if (!main && !fresh.length) {
        waiting = true;
      }
    }
    if (!shared.told && [...inputs].some(isPassword)) {
      shared.told = true;
      post({ type: "login-form" });
    }
    // A form may fade in or unfold. That changes no elements, so look again a few times.
    if (waiting && tries++ < 5) setTimeout(() => look(true), 800);
  };
  look(false);
  const watch = new MutationObserver(() => {
    // Not again until a moment has passed, however busy the page is.
    watch.disconnect();
    setTimeout(() => {
      look(false);
      if (open && !fillable(shared.field)) gone(false);
      watch.observe(document, { childList: true, subtree: true });
    }, 300);
  });
  watch.observe(document, { childList: true, subtree: true });

  // ---- What the user types ----

  // A tab holding something the user typed is never put to sleep.
  let edited = false;
  document.addEventListener("input", (e) => {
    if (!e.isTrusted) return;
    if (!edited) post({ type: "edited" });
    edited = true;
    const field = target(e);
    if (field.value) typed.add(field);
    else typed.delete(field);
    if (field === shared.field && field.isConnected) {
      open ??= place(field);
      const secret = isPassword(field);
      post({ type: "field-text", value: secret ? "" : field.value, empty: !field.value });
    }
  }, true);

  // "IE" for what a form calls the country: its code, or its name in English or the page's language.
  let codes = null;
  const countryCode = (input) => {
    if (/^[A-Za-z]{2}$/.test(input.value)) return input.value.toUpperCase();
    if (!codes) {
      codes = new Map();
      const letters = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"];
      for (const language of new Set(["en", document.documentElement.lang || "en"])) {
        try {
          const names = new Intl.DisplayNames([language], { type: "region", fallback: "none" });
          for (const code of letters.flatMap((a) => letters.map((b) => a + b))) {
            const called = names.of(code)?.toLowerCase();
            if (called && !codes.has(called)) codes.set(called, code);
          }
        } catch {} // The page names a language that does not exist.
      }
    }
    const text = input instanceof HTMLSelectElement ? input.selectedOptions[0]?.textContent ?? "" : input.value;
    return codes.get(text.trim().toLowerCase()) ?? "";
  };

  let wallet = null; // The field of a card or an address that the user changed last.
  const noteWallet = (field) => {
    const is = part(field)?.name;
    for (const group of ["card", "address"]) {
      const found = walletIn(context(field), group);
      if (!found.size || !(found.has(is) || (group === "card" && is === "cc-csc"))) continue;
      const values = {};
      for (const [name, input] of found) {
        const named = input instanceof HTMLSelectElement && name === "address-level1";
        values[name] = name.startsWith("country") ? countryCode(input) : named ? input.selectedOptions[0]?.textContent.trim() ?? "" : input.value;
      }
      wallet = field;
      post({ type: "wallet-typed", group, values });
    }
  };
  document.addEventListener("change", (e) => {
    const field = target(e);
    if (!e.isTrusted || !(field instanceof HTMLElement) || !("value" in field)) return;
    const where = context(field);
    const all = fields(where);
    // Told at once, while this document is certainly the one in the tab; the offer to save
    // comes when the form is sent.
    const secret = isPassword(field) ? field : shared.login ? all.findLast((i) => isPassword(i) && i.value) : null;
    if (secret?.value) {
      const username = all.slice(0, all.indexOf(secret)).findLast((i) => isText(i) && i.value);
      shared.login = true;
      post({ type: "login-typed", username: username?.value ?? name, password: secret.value });
    } else if (isText(field) && loginIn(where).user === field) {
      name = field.value;
    }
    noteWallet(field);
  }, true);
  const offer = () => {
    if (shared.login) post({ type: "login-sent" });
    if (wallet) post({ type: "wallet-sent" });
    [shared.login, wallet] = [false, null];
  };
  document.addEventListener("submit", () => {
    if (wallet?.isConnected) noteWallet(wallet); // With what changed since.
    offer();
  }, true);
  addEventListener("pagehide", () => {
    gone(false);
    offer();
  });
})();
