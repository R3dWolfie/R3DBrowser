// Watches a frame for a cookie pop-up, in a script world of its own, and starts autoconsent
// (src/autoconsent) when one shows. Running, autoconsent takes a page 10 MB and more with its
// rules, and most pages show no pop-up. src/consent.rs puts KNOWN, FRAMES and autoconsent as a
// function before this, and has the rules.
//
// A pop-up is one of two things:
// - an element that a platform's pop-up is KNOWN by, as a selector;
// - in a top frame, something that stays put over the page, as pop-ups do, and speaks of cookies
//   or consent.
const main = window.top === window;
const WORDS = /cookie|consent|gdpr|dsgvo|rgpd|einwillig|zustimm|toestemming|samtyk|suostum|zgod|souhlas|súhlas|kakor|evästeet|クッキー|쿠키|同意|куки/i;
// A page that keeps changing is watched for ten seconds, as autoconsent would.
const PASSES = 20, APART = 500;
// Being told of each change costs a page that makes many: one that builds a long list over and
// over took a third longer for it. So a page is followed change by change only while it makes
// fewer than this many between two looks. A page that makes more, as most do while they arrive,
// is read whole at each look instead, and what it does in between costs it nothing.
const MANY = 100;
const ask = message => webkit.messageHandlers.consent.postMessage(JSON.stringify({ ...message, main }));
const showing = element => element.checkVisibility({ visibilityProperty: true });

// What stays put and has the words, showing or not yet; and what was added since the last look.
let candidates = new Set(), added = [];
// Whether the page is read whole, as a new page is, how many changes it has told of since the
// last look, and how many elements it had then. A page that made too many once is read whole
// from then on: it would pay for every change of its next burst again.
let whole = true, changed = 0, elements = -1, busy = false;
let passes = 0, last = 0, timer = 0, known = KNOWN.join(",");

// Notes the texts under `root` that have the words and are inside something that stays put.
function read(root) {
  const texts = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  // Many texts share their ancestors: each is asked for its style once.
  const plain = new Set();
  for (let text; (text = texts.nextNode());) {
    if (!WORDS.test(text.data) || /^(script|style|noscript|template)$/.test(text.parentElement?.localName)) continue;
    for (let element = text.parentElement; element && !plain.has(element); element = element.parentElement) {
      const position = getComputedStyle(element).position;
      if (position === "fixed" || position === "sticky" || element.matches("dialog, [role=dialog], [role=alertdialog]")) {
        candidates.add(element);
        break;
      }
      plain.add(element);
    }
  }
}

function look() {
  timer = 0;
  last = Date.now();
  // Only a top frame's pop-up is known by what it says.
  const roots = whole ? [document.documentElement] : added.splice(0);
  if (main) roots.forEach(root => root?.isConnected && read(root));
  changed = 0;
  const found = [...candidates].some(showing) || [...document.querySelectorAll(known)].some(showing);
  if (found) return load();
  if (++passes >= PASSES) return stop();
  if (!whole) return;
  // A page with about as many elements as at the last look has come to rest, as far as can be
  // told for free: from here on it says when it changes. Until then the next look is in a moment.
  const count = document.getElementsByTagName("*").length;
  if (elements >= 0 && Math.abs(count - elements) < MANY && !busy) {
    whole = false;
    changes.observe(document, { subtree: true, childList: true, attributeFilter: ["class", "style", "hidden", "open"] });
  } else {
    elements = count;
    timer = setTimeout(look, APART);
  }
}

const changes = new MutationObserver(records => {
  changed += records.length;
  if (changed > MANY) {
    changes.disconnect();
    whole = busy = true;
    elements = -1;
    added = [];
  } else if (main) {
    for (const record of records) {
      for (const node of record.addedNodes) added.push(node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement ?? document.body);
    }
  }
  timer ||= setTimeout(look, Math.max(0, APART - (Date.now() - last)));
});

function stop() {
  changes.disconnect();
  clearTimeout(timer);
  candidates = added = null;
}

// Runs a line of autoconsent's code in the page's world, where a consent platform's functions
// are, and says whether it came out true. A script element does that without the page being
// told that the user clicked, which code sent in by the browser would do. A page that lets only
// scripts with its password run has given it to its own; one that lets no script in its text
// run gets no answer here, and the rules that ask do not work on it.
function inPage(code) {
  const script = document.createElement("script");
  script.nonce = document.querySelector("script[nonce]")?.nonce ?? "";
  script.textContent = `try { document.currentScript.dataset.result = !!${code} } catch {}`;
  document.documentElement.append(script);
  script.remove();
  return script.dataset.result === "true";
}

// Starts autoconsent, which asks for what it is to do and for its code to be run in the page's
// world. Of all else it tells, nothing is needed.
async function load() {
  stop();
  let { config, rules } = JSON.parse(await ask({ url: location.href }));
  // The answer alone does not make this go on: the next script to end in the page does, and that
  // can be one the browser sent in, which counts as a click of the user. Autoconsent started there
  // would press its buttons as the user. A message, unlike a timer, does not pass the click on.
  await new Promise(go => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => { port1.close(); go(); };
    port2.postMessage(null);
  });
  // Without an answer the user wants no pop-ups rejected on this site.
  if (!rules) return;
  window.autoconsentSendMessage = async message => {
    // Autoconsent starts to wait for an answer only after this returns.
    await null;
    if (message.type === "init") {
      window.autoconsentReceiveMessage({ type: "initResp", config, rules: { autoconsent: [], compact: rules } });
      rules = null;
    } else if (message.type === "eval") {
      window.autoconsentReceiveMessage({ type: "evalResp", id: message.id, result: inPage(message.code) });
    }
  };
  autoconsent();
}

function start() {
  try {
    document.querySelector(known);
  } catch {
    // A selector this WebKit does not know: the others still count.
    const valid = selector => { try { return !!document.querySelector(selector + ",html"); } catch { return false; } };
    known = KNOWN.filter(valid).join(",");
  }
  // After the page's next picture: before its first, a look takes ten times as long, as nothing
  // has a style yet. A tab that draws none has the timer.
  timer = setTimeout(look, APART);
  requestAnimationFrame(() => {
    if (timer) {
      clearTimeout(timer);
      timer = setTimeout(look);
    }
  });
}

if (!main && new RegExp(FRAMES).test(location.href)) load();
else if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start, { once: true });
else start();
