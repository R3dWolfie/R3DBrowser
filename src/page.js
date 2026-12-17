// Runs in an isolated world in the top frame of every page: pages cannot see or call it.
(() => {
  const post = (message) => webkit.messageHandlers.r3dbrowser.postMessage(JSON.stringify(message));
  const isPassword = (e) => e instanceof HTMLInputElement && e.type === "password";
  let login = null;

  if (document.querySelector("input[type=password]")) post({ type: "login-form" });
  document.addEventListener("focusin", (e) => {
    if (isPassword(e.target) || e.target.autocomplete?.includes("username")) post({ type: "login-form" });
  });

  // A tab holding something the user typed is never put to sleep.
  let edited = false;
  document.addEventListener("input", (e) => {
    if (e.isTrusted && !edited) post({ type: "edited" });
    edited ||= e.isTrusted;
  }, true);

  document.addEventListener("change", (e) => {
    if (!e.isTrusted || !isPassword(e.target) || !e.target.value) return;
    const inputs = [...(e.target.form ?? document).querySelectorAll("input")];
    const username = inputs
      .slice(0, inputs.indexOf(e.target))
      .findLast((i) => ["text", "email", "tel"].includes(i.type) && i.value);
    login = { type: "save-login", url: location.href, username: username?.value ?? "", password: e.target.value };
  }, true);
  const offer = () => {
    if (login) post(login);
    login = null;
  };
  document.addEventListener("submit", offer, true);
  addEventListener("pagehide", offer);
})();
