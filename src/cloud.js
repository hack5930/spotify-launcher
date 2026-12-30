// Runs inside soundcloud.com. Tells the launcher what plays, and takes its commands.
(() => {
  if (location.hostname !== "soundcloud.com") return;
  const ipc = window.ipc;
  const session = navigator.mediaSession;
  const handlers = {};
  const setHandler = session.setActionHandler.bind(session);
  session.setActionHandler = (name, handler) => {
    handlers[name] = handler;
    return setHandler(name, handler);
  };

  let sound = null;
  let sentAt = 0;
  // Matches Spotify's repeat_mode: 0 off, 1 all, 2 one.
  const repeatMode = () => {
    const btn = document.querySelector(".repeatControl");
    if (!btn) return 0;
    if (btn.classList.contains("m-one")) return 2;
    if (btn.classList.contains("m-all")) return 1;
    return 0;
  };
  const report = () => {
    if (!sound) return;
    sentAt = Date.now();
    const about = session.metadata;
    const link = document.querySelector("a.playbackSoundBadge__titleLink");
    const title = (about && about.title) || (link && link.title) || "";
    const art = about && about.artwork && about.artwork[about.artwork.length - 1];
    ipc.postMessage(JSON.stringify({
      uri: link ? link.origin + link.pathname : "soundcloud:" + title,
      title,
      artist: (about && about.artist) || "",
      firstArtist: (about && about.artist) || "",
      images: art ? [{ url: art.src, width: 500 }] : [],
      paused: sound.paused,
      position: sound.currentTime * 1000,
      duration: Number.isFinite(sound.duration) ? sound.duration * 1000 : 0,
      repeatMode: repeatMode(),
    }));
  };
  document.addEventListener("click", (e) => {
    if (e.target.closest?.(".repeatControl")) setTimeout(report, 0);
  });

  // The volume of the site times the volume of the launcher.
  const proto = HTMLMediaElement.prototype;
  const volume = Object.getOwnPropertyDescriptor(proto, "volume");
  const wanted = new WeakMap();
  // Logging in loads the page again. The last volume must survive that.
  let level = Number(sessionStorage.getItem("launcherVolume") ?? window.__launcherVolume ?? 1);
  const apply = (e) => volume.set.call(e, (wanted.get(e) ?? 1) * level);
  Object.defineProperty(proto, "volume", {
    configurable: true,
    enumerable: true,
    get() { return wanted.get(this) ?? 1; },
    set(value) {
      volume.set.call(this, value); // Throws on bad values, as it should.
      wanted.set(this, value);
      apply(this);
    },
  });

  const known = new WeakSet();
  const play = proto.play;
  proto.play = function () {
    sound = this;
    apply(this);
    if (!known.has(this)) {
      known.add(this);
      for (const name of ["play", "playing", "pause", "seeked", "durationchange", "ended"])
        this.addEventListener(name, () => this === sound && report());
      this.addEventListener("timeupdate", () => this === sound && Date.now() - sentAt > 900 && report());
    }
    return play.apply(this, arguments);
  };

  const press = (name, button) => {
    if (handlers[name]) handlers[name]({ action: name });
    else document.querySelector(button)?.click();
  };
  // SoundCloud cycles m-none -> m-all -> m-one -> m-none.
  let repeatTimer = null;
  const setRepeat = (on) => {
    clearTimeout(repeatTimer);
    let tries = 0;
    const step = () => {
      const btn = document.querySelector(".repeatControl");
      if (!btn) {
        report();
        return;
      }
      const mode = repeatMode();
      if ((on ? mode === 2 : mode === 0) || tries >= 3) {
        report();
        return;
      }
      btn.click();
      tries++;
      if (repeatMode() !== mode) step();
      else repeatTimer = setTimeout(step, 80);
    };
    step();
  };
  window.__launcher = {
    pause() { if (sound && !sound.paused) press("pause", ".playControl"); },
    toggle() { press(sound && !sound.paused ? "pause" : "play", ".playControl"); },
    next() { press("nexttrack", ".skipControl__next"); },
    previous() { press("previoustrack", ".skipControl__previous"); },
    repeat(on) { setRepeat(Boolean(on)); },
    seek(seconds) {
      if (handlers.seekto) handlers.seekto({ action: "seekto", seekTime: seconds });
      else if (sound) sound.currentTime = seconds;
    },
    volume(value) {
      level = value;
      sessionStorage.setItem("launcherVolume", value);
      if (sound) apply(sound);
    },
  };
})();
