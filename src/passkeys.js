// Passkeys for pages, because WebKitGTK has no WebAuthn of its own. This runs in the page's own
// world at the start of every top document, so the page can see, call and change all of it.
// Nothing here is trusted or decides anything: it carries what the page asks to the browser,
// which checks it against the address the tab really shows. What every page pays for is the
// little before `rest`; the engine only reads the inside of `rest` when a page asks for a passkey.
(() => {
  if (!isSecureContext || "PublicKeyCredential" in window) return;
  const bytes = (text) => Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0)).buffer;
  const listed = (list) => list?.map((c) => ({ ...c, id: bytes(c.id) })) ?? [];
  const salts = (v) => v && { first: bytes(v.first), ...(v.second != null && { second: bytes(v.second) }) };
  const extensions = (all) => {
    const prf = all?.prf;
    if (!prf) return all;
    const each = prf.evalByCredential && Object.fromEntries(Object.entries(prf.evalByCredential).map(([id, v]) => [id, salts(v)]));
    return { ...all, prf: { ...prf, ...(prf.eval && { eval: salts(prf.eval) }), ...(each && { evalByCredential: each }) } };
  };
  const yes = () => Promise.resolve(true);

  class PublicKeyCredential {
    constructor() {
      throw new TypeError("Illegal constructor");
    }
    static isUserVerifyingPlatformAuthenticatorAvailable = yes;
    static isConditionalMediationAvailable = yes;
    static getClientCapabilities() {
      return Promise.resolve({
        conditionalCreate: false, conditionalGet: true, "extension:credProps": true, "extension:prf": true, hybridTransport: false,
        passkeyPlatformAuthenticator: true, relatedOrigins: false, signalAllAcceptedCredentials: false,
        signalCurrentUserDetails: false, signalUnknownCredential: false, userVerifyingPlatformAuthenticator: true,
      });
    }
    static parseCreationOptionsFromJSON(o) {
      return { ...o, challenge: bytes(o.challenge), user: { ...o.user, id: bytes(o.user.id) }, excludeCredentials: listed(o.excludeCredentials), extensions: extensions(o.extensions) };
    }
    static parseRequestOptionsFromJSON(o) {
      return { ...o, challenge: bytes(o.challenge), allowCredentials: listed(o.allowCredentials), extensions: extensions(o.extensions) };
    }
  }
  Object.defineProperty(window, "PublicKeyCredential", { value: PublicKeyCredential, writable: true, configurable: true });

  // Whatever else the engine can keep (it has nothing today) stays its own business.
  const engine = navigator.credentials;
  let passkeys = null;
  const ask = (kind) => async (options) => {
    if (options?.publicKey) return (passkeys ??= rest())[kind](options);
    if (engine) return engine.constructor.prototype[kind].call(engine, options);
    throw new DOMException("Only passkeys can be used here.", "NotSupportedError");
  };
  const ours = { create: ask("create"), get: ask("get") };
  if (engine) Object.assign(engine, ours);
  else {
    const all = { ...ours, store: ask("store"), preventSilentAccess: () => Promise.resolve() };
    Object.defineProperty(Navigator.prototype, "credentials", { get: () => all, enumerable: true, configurable: true });
  }

  // Turns the options of `navigator.credentials` into JSON for the browser, and the browser's
  // answer into the objects that the WebAuthn specification describes.
  function rest() {
    const b64 = (buffer) => btoa(String.fromCharCode(...new Uint8Array(buffer))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
    // An ArrayBuffer or a view of one, also from another frame, as text.
    const source = (value, what) => {
      if (ArrayBuffer.isView(value)) return b64(value.buffer.slice(value.byteOffset, value.byteOffset + value.byteLength));
      if (Object.prototype.toString.call(value) === "[object ArrayBuffer]") return b64(value);
      throw new TypeError(`${what} must be an ArrayBuffer or a view of one.`);
    };
    const named = (list, what) => [...(list ?? [])].map((c) => ({ type: c.type, id: source(c.id, what) }));
    const salted = (v, what) => ({ first: source(v.first, what), second: v.second == null ? undefined : source(v.second, what) });
    const wanted = (all) => {
      const prf = all?.prf;
      return {
        credProps: all?.credProps === true || undefined,
        prf: prf && {
          eval: prf.eval ? salted(prf.eval, "prf.eval") : undefined,
          evalByCredential: prf.evalByCredential && Object.fromEntries(Object.entries(prf.evalByCredential).map(([id, v]) => [id, salted(v, "prf.evalByCredential")])),
        },
      };
    };
    const need = (value, what) => {
      if (value == null) throw new TypeError(`${what} is required.`);
      return value;
    };
    const creation = (o) => ({
      rp: { id: need(o.rp, "rp").id, name: o.rp.name },
      user: { id: source(need(o.user, "user").id, "user.id"), name: o.user.name, displayName: o.user.displayName },
      challenge: source(o.challenge, "challenge"),
      pubKeyCredParams: [...need(o.pubKeyCredParams, "pubKeyCredParams")].map((p) => ({ type: p.type, alg: p.alg })),
      excludeCredentials: named(o.excludeCredentials, "excludeCredentials"),
      extensions: wanted(o.extensions),
    });
    const request = (o) => ({
      rpId: o.rpId,
      challenge: source(o.challenge, "challenge"),
      allowCredentials: named(o.allowCredentials, "allowCredentials"),
      extensions: wanted(o.extensions),
    });

    // ---- Asking the browser ----

    const waiting = new Map();
    let last = 0;
    const send = (message) => document.dispatchEvent(new CustomEvent("r3d-passkeys", { detail: JSON.stringify(message) }));
    const asked = (type, options, signal, conditional) =>
      new Promise((resolve, reject) => {
        signal?.throwIfAborted();
        const id = ++last;
        waiting.set(id, { resolve, reject });
        signal?.addEventListener("abort", () => {
          if (!waiting.delete(id)) return;
          send({ type: "abort", id });
          reject(signal.reason);
        }, { once: true });
        send({ type, id, options, conditional });
      });
    document.addEventListener("r3d-passkeys-reply", (e) => {
      const reply = JSON.parse(e.detail);
      const promise = waiting.get(reply.id);
      if (!promise || !waiting.delete(reply.id)) return;
      const { name, message } = reply.error ?? {};
      if (!reply.error) promise.resolve(reply.ok);
      else promise.reject(name === "TypeError" ? new TypeError(message) : new DOMException(message, name));
    });

    // ---- What a page gets back ----

    const made = new WeakMap(); // The answers behind the objects below.
    const of = (object) => made.get(object) ?? (() => { throw new TypeError("Illegal invocation"); })();
    const guard = Symbol();
    class AuthenticatorResponse {
      constructor(by, answer) {
        if (by !== guard) throw new TypeError("Illegal constructor");
        made.set(this, answer);
      }
      get clientDataJSON() { return bytes(of(this).clientDataJSON); }
    }
    class AuthenticatorAttestationResponse extends AuthenticatorResponse {
      get attestationObject() { return bytes(of(this).attestationObject); }
      getTransports() { return [...of(this).transports]; }
      getAuthenticatorData() { return bytes(of(this).authenticatorData); }
      getPublicKey() { return bytes(of(this).publicKey); }
      getPublicKeyAlgorithm() { return of(this).publicKeyAlgorithm; }
    }
    class AuthenticatorAssertionResponse extends AuthenticatorResponse {
      get authenticatorData() { return bytes(of(this).authenticatorData); }
      get signature() { return bytes(of(this).signature); }
      get userHandle() { return bytes(of(this).userHandle); }
    }
    for (const [name, value] of Object.entries({ AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse })) {
      if (!(name in window)) Object.defineProperty(window, name, { value, writable: true, configurable: true });
    }

    const results = (json) => {
      const out = structuredClone(json);
      const prf = out.prf?.results;
      if (prf) for (const key of Object.keys(prf)) prf[key] = bytes(prf[key]);
      return out;
    };
    const credential = (Response, answer) => {
      const response = new Response(guard, answer.response);
      const fixed = (value) => ({ value, enumerable: true });
      return Object.create(PublicKeyCredential.prototype, {
        id: fixed(answer.id),
        rawId: { get: () => bytes(answer.rawId), enumerable: true },
        type: fixed(answer.type),
        response: fixed(response),
        authenticatorAttachment: fixed(answer.authenticatorAttachment),
        getClientExtensionResults: { value: () => results(answer.clientExtensionResults) },
        toJSON: { value: () => structuredClone(answer) },
      });
    };

    return {
      create: async (options) => credential(AuthenticatorAttestationResponse, await asked("create", creation(options.publicKey), options.signal)),
      get: async (options) => {
        const answer = await asked("get", request(options.publicKey), options.signal, options.mediation === "conditional");
        return credential(AuthenticatorAssertionResponse, answer);
      },
    };
  }
})();
