(() => {
  const TAG = "__oneclient_ads";
  const top = window === window.top;
  const forward = (m) => {
    if (m.type === "click") window.ipc.postMessage('{"type":"click"}');
    else if (m.type === "open" && typeof m.url === "string" && m.url.length <= 8192)
      window.ipc.postMessage(JSON.stringify({ type: "open", url: m.url }));
  };
  const report = (m) => (top ? forward(m) : window.top.postMessage({ [TAG]: m }, "*"));

  const onMessage = (e) => {
    const m = e.data && e.data[TAG];
    if (m && typeof m === "object") forward(m);
  };

  const onClick = (e) => {
    if (e.isTrusted) report({ type: "click" });
    const link = e.composedPath().find((n) => n instanceof Element && n.matches("a[href], area[href]"));
    if (!link) return;
    const href = link.getAttribute("href").trim();
    if (href === "") {
      e.preventDefault();
      // Top frame only: that is where the CMP draws; a creative's own handlers still run.
      if (top) e.stopPropagation();
      return;
    }
    let url;
    try {
      url = new URL(href, document.baseURI).href;
    } catch {
      e.preventDefault();
      return;
    }
    // A link to this same document (href="#" plus an onclick is common in creatives) is not an
    // open: reporting it would spend the click on the frame's own URL before window.open runs.
    if (url.split("#")[0] === location.href.split("#")[0]) {
      if (!url.includes("#")) e.preventDefault();
      return;
    }
    e.preventDefault();
    report({ type: "open", url });
  };

  const mute = (media) => {
    media.muted = true;
    media.volume = 0;
  };
  const onMedia = (e) => {
    if (e.target instanceof HTMLMediaElement && !(e.target.muted && e.target.volume === 0)) mute(e.target);
  };

  const install = () => {
    if (top) window.addEventListener("message", onMessage);
    window.addEventListener("click", onClick, true);
    for (const type of ["play", "playing", "volumechange", "loadstart"])
      document.addEventListener(type, onMedia, true);
  };
  install();
  for (const name of ["open", "write", "writeln"]) {
    const original = Document.prototype[name];
    Document.prototype[name] = function (...args) {
      const result = original.apply(this, args);
      if (this === document) install();
      return result;
    };
  }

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
