// Runs in an isolated world in the top frame of every page.
//
// Feeds of full-height videos (YouTube Shorts, Instagram Reels) snap from one to the next. WebKit
// animates each notch of the wheel by itself and lets the animations fight: quick notches leave the
// feed resting between two videos, and some are lost. Here one notch is one video, always.
(() => {
  const NOTCH = 120;
  const SHORT = 5;
  const feeds = new WeakMap(); // What is known of a feed: the item it is going to, and since when.

  const snaps = (e) => getComputedStyle(e).scrollSnapAlign !== "none";
  // The videos are the first generation below the feed that snaps.
  const items = (feed) => {
    let level = [feed];
    for (let depth = 0; depth < 6 && level.length; depth++) {
      level = level.flatMap((e) => [...e.children]);
      const found = level.filter(snaps);
      if (found.length) return found;
    }
    return [];
  };
  const isFeed = (e) => {
    const style = getComputedStyle(e);
    return /^(y|block|both) mandatory/.test(style.scrollSnapType) && /auto|scroll/.test(style.overflowY) && e.scrollHeight > e.clientHeight * 1.5;
  };
  const feedOf = (target) => {
    for (let e = target; e instanceof Element; e = e.parentElement ?? e.getRootNode().host) {
      if (feeds.has(e) || isFeed(e)) return e;
    }
    return null;
  };

  // Where the feed must be for an item to sit in its place.
  const place = (feed, item) => {
    const { top, height } = item.getBoundingClientRect();
    const align = getComputedStyle(item).scrollSnapAlign.split(" ")[0];
    const spare = { center: (feed.clientHeight - height) / 2, end: feed.clientHeight - height }[align] ?? 0;
    const at = top - feed.getBoundingClientRect().top - feed.clientTop + feed.scrollTop - spare;
    return Math.min(feed.scrollHeight - feed.clientHeight, Math.max(0, at));
  };

  const go = (feed, item) => {
    const state = feeds.get(feed);
    clearTimeout(state.check);
    Object.assign(state, { item, since: performance.now() });
    feed.scrollTo({ top: place(feed, item), behavior: "smooth" });
    // YouTube puts the feed back when the next videos arrive, which is during the first scroll.
    const check = (tries) => {
      state.check = setTimeout(() => {
        if (!item.isConnected || Math.abs(place(feed, item) - feed.scrollTop) < 3) return;
        feed.scrollTo({ top: place(feed, item), behavior: "smooth" });
        if (tries > 1) check(tries - 1);
      }, 300);
    };
    check(3);
  };

  const onWheel = (e) => {
    const feed = e.currentTarget;
    const state = feeds.get(feed);
    // A touchpad moves the feed itself, finger by finger. WebKit gives its events this ratio.
    const touchpad = Math.abs(Math.abs(e.wheelDeltaY) - 3 * Math.abs(e.deltaY)) < 1;
    if (!e.isTrusted || e.defaultPrevented || e.ctrlKey || e.shiftKey || touchpad || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    // Comments beside a video scroll by themselves.
    for (let inner = e.target; inner instanceof Element && inner !== feed; inner = inner.parentElement) {
      if (inner.scrollHeight > inner.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(inner).overflowY)) return;
    }
    const list = items(feed);
    // Only where one item fills most of the feed. Elsewhere a notch is a distance, not a step.
    if (!list.length || list[0].offsetHeight < feed.clientHeight * 0.6) return;
    e.preventDefault();
    const now = performance.now();
    const down = e.wheelDeltaY < 0;
    // A wheel that reports parts of a notch adds up to one.
    if (now - state.last > 250 || down !== state.down) state.sum = 0;
    Object.assign(state, { last: now, down, sum: state.sum + Math.abs(e.wheelDeltaY) });
    // Parts are rounded down on their way here, so a whole one may be a little short.
    const notches = Math.floor((state.sum + SHORT) / NOTCH);
    state.sum -= notches * NOTCH;
    for (let n = 0; n < notches; n++) {
      // Still on the way somewhere: the next one counts from there.
      const from = now - state.since < 600 && state.item?.isConnected ? place(feed, state.item) : feed.scrollTop;
      const next = down ? list.find((i) => place(feed, i) > from + 2) : list.findLast((i) => place(feed, i) < from - 2);
      if (!next) break;
      go(feed, next);
    }
  };

  // A listener that may stop a scroll slows all scrolling under it, so only feeds get one, before
  // the first notch if the pointer is seen to enter.
  let looked = -Infinity;
  const adopt = (target) => {
    if (performance.now() - looked < 300) return;
    looked = performance.now();
    const feed = feedOf(target);
    if (!feed || feeds.has(feed)) return;
    feeds.set(feed, { item: null, since: -Infinity, last: -Infinity, sum: 0, down: true });
    feed.addEventListener("wheel", onWheel, { passive: false });
  };
  addEventListener("pointerover", (e) => adopt(e.target), { capture: true, passive: true });
  addEventListener("wheel", (e) => adopt(e.target), { capture: true, passive: true });
})();
