/**
 * Runs in every page before its own scripts, see `mod.rs`.
 *
 * The window is invisible. Browser engines save energy in this situation: they
 * draw nothing, run animations never and timers rarely. Many pages wait for
 * exactly these things before they load their content. This script therefore
 * lets the page believe that it is visible, and it records when the page last
 * changed.
 */
(() => {
  'use strict';
  // Only the main document is copied; frames are pages of their own.
  const isMain = window === window.top;

  // --- Appear visible ------------------------------------------------------------
  const define = (target, name, value) => {
    try {
      Object.defineProperty(target, name, { configurable: true, ...value });
    } catch {
      // The page still works, but may contain a little less.
    }
  };
  define(Document.prototype, 'hidden', { get: () => false });
  define(Document.prototype, 'visibilityState', { get: () => 'visible' });
  window.requestAnimationFrame = (callback) =>
    setTimeout(() => callback(performance.now()), 16);
  window.cancelAnimationFrame = (id) => clearTimeout(id);

  // Images and sections that load when scrolled into view are loaded at once:
  // every observed element is reported as visible.
  window.IntersectionObserver = class IntersectionObserver {
    #callback;
    #targets = new Set();
    root = null;
    rootMargin = '0px';
    thresholds = [0];

    constructor(callback) {
      this.#callback = callback;
    }
    observe(target) {
      if (this.#targets.has(target)) return;
      this.#targets.add(target);
      setTimeout(() => {
        if (!this.#targets.has(target)) return;
        const area = target.getBoundingClientRect();
        const entry = {
          target,
          isIntersecting: true,
          intersectionRatio: 1,
          boundingClientRect: area,
          intersectionRect: area,
          rootBounds: null,
          time: performance.now(),
        };
        this.#callback([entry], this);
      });
    }
    unobserve(target) {
      this.#targets.delete(target);
    }
    disconnect() {
      this.#targets.clear();
    }
    takeRecords() {
      return [];
    }
  };

  // --- Do not disturb the user -----------------------------------------------------
  // Nobody could answer these dialogs, and they would block the page.
  window.alert = () => undefined;
  window.confirm = () => false;
  window.prompt = () => null;
  window.print = () => undefined;
  const refuse = () => Promise.reject(new DOMException('Not allowed', 'NotAllowedError'));
  HTMLMediaElement.prototype.play = refuse;
  // Catches media started by the `autoplay` attribute.
  const silence = ({ target }) => {
    if (target instanceof HTMLMediaElement) {
      target.muted = true;
      target.pause();
    }
  };
  for (const type of ['loadstart', 'play', 'playing']) {
    document.addEventListener(type, silence, true);
  }
  if (navigator.mediaDevices) {
    define(MediaDevices.prototype, 'getUserMedia', { value: refuse });
    define(MediaDevices.prototype, 'getDisplayMedia', { value: refuse });
  }
  if (window.Geolocation) {
    const denied = (_, failed) => failed?.({ code: 1, message: 'Not allowed' });
    define(Geolocation.prototype, 'getCurrentPosition', { value: denied });
    define(Geolocation.prototype, 'watchPosition', { value: denied });
  }
  if (window.Notification) {
    define(Notification, 'requestPermission', { value: () => Promise.resolve('denied') });
  }

  if (!isMain) return;

  // --- Record activity -------------------------------------------------------------
  const activity = { pending: 0, changed: performance.now() };
  const touch = () => (activity.changed = performance.now());

  const { fetch } = window;
  window.fetch = function (...args) {
    activity.pending += 1;
    const request = Reflect.apply(fetch, this, args);
    const done = () => {
      activity.pending -= 1;
      touch();
    };
    request.then(done, done);
    return request;
  };
  const { send } = XMLHttpRequest.prototype;
  XMLHttpRequest.prototype.send = function (...args) {
    activity.pending += 1;
    this.addEventListener(
      'loadend',
      () => {
        activity.pending -= 1;
        touch();
      },
      { once: true },
    );
    try {
      return Reflect.apply(send, this, args);
    } catch (error) {
      // No event follows if sending fails immediately.
      activity.pending -= 1;
      throw error;
    }
  };

  // Only new elements count. Clocks and slide shows change text and attributes
  // for ever.
  new MutationObserver((records) => {
    const isElement = ({ nodeType }) => nodeType === Node.ELEMENT_NODE;
    if (records.some(({ addedNodes }) => [...addedNodes].some(isElement))) touch();
  }).observe(document, { childList: true, subtree: true });

  // Read by `mod.rs`: milliseconds since the last activity, -1 while loading.
  define(window, '__bytestreamIdle', {
    value: () => {
      const busy = document.readyState !== 'complete' || activity.pending > 0;
      return busy ? -1 : performance.now() - activity.changed;
    },
  });
})();
