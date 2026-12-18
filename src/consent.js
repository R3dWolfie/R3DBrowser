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
const ask = message => webkit.messageHandlers.consent.postMessage(JSON.stringify({ ...message, main }));
const showing = element => element.checkVisibility({ visibilityProperty: true });

// What stays put and has the words, showing or not yet; and what was added since the last look.
let candidates = new Set(), added = [];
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
  const roots = added.splice(0);
  if (main) roots.forEach(root => root?.isConnected && read(root));
  const found = [...candidates].some(showing) || [...document.querySelectorAll(known)].some(showing);
  if (found) load();
  else if (++passes >= PASSES) stop();
}

const changes = new MutationObserver(records => {
  for (const record of records) {
    for (const node of record.addedNodes) added.push(node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement ?? document.body);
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
  added.push(document.documentElement);
  changes.observe(document, { subtree: true, childList: true, attributeFilter: ["class", "style", "hidden", "open"] });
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
