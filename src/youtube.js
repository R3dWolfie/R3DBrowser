// YouTube serves ads from the same addresses as videos, so no address filter can block them.
// Instead this removes the ad slots from the data its player is given. It has to run in the page's
// own world, is only added on YouTube, and has no access to the browser.
(() => {
  const AD_KEYS = ["adPlacements", "adSlots", "playerAds", "adBreakHeartbeatParams"];
  const isAd = (entry) => entry?.command?.reelWatchEndpoint?.adClientParams?.isAd;
  const clean = (data) => {
    if (!data || typeof data !== "object") return data;
    for (const part of Array.isArray(data) ? data : [data]) {
      for (const response of [part, part?.playerResponse]) {
        if (!response || typeof response !== "object") continue;
        for (const key of AD_KEYS) if (key in response) delete response[key];
        const shorts = response.reelWatchSequenceResponse ?? response;
        if (Array.isArray(shorts.entries)) shorts.entries = shorts.entries.filter((entry) => !isAd(entry));
      }
    }
    return data;
  };
  JSON.parse = new Proxy(JSON.parse, {
    apply: (parse, self, args) => clean(Reflect.apply(parse, self, args)),
  });
  Response.prototype.json = new Proxy(Response.prototype.json, {
    apply: (json, self, args) => Reflect.apply(json, self, args).then(clean),
  });
  // The first video's data is a plain variable in the page.
  let first;
  Object.defineProperty(window, "ytInitialPlayerResponse", {
    configurable: true,
    get: () => first,
    set: (value) => { first = clean(value); },
  });
})();
