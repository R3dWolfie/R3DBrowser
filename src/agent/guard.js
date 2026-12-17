// Do not forward real keystrokes or pastes into password fields in a controlled view.
for (const type of ["keydown", "keypress", "keyup", "paste", "drop", "beforeinput"]) {
  addEventListener(type, event => {
    const target = event.composedPath()[0];
    if (!event.isTrusted || !(target instanceof HTMLInputElement) || target.type !== "password") return;
    if (event.key === "Tab" || event.key === "Escape") return;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, true);
}
