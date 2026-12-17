// Function body in WebKit's agent world. Only DOM identity survives between snapshots.
const { name, args: a, seed } = JSON.parse(request);
const state = globalThis[Symbol.for("r3d.refs")] ??= {
  refs: new Map(), ids: new WeakMap(), next: seed * 1000000
};
function ref(el) {
  if (!state.ids.has(el)) state.ids.set(el, "e" + state.next++);
  const id = state.ids.get(el);
  state.refs.set(id, new WeakRef(el));
  return id;
}
function attached(el) {
  while (el?.isConnected) {
    if (el.ownerDocument === document) return true;
    const frame = el.ownerDocument.defaultView?.frameElement;
    if (frame?.contentDocument !== el.ownerDocument) return false;
    el = frame;
  }
  return false;
}
function lookup(id) {
  const el = state.refs.get(id)?.deref();
  if (attached(el)) return el;
  throw Error("ref " + id + " is gone; take a new snapshot");
}
const clean = s => String(s || "").replace(/\s+/g, " ").trim();
const clip = s => s.length > 180 ? s.slice(0, 179) + "…" : s;
const password = el => el.localName === "input" && el.type === "password";
const interactive = new Set(["button", "link", "checkbox", "radio", "switch", "tab", "textbox",
  "searchbox", "spinbutton", "combobox", "listbox", "menuitem", "treeitem", "slider", "option"]);
function role(el) {
  const explicit = el.getAttribute("role")?.split(" ")[0];
  if (explicit) return explicit;
  if (el.isContentEditable && !el.parentElement?.isContentEditable) return "textbox";
  const tag = el.localName;
  if (/^h[1-6]$/.test(tag)) return "heading";
  if (tag === "input") return ({
    checkbox:"checkbox", radio:"radio", submit:"button", reset:"button", button:"button",
    range:"slider", number:"spinbutton", search:"searchbox", file:"button"
  })[el.type] || "textbox";
  if (tag === "a" && el.hasAttribute("href")) return "link";
  return ({button:"button", summary:"button", textarea:"textbox", select:"combobox",
    option:"option", nav:"navigation", main:"main", article:"article", form:"form", iframe:"frame",
    img:"img", dialog:"dialog", ul:"list", ol:"list", li:"listitem", table:"table", tr:"row",
    th:"columnheader", td:"cell", header:"banner", footer:"contentinfo"})[tag] || "";
}
function label(el, kind) {
  const ids = el.getAttribute("aria-labelledby")?.split(/\s+/);
  const labelled = ids?.map(id => el.getRootNode().getElementById(id)?.textContent).join(" ");
  const labels = el.labels && [...el.labels].map(l => l.innerText).join(" ");
  const fromText = interactive.has(kind) || kind === "heading";
  return clip(clean(labelled || el.getAttribute("aria-label") || labels || el.alt || el.title ||
    el.placeholder || (kind === "button" && !password(el) && el.value) ||
    (fromText && !["input","select","textarea"].includes(el.localName) && el.innerText) || ""));
}
function snapshot() {
  const offset = a.offset || 0;
  let line = 0, text = "", more = false;
  const add = (depth, row) => {
    if (line++ < offset) return;
    text += "  ".repeat(Math.min(12, depth)) + row + "\n";
    more = text.length >= 15000;
  };
  for (const [id, weak] of state.refs)
    if (!attached(weak.deref())) state.refs.delete(id);
  function walk(el, depth, named = false) {
    if (more || !el) return;
    if (el.nodeType === 3) {
      const value = clean(el.nodeValue);
      if (value && !named) add(depth, "text " + clip(value));
      return;
    }
    if (el.nodeType !== 1 || el.hidden || (el.localName === "input" && el.type === "hidden") || el.getAttribute("aria-hidden") === "true" ||
        ["script","style","noscript","template"].includes(el.localName)) return;
    const style = el.ownerDocument.defaultView.getComputedStyle(el);
    if (el.localName !== "option" && (style.display === "none" || style.visibility === "hidden")) return;
    const kind = clip(clean(role(el)));
    const active = interactive.has(kind) || el.tabIndex >= 0 || el.hasAttribute("onclick");
    if (kind || active) {
      const title = label(el, kind);
      let row = (kind || "control") + (title ? " " + JSON.stringify(title) : "");
      if (password(el)) row += " [password]";
      else if (["input", "textarea", "select", "option"].includes(el.localName) && el.value)
        row += " value=" + JSON.stringify(clip(el.value));
      if (el.matches(":disabled") || el.getAttribute("aria-disabled") === "true") row += " disabled";
      if (el.readOnly) row += " readonly";
      if (el.required) row += " required";
      if (kind === "heading") row += " level=" + (el.getAttribute("aria-level") || el.localName[1] || 2);
      if (el.matches(":focus")) row += " focused";
      if (["checkbox", "radio"].includes(el.type)) row += el.checked ? " checked" : " unchecked";
      if (el.selected === true) row += " selected";
      for (const flag of ["checked","expanded","pressed","selected","invalid","busy","required"]) {
        const value = el.getAttribute("aria-" + flag);
        if (value) row += " " + flag + "=" + clip(clean(value));
      }
      if (active && el.localName !== "option") row += " [" + ref(el) + "]";
      add(depth++, row);
      named = !!title && (interactive.has(kind) || kind === "heading");
    }
    if (el.localName === "iframe") return walk(el.contentDocument?.body, depth);
    if (["textarea","input"].includes(el.localName)) return;
    const nodes = el.localName === "slot" && el.assignedNodes().length ? el.assignedNodes() :
      (el.shadowRoot || el).childNodes;
    for (const child of nodes) {
      walk(child, depth, named);
      if (more) break;
    }
  }
  walk(document.body, 0);
  return text + (more ? "… call snapshot with offset " + line : "");
}

