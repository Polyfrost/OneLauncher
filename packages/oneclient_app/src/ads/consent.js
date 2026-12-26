(() => {
  if (window !== window.top || location.hostname === "oneclient-ads.localhost") return;

  const send = (state, regulation) =>
    window.ipc.postMessage(JSON.stringify({ type: "consent", state, regulation }));
  const call = (api, ...args) =>
    new Promise((resolve) => {
      if (typeof window[api] !== "function") return resolve(null);
      setTimeout(() => resolve(null), 1000);
      try {
        window[api](...args, (data) => resolve(data));
      } catch {
        resolve(null);
      }
    });
  const tcfPing = () => call("__tcfapi", "ping", 2);
  const gppPing = () => call("__gpp", "ping");
  const tcfReady = (p) => !!p && p.cmpStatus !== "stub" && p.cmpLoaded === true;
  const gppReady = (p) => !!p && p.cmpStatus === "loaded";
  const gppApplies = (p) => {
    const s = p && p.applicableSections;
    return Array.isArray(s) && s.some((id) => id >= 6);
  };

  let gpp = false;
  let gppVisible = false;
  let tcfVisible = false;
  let tcf = false;
  let tcfSettled = false;
  let finished = false;
  let watching = null;
  const CONTAINER = ".qc-cmp2-container, #qc-cmp2-container";
  const clearStale = () => {
    try {
      localStorage.removeItem("displayConsentUi");
    } catch {}
  };
  const stopWatching = () => {
    if (!watching) return;
    watching.observer.disconnect();
    clearInterval(watching.timer);
    watching = null;
  };
  const regulation = () => (gpp ? "gpp" : tcf ? "tcf" : "none");
  const done = () => {
    stopWatching();
    finished = true;
    // The CMP leaves both of these behind; either one breaks the next session or the next open.
    clearStale();
    document.querySelectorAll(CONTAINER).forEach((n) => n.remove());
    send("done", regulation());
  };
  const present = () => {
    if (watching) return;
    const until = Date.now() + 5000;
    const check = () => {
      if (Date.now() > until) {
        stopWatching();
        // Before the first choice this restarts the flow; afterwards it only tells the user.
        return send(finished ? "unavailable" : "failed", regulation());
      }
      if (!document.querySelector(CONTAINER)) return;
      stopWatching();
      send("show", regulation());
    };
    const observer = new MutationObserver(check);
    observer.observe(document.documentElement, { childList: true, subtree: true });
    watching = { observer, timer: setInterval(check, 100) };
    check();
  };

  window.addEventListener("load", async () => {
    const until = Date.now() + 15000;
    let t;
    let g;
    for (;;) {
      [t, g] = await Promise.all([tcfPing(), gppPing()]);
      const any = tcfReady(t) || gppReady(g);
      const all =
        (typeof window.__tcfapi !== "function" || tcfReady(t)) &&
        (typeof window.__gpp !== "function" || gppReady(g));
      if (any && all) break;
      if (Date.now() > until) {
        if (any) break;
        return send("failed", "none");
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }

    gpp = gppReady(g) && gppApplies(g);
    gppVisible = !!g && g.cmpDisplayStatus === "visible";
    tcf = tcfReady(t) && t.gdprApplies === true;
    tcfVisible = !!t && t.displayStatus === "visible";

    if (tcfReady(t))
      window.__tcfapi("addEventListener", 2, (data, ok) => {
        if (!ok || !data) return;
        if (typeof data.gdprApplies === "boolean") tcf = data.gdprApplies;
        if (data.eventStatus === "cmpuishown") {
          tcfVisible = true;
          tcfSettled = false;
          present();
        } else if (["useractioncomplete", "tcloaded"].includes(data.eventStatus)) {
          tcfVisible = false;
          tcfSettled = true;
          if (!gppVisible) done();
        }
      });
    if (gppReady(g))
      window.__gpp("addEventListener", (event) => {
        const p = event && event.pingData;
        if (!p) return;
        gpp = gppApplies(p);
        gppVisible = p.cmpDisplayStatus === "visible";
        if (p.cmpDisplayStatus === "visible") present();
        else if ((gpp || tcfSettled) && !tcfVisible && p.cmpDisplayStatus === "hidden" && p.signalStatus === "ready") done();
      });

    [t, g] = await Promise.all([tcfPing(), gppPing()]);
    if ((t && t.displayStatus === "visible") || (g && g.cmpDisplayStatus === "visible")) present();
    else if (gppReady(g) && g.cmpDisplayStatus === "hidden" && g.signalStatus === "ready" && (gppApplies(g) || !tcfReady(t)))
      done();
  });

  Object.defineProperty(window, "__oneclientPrivacyChoices", {
    value: async () => {
      const [t, g] = await Promise.all([tcfPing(), gppPing()]);
      if ((t && t.displayStatus === "visible") || (g && g.cmpDisplayStatus === "visible")) return present();
      document.querySelectorAll(CONTAINER).forEach((n) => n.remove());
      if (gpp && typeof window.__uspapi === "function") window.__uspapi("displayUspUi", 1, () => {});
      else if (tcf) {
        clearStale();
        window.__tcfapi("displayConsentUi", 2, () => {});
      } else return send("unavailable", regulation());
      present();
    },
  });
})();
