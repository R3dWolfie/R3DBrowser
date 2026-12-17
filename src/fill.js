// Function body, called with `url`, `username` and `password`. Returns whether anything was filled.
if (location.origin !== new URL(url).origin) return false; // The page navigated in the meantime.
const set = (input, value) => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
};
const visible = (input) => input.checkVisibility() && !input.disabled && !input.readOnly;
const secret = [...document.querySelectorAll("input[type=password]")].find(visible);
const inputs = [...(secret?.form ?? document).querySelectorAll("input")].filter(visible);
const user = secret
  ? inputs.slice(0, inputs.indexOf(secret)).findLast((i) => ["text", "email", "tel"].includes(i.type))
  : inputs.find((i) => i.autocomplete.includes("username") || i.type === "email");
if (user && username) set(user, username);
if (secret) set(secret, password);
return Boolean(user || secret);
