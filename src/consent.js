// Comes before autoconsent (src/autoconsent) in every frame, in a script world of their own, and
// gives it its way to the browser. Autoconsent tells of everything it does; only its two
// questions go on, and their answers come back as the reply. src/consent.rs answers them.
window.autoconsentSendMessage = async message => {
  // Autoconsent starts to wait for an answer only after this returns.
  await null;
  const main = window.top === window;
  if (message.type === "eval" && !main) {
    // The browser can run code in the page's world of the top frame only.
    return window.autoconsentReceiveMessage({ type: "evalResp", id: message.id, result: false });
  }
  if (message.type !== "init" && message.type !== "eval") return;
  const answer = JSON.parse(await webkit.messageHandlers.consent.postMessage(JSON.stringify({ ...message, main })));
  if (answer.rules) {
    // The rules for any site came with a top frame's page, in window.autoconsentRules. Those for
    // this address come now, and their texts each with its place in the list, which has no gaps.
    const compact = main ? JSON.parse(window.autoconsentRules) : { v: 1, s: [], r: [] };
    for (const [place, text] of answer.rules.s) compact.s[place] = text;
    compact.s = Array.from(compact.s, text => text ?? "");
    compact.r.push(...answer.rules.r);
    answer.rules = { autoconsent: [], compact };
  }
  return window.autoconsentReceiveMessage(answer);
};
