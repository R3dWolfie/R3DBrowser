// Lets short films go round.
//
// WebKitGTK 2.54 means to repeat a film without a gap: it asks for the next round when the last bytes have
// been read. Of a short film that is at once, long before its end is shown, so it seeks back to the start
// again and again, more than a hundred times a second, and shows nothing any more; or it waits for ever.
// The moving pictures of most sites are such films. A film that has been sent somewhere before it starts is
// repeated the plain way, and that works. So each one starts a thousandth of a second in.
{
  // The films this was done to, with the address each had, and whether that one was better left alone.
  const started = new WeakMap();
  const film = (event) => (event.target instanceof HTMLVideoElement ? event.target : null);

  addEventListener(
    "loadstart",
    (event) => {
      const it = film(event);
      if (!it?.loop || !it.currentSrc.startsWith("http")) return;
      const known = started.get(it);
      if (known?.from === it.currentSrc && known.alone) return;
      started.set(it, { from: it.currentSrc, alone: false });
      it.currentTime = 0.001;
    },
    true,
  );

  // A server that cannot send a part of a file fails it there. That film is loaded again and plays once.
  addEventListener(
    "error",
    (event) => {
      const it = film(event);
      const known = it && started.get(it);
      if (!known || known.alone || known.from !== it.currentSrc || !(it.duration > 0)) return;
      event.stopImmediatePropagation();
      known.alone = true;
      const played = !it.paused;
      it.load();
      if (played) it.play().catch(() => {});
    },
    true,
  );
}
