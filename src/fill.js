// Function body, called with `url`, `what` and `data` (JSON) in the world of page.js, which knows
// what each field is for. Returns a JSON object if anything was filled, else "".
if (location.origin !== new URL(url).origin) return ""; // The page navigated in the meantime.
const forms = globalThis.r3dforms;
if (!forms) return "";
const value = JSON.parse(data);
const field = forms.field?.isConnected && forms.fillable(forms.field) ? forms.field : null;

const set = (input, text) => {
  const kind = [HTMLInputElement, HTMLSelectElement, HTMLTextAreaElement].find((k) => input instanceof k);
  Object.getOwnPropertyDescriptor(kind.prototype, "value").set.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
};

if (what === "login" || what === "login-auto") {
  const auto = what === "login-auto";
  const places = new Set(field && !auto ? [forms.context(field)] : []);
  document.querySelectorAll("input").forEach((input) => places.add(forms.context(input)));
  for (const where of places) {
    const { user, secret, fresh } = forms.loginIn(where);
    if (auto && (user || secret)) {
      const other = (input, text) => input && (forms.typed.has(input) || (input.value && input.value !== text));
      if (other(user, value.username) || other(secret, value.password)) return "";
      // Without encryption anyone on the way could read it.
      const form = (secret ?? user).form;
      const to = form && Element.prototype.getAttribute.call(form, "action");
      if (location.protocol === "https:" && to && new URL(to, location).protocol === "http:") return "";
    }
    if (!secret && fresh.length) continue; // A form for a new account.
    if (user && value.username) set(user, value.username);
    if (secret) set(secret, value.password);
    if (user || secret) return "{}";
  }
  return "";
}

if (!field) return "";
const where = forms.context(field);

if (what === "new-password") {
  const { user, fresh } = forms.loginIn(where);
  if (!fresh.includes(field)) return "";
  fresh.forEach((input) => set(input, value.password));
  forms.login = true; // Sending the form now brings the offer to save it.
  return JSON.stringify({ username: user?.value ?? "" });
}

// A card or an address: what the user typed stays, but for the field the list was opened on.
const found = forms.walletIn(where, what);
if (![...found.values()].includes(field)) return "";
const plain = (text) => text.normalize("NFKD").replace(/[^\p{L}\p{N}]/gu, "").toLowerCase();
const choose = (select, wanted) => {
  const options = [...select.options].filter((o) => !o.disabled);
  for (const want of wanted.filter(Boolean).map(plain)) {
    const option = options.find((o) => plain(o.value) === want) ?? options.find((o) => plain(o.textContent) === want);
    if (option) return option.value;
  }
  return null;
};
const country = (language) => {
  try {
    return new Intl.DisplayNames([language], { type: "region" }).of(value.country);
  } catch {
    return "";
  }
};
const two = (n) => String(n).padStart(2, "0");
const [given, family] = (() => {
  const all = (value.name ?? "").trim().split(/\s+/);
  return all.length > 1 ? [all.slice(0, -1).join(" "), all.at(-1)] : [all[0], ""];
})();

const expiry = (input) => {
  const year = String(value.year);
  if (input.type === "month") return `${year}-${two(value.month)}`;
  const shape = input.placeholder.match(/m{1,2}(\W*)((?:y|j|a){2,4})/i);
  const most = input.maxLength > 0 ? input.maxLength : 99;
  const long = shape ? shape[2].length === 4 : most === 7 || most === 6;
  const between = most === 4 || most === 6 ? "" : (shape?.[1] || "/");
  const text = two(value.month) + between + (long ? year : year.slice(2));
  return text.length <= most ? text : two(value.month) + "/" + year.slice(2);
};
const lines = (value.street ?? "").split("\n").filter(Boolean);
// Lines the form has no field for go on the last one it has.
const line = (n) => {
  const last = !found.has(`address-line${n + 1}`) && !(n === 1 && found.has("address-line3"));
  return last ? lines.slice(n - 1).join(", ") : (lines[n - 1] ?? "");
};

const texts = {
  "cc-name": () => value.name,
  "cc-given-name": () => given,
  "cc-family-name": () => family,
  "cc-number": () => value.number,
  "cc-exp": expiry,
  "cc-exp-month": () => two(value.month),
  "cc-exp-year": (input) => (input.maxLength === 2 || /^\W*yy\W*$/i.test(input.placeholder) ? String(value.year).slice(2) : String(value.year)),
  name: () => value.name,
  "given-name": () => given,
  "family-name": () => family,
  organization: () => value.organization,
  "street-address": (input) => lines.join(input instanceof HTMLTextAreaElement ? "\n" : ", "),
  "address-line1": () => line(1),
  "address-line2": () => line(2),
  "address-line3": () => line(3),
  "address-level2": () => value.city,
  "address-level1": () => value.region,
  "postal-code": () => value.postcode,
  country: (input) => (input.maxLength === 2 ? value.country : country("en")),
  "country-name": () => country("en"),
  tel: () => value.phone,
  "tel-national": () => value.phone,
  email: () => value.email,
};
const year = String(value.year ?? "");
const month = String(value.month ?? "");
const named = (language) => new Intl.DateTimeFormat(language, { month: "long" }).format(new Date(2024, value.month - 1, 1));
const options = {
  "cc-exp-month": () => [two(month), month, `${two(month)} ${named("en")}`, named("en"), named("en").slice(0, 3), named(document.documentElement.lang || "en")],
  "cc-exp-year": () => [year, year.slice(2)],
  country: () => [value.country, country(document.documentElement.lang || "en"), country("en")],
  "country-name": () => [value.country, country(document.documentElement.lang || "en"), country("en")],
};

let any = false;
for (const [is, input] of found) {
  if (input !== field && forms.typed.has(input) && input.value) continue;
  const text = input instanceof HTMLSelectElement
    ? choose(input, options[is]?.() ?? [texts[is]?.(input)])
    : texts[is]?.(input);
  if (!text) continue;
  set(input, text);
  any = true;
}
return any ? "{}" : "";
