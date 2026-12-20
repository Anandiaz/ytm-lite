(function () {
  try {
    if (window.top !== window.self) return;
    if (window.__ytmTitlebarInitialized) return;
    window.__ytmTitlebarInitialized = true;

    var host = (location.hostname || '').toLowerCase();
    var isYtm = host === 'music.youtube.com' || host.endsWith('.music.youtube.com');

    var post = function (msg) {
      try {
        if (window.ipc && typeof window.ipc.postMessage === 'function') {
          window.ipc.postMessage(msg);
        }
      } catch (_) {}
    };

    var SVG_NS = 'http://www.w3.org/2000/svg';

    var createSvgEl = function (tag, attrs) {
      var el = document.createElementNS(SVG_NS, tag);
      for (var k in attrs) {
        if (Object.prototype.hasOwnProperty.call(attrs, k)) {
          el.setAttribute(k, attrs[k]);
        }
      }
      return el;
    };

    var createSvgIcon = function (kind) {
      var svg = createSvgEl('svg', {
        width: '10',
        height: '10',
        viewBox: '0 0 10 10',
        fill: 'none',
        'aria-hidden': 'true',
      });
      if (kind === 'min') {
        svg.appendChild(
          createSvgEl('path', { d: 'M0 5h10', stroke: 'currentColor', 'stroke-width': '1' })
        );
      } else if (kind === 'max') {
        svg.appendChild(
          createSvgEl('rect', {
            x: '0.5',
            y: '0.5',
            width: '9',
            height: '9',
            stroke: 'currentColor',
            'stroke-width': '1',
          })
        );
      } else if (kind === 'restore') {
        svg.appendChild(
          createSvgEl('rect', {
            x: '0.5',
            y: '2.5',
            width: '7',
            height: '7',
            stroke: 'currentColor',
            'stroke-width': '1',
          })
        );
        svg.appendChild(
          createSvgEl('path', {
            d: 'M2.5 2.5V0.5h7v7H7.5',
            stroke: 'currentColor',
            'stroke-width': '1',
          })
        );
      } else if (kind === 'close') {
        svg.appendChild(
          createSvgEl('path', {
            d: 'M1 1l8 8M9 1L1 9',
            stroke: 'currentColor',
            'stroke-width': '1.1',
          })
        );
      }
      return svg;
    };

    var setButtonIcon = function (btn, kind) {
      while (btn.firstChild) {
        btn.removeChild(btn.firstChild);
      }
      btn.appendChild(createSvgIcon(kind));
    };

    var isMaximized = false;
    var lastNetText = '0 B';

    window.__ytmSetNetUsage = function (text) {
      try {
        if (typeof text === 'string' && text.length > 0) {
          lastNetText = text;
        }
        var el = document.getElementById('ytm-lite-net');
        if (el) {
          el.textContent = '\u2193 ' + lastNetText;
        }
      } catch (_) {}
    };

    window.__ytmSetMaximized = function (max) {
      try {
        isMaximized = !!max;
        var maxBtn = document.getElementById('ytm-lite-btn-max');
        if (maxBtn) {
          setButtonIcon(maxBtn, isMaximized ? 'restore' : 'max');
          maxBtn.title = isMaximized ? 'Restore' : 'Maximize';
          maxBtn.setAttribute('aria-label', maxBtn.title);
        }
        var resizeLayer = document.getElementById('ytm-lite-resize');
        if (resizeLayer) {
          resizeLayer.style.display = isMaximized ? 'none' : 'block';
        }
      } catch (_) {}
    };

    var ensureFallbackStyle = function () {
      try {
        if (isYtm || document.getElementById('ytm-lite-titlebar-fallback-style')) return;
        var s = document.createElement('style');
        s.id = 'ytm-lite-titlebar-fallback-style';
        s.textContent =
          '#ytm-lite-controls{position:fixed;top:0;right:0;height:36px;display:flex;align-items:stretch;z-index:2147483647;background:rgba(15,15,15,0.72);backdrop-filter:blur(8px);border-bottom-left-radius:8px;overflow:hidden;user-select:none;-webkit-user-select:none;}' +
          '#ytm-lite-controls button{width:46px;height:36px;margin:0;padding:0;border:0;outline:none;background:transparent;color:#fff;display:flex;align-items:center;justify-content:center;cursor:default;}' +
          '#ytm-lite-controls button:hover{background:rgba(255,255,255,0.16);}' +
          '#ytm-lite-controls #ytm-lite-btn-close:hover{background:#e81123;color:#fff;}' +
          '#ytm-lite-net{display:flex;align-items:center;padding:0 10px;font-family:"Segoe UI",sans-serif;font-size:11px;color:rgba(255,255,255,0.78);white-space:nowrap;user-select:none;}' +
          '#ytm-lite-drag-strip{position:fixed;top:0;left:0;right:224px;height:32px;z-index:2147483645;background:transparent;}';
        (document.head || document.documentElement).appendChild(s);
      } catch (_) {}
    };

    var INTERACTIVE_SELECTOR =
      'a,button,input,textarea,select,[role="button"],[contenteditable="true"],' +
      'ytmusic-search-box,tp-yt-paper-icon-button,yt-icon-button,ytmusic-guide-signin-promo-renderer,' +
      'ytmusic-settings-button,#ytm-lite-controls';

    var isInteractive = function (e) {
      try {
        var target = e && e.target;
        if (target && target.closest && target.closest(INTERACTIVE_SELECTOR)) {
          return true;
        }
        if (e && typeof e.composedPath === 'function') {
          var path = e.composedPath();
          for (var i = 0; i < path.length; i++) {
            var node = path[i];
            if (node && node.matches && node.matches(INTERACTIVE_SELECTOR)) {
              return true;
            }
          }
        }
        return false;
      } catch (_) {
        return false;
      }
    };

    var mountControls = function () {
      try {
        if (!document.body) return;
        ensureFallbackStyle();

        if (!document.getElementById('ytm-lite-controls')) {
          var bar = document.createElement('div');
          bar.id = 'ytm-lite-controls';
          bar.setAttribute('data-ytm-lite-ui', '1');

          var makeBtn = function (id, label, kind, msg) {
            var btn = document.createElement('button');
            btn.id = id;
            btn.type = 'button';
            btn.title = label;
            btn.setAttribute('aria-label', label);
            setButtonIcon(btn, kind);
            btn.addEventListener('click', function (e) {
              try {
                e.preventDefault();
                e.stopPropagation();
                post(msg);
              } catch (_) {}
            });
            btn.addEventListener('mousedown', function (e) {
              try {
                e.stopPropagation();
              } catch (_) {}
            });
            return btn;
          };

          var netBadge = document.createElement('span');
          netBadge.id = 'ytm-lite-net';
          netBadge.title = 'Penggunaan internet sesi ini (reset saat Quit)';
          netBadge.textContent = '\u2193 ' + lastNetText;
          bar.appendChild(netBadge);

          bar.appendChild(makeBtn('ytm-lite-btn-min', 'Minimize', 'min', 'win:minimize'));
          bar.appendChild(
            makeBtn(
              'ytm-lite-btn-max',
              isMaximized ? 'Restore' : 'Maximize',
              isMaximized ? 'restore' : 'max',
              'win:maximize'
            )
          );
          bar.appendChild(makeBtn('ytm-lite-btn-close', 'Close to tray', 'close', 'win:close'));

          document.body.appendChild(bar);
        }

        if (!isYtm && !document.getElementById('ytm-lite-drag-strip')) {
          var strip = document.createElement('div');
          strip.id = 'ytm-lite-drag-strip';
          strip.addEventListener('mousedown', function (e) {
            try {
              if (e.button === 0 && e.detail === 1) post('win:drag');
            } catch (_) {}
          });
          strip.addEventListener('dblclick', function (e) {
            try {
              if (e.button === 0) post('win:maximize');
            } catch (_) {}
          });
          document.body.appendChild(strip);
        }

        if (!document.getElementById('ytm-lite-resize')) {
          var layer = document.createElement('div');
          layer.id = 'ytm-lite-resize';
          layer.style.display = isMaximized ? 'none' : 'block';

          var edges = [
            ['n', 'top:0;left:10px;right:10px;height:5px;cursor:ns-resize;'],
            ['s', 'bottom:0;left:10px;right:10px;height:5px;cursor:ns-resize;'],
            ['w', 'left:0;top:10px;bottom:10px;width:5px;cursor:ew-resize;'],
            ['e', 'right:0;top:10px;bottom:10px;width:5px;cursor:ew-resize;'],
            ['nw', 'top:0;left:0;width:10px;height:10px;cursor:nwse-resize;'],
            ['ne', 'top:0;right:0;width:10px;height:10px;cursor:nesw-resize;'],
            ['sw', 'bottom:0;left:0;width:10px;height:10px;cursor:nesw-resize;'],
            ['se', 'bottom:0;right:0;width:10px;height:10px;cursor:nwse-resize;'],
          ];

          for (var i = 0; i < edges.length; i++) {
            (function (dir, cssText) {
              var el = document.createElement('div');
              el.setAttribute('data-resize-dir', dir);
              el.style.cssText = 'position:fixed;z-index:2147483646;background:transparent;' + cssText;
              el.addEventListener('mousedown', function (e) {
                try {
                  if (e.button !== 0 || isMaximized) return;
                  e.preventDefault();
                  e.stopPropagation();
                  post('win:resize:' + dir);
                } catch (_) {}
              });
              layer.appendChild(el);
            })(edges[i][0], edges[i][1]);
          }

          document.body.appendChild(layer);
        }
      } catch (_) {}
    };

    // Delegate drag & double-click maximize on YT Music header empty area.
    if (isYtm) {
      document.addEventListener(
        'mousedown',
        function (e) {
          try {
            if (e.button !== 0 || e.detail !== 1) return;
            var target = e.target;
            if (!target || !target.closest) return;
            var nav = target.closest('ytmusic-nav-bar');
            if (!nav) return;
            if (isInteractive(e)) return;
            post('win:drag');
          } catch (_) {}
        },
        false
      );

      document.addEventListener(
        'dblclick',
        function (e) {
          try {
            if (e.button !== 0) return;
            var target = e.target;
            if (!target || !target.closest) return;
            if (!target.closest('ytmusic-nav-bar')) return;
            if (isInteractive(e)) return;
            post('win:maximize');
          } catch (_) {}
        },
        false
      );
    }

    var boot = function () {
      try {
        mountControls();
        if (document.body) {
          var pending = false;
          var obs = new MutationObserver(function () {
            if (pending) return;
            pending = true;
            requestAnimationFrame(function () {
              pending = false;
              try {
                if (
                  !document.getElementById('ytm-lite-controls') ||
                  !document.getElementById('ytm-lite-resize')
                ) {
                  mountControls();
                }
              } catch (_) {}
            });
          });
          obs.observe(document.body, { childList: true });
        }
      } catch (_) {}
    };

    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', boot, { once: true });
    } else {
      boot();
    }
  } catch (_) {}
})();
