(() => {
  'use strict';

  try {
    const host = (window.location && window.location.hostname) || '';
    if (host && !host.endsWith('youtube.com')) return;
    if (window.__ytmLiteAdblockLoaded) return;
    window.__ytmLiteAdblockLoaded = true;
  } catch (_) {
    return;
  }

  const AD_KEYS = [
    'adPlacements',
    'playerAds',
    'adSlots',
    'adBreakHeartbeatParams',
  ];
  const MAX_PRUNE_DEPTH = 8;

  function pruneAds(node, depth) {
    try {
      if (!node || typeof node !== 'object' || depth > MAX_PRUNE_DEPTH) {
        return node;
      }

      if (Array.isArray(node)) {
        for (let i = 0; i < node.length; i++) {
          const item = node[i];
          if (item && typeof item === 'object') {
            pruneAds(item, depth + 1);
          }
        }
        return node;
      }

      for (let i = 0; i < AD_KEYS.length; i++) {
        const key = AD_KEYS[i];
        if (Object.prototype.hasOwnProperty.call(node, key)) {
          try {
            delete node[key];
          } catch (_) {}
        }
      }

      const keys = Object.keys(node);
      for (let i = 0; i < keys.length; i++) {
        const val = node[keys[i]];
        if (val && typeof val === 'object') {
          pruneAds(val, depth + 1);
        }
      }
    } catch (_) {}
    return node;
  }

  function isTargetUrl(url) {
    try {
      if (!url) return false;
      const str = typeof url === 'string' ? url : (url.url || String(url));
      return (
        str.includes('/youtubei/v1/player') ||
        str.includes('/youtubei/v1/next')
      );
    } catch (_) {
      return false;
    }
  }

  // 1a. Hook JSON.parse
  const origJsonParse = JSON.parse;
  try {
    JSON.parse = function (...args) {
      const result = origJsonParse.apply(this, args);
      try {
        if (result && typeof result === 'object') {
          pruneAds(result, 0);
        }
      } catch (_) {}
      return result;
    };
  } catch (_) {}

  // 1b. Hook window.fetch for /youtubei/v1/player and /youtubei/v1/next
  try {
    if (typeof window.fetch === 'function') {
      const origFetch = window.fetch;
      window.fetch = function (...args) {
        const target = isTargetUrl(args[0]);
        const fetchPromise = origFetch.apply(this, args);
        if (!target) return fetchPromise;

        return fetchPromise.then(async (response) => {
          try {
            if (!response || !response.ok) return response;
            const cloned = response.clone();
            const text = await cloned.text();
            if (!text) return response;

            const data = origJsonParse(text);
            pruneAds(data, 0);

            const headers = new Headers(response.headers);
            headers.delete('content-length');
            headers.delete('content-encoding');

            return new Response(JSON.stringify(data), {
              status: response.status,
              statusText: response.statusText,
              headers,
            });
          } catch (_) {
            return response;
          }
        });
      };
    }
  } catch (_) {}

  // 1b. Hook XMLHttpRequest for /youtubei/v1/player and /youtubei/v1/next
  try {
    const xhrProto = window.XMLHttpRequest && window.XMLHttpRequest.prototype;
    if (xhrProto) {
      const origOpen = xhrProto.open;
      xhrProto.open = function (method, url, ...rest) {
        try {
          this.__ytmLiteUrl = url;
          this.__ytmLiteRawText = undefined;
          this.__ytmLitePrunedText = undefined;
        } catch (_) {}
        return origOpen.call(this, method, url, ...rest);
      };

      const origResponseTextDesc = Object.getOwnPropertyDescriptor(
        xhrProto,
        'responseText'
      );
      if (origResponseTextDesc && origResponseTextDesc.get) {
        Object.defineProperty(xhrProto, 'responseText', {
          configurable: true,
          enumerable: origResponseTextDesc.enumerable,
          get() {
            const raw = origResponseTextDesc.get.call(this);
            try {
              if (
                this.readyState === 4 &&
                isTargetUrl(this.__ytmLiteUrl || this.responseURL) &&
                typeof raw === 'string' &&
                raw.length > 0
              ) {
                if (this.__ytmLiteRawText === raw) {
                  return this.__ytmLitePrunedText;
                }
                const parsed = origJsonParse(raw);
                pruneAds(parsed, 0);
                const pruned = JSON.stringify(parsed);
                this.__ytmLiteRawText = raw;
                this.__ytmLitePrunedText = pruned;
                return pruned;
              }
            } catch (_) {}
            return raw;
          },
        });
      }

      const origResponseDesc = Object.getOwnPropertyDescriptor(
        xhrProto,
        'response'
      );
      if (origResponseDesc && origResponseDesc.get) {
        Object.defineProperty(xhrProto, 'response', {
          configurable: true,
          enumerable: origResponseDesc.enumerable,
          get() {
            const raw = origResponseDesc.get.call(this);
            try {
              if (
                this.readyState === 4 &&
                isTargetUrl(this.__ytmLiteUrl || this.responseURL)
              ) {
                if (
                  (this.responseType === '' || this.responseType === 'text') &&
                  typeof raw === 'string' &&
                  raw.length > 0
                ) {
                  if (this.__ytmLiteRawText === raw) {
                    return this.__ytmLitePrunedText;
                  }
                  const parsed = origJsonParse(raw);
                  pruneAds(parsed, 0);
                  const pruned = JSON.stringify(parsed);
                  this.__ytmLiteRawText = raw;
                  this.__ytmLitePrunedText = pruned;
                  return pruned;
                }
                if (
                  this.responseType === 'json' &&
                  raw &&
                  typeof raw === 'object'
                ) {
                  pruneAds(raw, 0);
                  return raw;
                }
              }
            } catch (_) {}
            return raw;
          },
        });
      }
    }
  } catch (_) {}

  // 1c. Hook window.ytInitialPlayerResponse
  try {
    let initialPlayerResponse;
    if (
      Object.prototype.hasOwnProperty.call(window, 'ytInitialPlayerResponse')
    ) {
      initialPlayerResponse = window.ytInitialPlayerResponse;
      pruneAds(initialPlayerResponse, 0);
    }

    Object.defineProperty(window, 'ytInitialPlayerResponse', {
      configurable: true,
      enumerable: true,
      get() {
        return initialPlayerResponse;
      },
      set(val) {
        try {
          if (val && typeof val === 'object') {
            pruneAds(val, 0);
          }
        } catch (_) {}
        initialPlayerResponse = val;
      },
    });
  } catch (_) {}

  // 2. Fallback auto-skip via lightweight MutationObserver
  const SKIP_BUTTON_SELECTOR =
    '.ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-skip-ad-button';
  const PLAYER_SELECTOR = '#movie_player, .html5-video-player';
  let skipScheduled = false;

  function trySkipAd() {
    skipScheduled = false;
    try {
      const player = document.querySelector(PLAYER_SELECTOR);
      const hasAdClass =
        player &&
        (player.classList.contains('ad-showing') ||
          player.classList.contains('ad-interrupting'));
      const hasAdOverlay = !!document.querySelector(
        '.ytp-ad-player-overlay, .ytp-ad-player-overlay-layout'
      );

      if (!hasAdClass && !hasAdOverlay) return;

      const video =
        (player && player.querySelector('video')) ||
        document.querySelector('video');
      if (
        video &&
        Number.isFinite(video.duration) &&
        video.duration > 0 &&
        video.currentTime < video.duration
      ) {
        try {
          video.currentTime = video.duration;
        } catch (_) {}
      }

      const skipBtn = document.querySelector(SKIP_BUTTON_SELECTOR);
      if (skipBtn && typeof skipBtn.click === 'function') {
        skipBtn.click();
      }
    } catch (_) {}
  }

  function scheduleSkipCheck() {
    try {
      if (skipScheduled) return;
      skipScheduled = true;
      if (typeof window.requestAnimationFrame === 'function') {
        window.requestAnimationFrame(trySkipAd);
      } else {
        setTimeout(trySkipAd, 50);
      }
    } catch (_) {
      skipScheduled = false;
    }
  }

  function observePlayer(player) {
    try {
      const playerObserver = new MutationObserver(() => {
        scheduleSkipCheck();
      });
      playerObserver.observe(player, {
        attributes: true,
        attributeFilter: ['class'],
        childList: true,
        subtree: true,
      });
      scheduleSkipCheck();
    } catch (_) {}
  }

  function initObserver() {
    try {
      const existingPlayer = document.querySelector(PLAYER_SELECTOR);
      if (existingPlayer) {
        observePlayer(existingPlayer);
        return;
      }

      const root = document.body || document.documentElement;
      if (!root) return;

      const bootObserver = new MutationObserver(() => {
        try {
          const player = document.querySelector(PLAYER_SELECTOR);
          if (player) {
            bootObserver.disconnect();
            observePlayer(player);
          }
        } catch (_) {}
      });

      bootObserver.observe(root, {
        childList: true,
        subtree: true,
      });
    } catch (_) {}
  }

  try {
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', initObserver, {
        once: true,
      });
    } else {
      initObserver();
    }
  } catch (_) {}
})();
