(() => {
  const TAG = "__oneclient_ads";
  const top = window === window.top;
  const forward = (m) => {
    if (m.type === "click") window.ipc.postMessage('{"type":"click"}');
    else if (m.type === "open" && typeof m.url === "string" && m.url.length <= 8192)
      window.ipc.postMessage(JSON.stringify({ type: "open", url: m.url }));
  };
  const report = (m) => (top ? forward(m) : window.top.postMessage({ [TAG]: m }, "*"));

  if (top)
    window.addEventListener("message", (e) => {
      const m = e.data && e.data[TAG];
      if (m && typeof m === "object") forward(m);
    });

  window.addEventListener(
    "click",
    (e) => {
      if (e.isTrusted) report({ type: "click" });
      const link = e.composedPath().find((n) => n instanceof Element && n.matches("a[href], area[href]"));
      if (!link) return;
      const href = link.getAttribute("href").trim();
      if (href === "") {
        e.preventDefault();
        return;
      }
      e.preventDefault();
      try {
        report({ type: "open", url: new URL(href, document.baseURI).href });
      } catch {}
    },
    true
  );

  const mute = (media) => {
    media.muted = true;
    media.volume = 0;
  };
  for (const type of ["play", "playing", "volumechange", "loadstart"])
    document.addEventListener(
      type,
      (e) => {
        if (e.target instanceof HTMLMediaElement && !(e.target.muted && e.target.volume === 0)) mute(e.target);
      },
      true
    );
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function () {
    mute(this);
    return play.call(this);
  };
  const connect = AudioNode.prototype.connect;
  const silent = new WeakMap();
  AudioNode.prototype.connect = function (target, ...rest) {
    if (!(target instanceof AudioDestinationNode) || target.context instanceof OfflineAudioContext)
      return connect.call(this, target, ...rest);
    let gain = silent.get(target);
    if (!gain) {
      gain = target.context.createGain();
      gain.gain.value = 0;
      connect.call(gain, target);
      silent.set(target, gain);
    }
    connect.call(this, gain, rest[0] ?? 0);
    return target;
  };

  Object.defineProperty(window, "close", { value: () => {} });

  window.open = (url) => {
    try {
      if (url) report({ type: "open", url: new URL(url, document.baseURI).href });
    } catch {}
    return null;
  };
})();