function aim(el) {
  if (el.matches(":disabled") || el.closest('[aria-disabled="true"],[inert]'))
    throw Error("Control disabled. Check the form or take a new snapshot.");
  let point, local;
  for (let target = el; target; target = target.ownerDocument.defaultView.frameElement) {
    target.scrollIntoView({block:"center", inline:"center", behavior:"instant"});
    const r = target.getBoundingClientRect();
    const win = target.ownerDocument.defaultView;
    const x = point ? r.left + target.clientLeft + point.clientX :
      (Math.max(0, r.left) + Math.min(win.innerWidth, r.right)) / 2;
    const y = point ? r.top + target.clientTop + point.clientY :
      (Math.max(0, r.top) + Math.min(win.innerHeight, r.bottom)) / 2;
    point = {clientX:x, clientY:y};
    let hit = target.ownerDocument.elementFromPoint(x, y);
    while (hit?.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    while (hit && hit !== target) hit = hit.parentElement || hit.getRootNode().host;
    if (!hit || !r.width || !r.height) throw Error("Element covered or hidden. Dismiss the overlay or scroll and retry.");
    local ??= point;
  }
  return local;
}
function pointer(el, click) {
  const pos = aim(el);
  const send = (type, buttons = 0) => {
    const EventClass = type.startsWith("pointer") ? PointerEvent : MouseEvent;
    return el.dispatchEvent(new EventClass(type, {...pos, buttons, pointerId:1, pointerType:"mouse",
      isPrimary:true, bubbles:!type.endsWith("enter"), cancelable:true, composed:true, view:el.ownerDocument.defaultView}));
  };
  for (const type of ["pointerover","pointerenter","mouseover","mouseenter","pointermove","mousemove"]) send(type);
  if (click) {
    aim(el);
    const down = send("pointerdown", 1);
    if (down && send("mousedown", 1)) el.focus({preventScroll:true});
    send("pointerup");
    if (down) send("mouseup");
    if (attached(el)) send("click");
  }
}
function input(el, value, data) {
  const options = {bubbles:true,composed:true,inputType:"insertText",data};
  if (!el.dispatchEvent(new InputEvent("beforeinput", {...options,cancelable:true}))) return;
  if (el.isContentEditable) el.textContent = value;
  else {
    const win = el.ownerDocument.defaultView;
    const proto = el.localName === "textarea" ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
  }
  el.dispatchEvent(new InputEvent("input", options));
}
function key(el, k, action) {
  const send = type => el.dispatchEvent(new KeyboardEvent(type, {key:k,code:/^[a-z]$/i.test(k) ?
    "Key" + k.toUpperCase() : k, bubbles:true,composed:true,cancelable:true}));
  if (send("keydown") && (!(k.length === 1 || k === "Enter") || send("keypress"))) {
    if (action) action();
    else if (k === "Enter" && el.localName === "textarea") input(el, el.value + "\n", "\n");
    else if (k === "Enter" && ["button","link"].includes(role(el))) pointer(el, true);
    else if (k === "Enter" && el.form) el.form.requestSubmit();
    else if (k === "Tab") {
      const nodes = [...el.getRootNode().querySelectorAll("input,button,select,textarea,a[href],[tabindex]")]
        .filter(e => e.tabIndex >= 0 && !e.disabled && e.getClientRects().length);
      nodes[(nodes.indexOf(el)+1)%nodes.length]?.focus();
    } else if (["textbox","searchbox"].includes(role(el)) && !el.readOnly && (k.length === 1 || k === "Backspace")) {
      const value = el.isContentEditable ? el.textContent : el.value;
      input(el, k === "Backspace" ? value.slice(0,-1) : value+k, k);
    }
  }
  send("keyup");
}
function wait() {
  return new Promise((resolve,reject) => {
    const observer = new MutationObserver(check);
    const timer = setTimeout(() => {
      observer.disconnect();
      reject(Error("Condition timed out. Take a new snapshot."));
    }, a.timeout_ms ?? 10000);
    function check() {
      let done = a.gone !== undefined && !attached(state.refs.get(a.gone)?.deref());
      function watch(root) {
        if (!root || done) return;
        observer.observe(root, {subtree:true,childList:true,characterData:true,attributes:true});
        if (a.text !== undefined && (root.body?.innerText ?? root.textContent ?? "").includes(a.text)) done = true;
        for (const child of root.querySelectorAll("*")) {
          if (child.shadowRoot) watch(child.shadowRoot);
          if (child.contentDocument) watch(child.contentDocument);
        }
      }
      watch(document);
      if (done) { observer.disconnect(); clearTimeout(timer); resolve("Condition met"); }
    }
    check();
  });
}
async function run() {
  if (!["http:","https:"].includes(location.protocol)) throw Error("Navigate to a web page first.");
  if (name === "snapshot") return snapshot();
  if (name === "read_text") {
    const text = (document.querySelector("main,article,[role=main]") || document.body).innerText;
    const start = a.offset || 0, end = start + 16000;
    return text.slice(start,end) + (text.length > end ? "\n… call read_text with offset " + end : "");
  }
  if (name === "console_messages") return a.lines;
  if (name === "evaluate") return await (0,eval)(a.expression);
  if (name === "wait_for") return await wait();
  let el = a.ref !== undefined ? lookup(a.ref) : document.activeElement;
  if (name === "scroll") {
    (a.ref ? el : window).scrollBy({left:a.x || 0,top:a.y ?? innerHeight,behavior:"instant"});
  } else if (name === "click" || name === "hover") pointer(el, name === "click");
  else {
    if (a.ref) {aim(el); el.focus({preventScroll:true}); aim(el);}
    else while (el.shadowRoot?.activeElement || el.contentDocument?.activeElement)
      el = el.shadowRoot?.activeElement || el.contentDocument.activeElement;
    if (name === "press_key") key(el, a.key);
    if (name === "type") {
      if (el.readOnly || (!el.isContentEditable && !["input","textarea"].includes(el.localName)) ||
          ["checkbox","radio","file","button","submit"].includes(el.type)) throw Error("Choose an editable textbox.");
      let value = "";
      if (a.text.length > 512 || !a.text.length) input(el,a.text,a.text);
      else for (const ch of a.text) key(el,ch,() => input(el,value += ch,ch));
      el.dispatchEvent(new Event("change",{bubbles:true}));
      if (a.submit) key(el,"Enter");
    }
    if (name === "select_option") {
      const option = [...(el.options || [])].find(o => o.value === a.value || o.label === a.value);
      if (!option || option.disabled) throw Error("Choose an enabled option from a new snapshot.");
      el.selectedIndex = option.index;
      for (const type of ["input","change"]) el.dispatchEvent(new Event(type,{bubbles:true,composed:true}));
    }
  }
  return "Done";
}
// Also withhold values echoed by a label, exception, console line or expression.
// Saved logins never enter this view. This check is additional defense for DOM data.
function secrets(root, values) {
  for (const el of root.querySelectorAll("*")) {
    if (password(el) && el.value) values.add(el.value);
    if (el.shadowRoot) secrets(el.shadowRoot, values);
    if (el.localName === "iframe" && el.contentDocument) secrets(el.contentDocument, values);
  }
}
const values = new Set();
if (name === "evaluate") secrets(document, values);
let response;
try {
  response = {value:(await run()) ?? null};
  if (["evaluate","snapshot","read_text","console_messages"].includes(name)) secrets(document, values);
} catch (e) {
  response = {error:String(e).slice(0,1000)};
}
try {
  const result = JSON.stringify(response, (_, value) => {
    if (typeof value === "string") {
      for (const secret of values) {
        if (value === secret || (secret.length >= 4 && value.includes(secret)))
          value = value.replaceAll(secret, "[redacted]");
      }
    }
    return value;
  });
  return result.length <= 200000 ? result : JSON.stringify({error:"Result too large. Request a smaller slice."});
} catch {
  return JSON.stringify({error:"Return a JSON-serializable value."});
}
