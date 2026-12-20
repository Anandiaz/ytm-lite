(function () {
  try {
    if (window.top !== window.self) return;
    if (!/(^|\.)music\.youtube\.com$/i.test(location.hostname || '')) return;
    if (window.__ytmSessionInitialized) return;
    window.__ytmSessionInitialized = true;

    var post = function (msg) {
      try {
        if (window.ipc && typeof window.ipc.postMessage === 'function') {
          window.ipc.postMessage(msg);
        }
      } catch (_) {}
    };

    var isValidVideoId = function (id) {
      return typeof id === 'string' && /^[A-Za-z0-9_-]{5,32}$/.test(id);
    };

    var isValidListId = function (id) {
      return typeof id === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(id);
    };

    var getPlayer = function () {
      try {
        return document.getElementById('movie_player');
      } catch (_) {
        return null;
      }
    };

    var getVideo = function () {
      try {
        return document.querySelector('video.html5-main-video') || document.querySelector('video');
      } catch (_) {
        return null;
      }
    };

    var readTrack = function () {
      try {
        var player = getPlayer();
        var video = getVideo();
        var videoId = '';
        var listId = '';

        if (player && typeof player.getVideoData === 'function') {
          var vd = player.getVideoData();
          if (vd && isValidVideoId(vd.video_id)) {
            videoId = vd.video_id;
          }
        }

        var params = null;
        try {
          params = new URLSearchParams(location.search || '');
        } catch (_) {}

        if (!videoId && params) {
          var pv = params.get('v');
          if (isValidVideoId(pv)) videoId = pv;
        }

        if (!videoId) {
          var link = document.querySelector('ytmusic-player-bar a[href*="watch?v="]');
          if (link && link.href) {
            try {
              var lp = new URL(link.href, location.origin).searchParams.get('v');
              if (isValidVideoId(lp)) videoId = lp;
            } catch (_) {}
          }
        }

        if (!videoId) return null;

        if (player && typeof player.getPlaylistId === 'function') {
          var pid = player.getPlaylistId();
          if (isValidListId(pid)) listId = pid;
        }
        if (!listId && params) {
          var pl = params.get('list');
          if (isValidListId(pl)) listId = pl;
        }

        var rawTime = 0;
        if (video && Number.isFinite(video.currentTime)) {
          rawTime = video.currentTime;
        } else if (player && typeof player.getCurrentTime === 'function') {
          var pt = player.getCurrentTime();
          if (Number.isFinite(pt)) rawTime = pt;
        }
        var timeSec = Math.max(0, Math.floor(rawTime || 0));

        return { videoId: videoId, listId: listId, timeSec: timeSec };
      } catch (_) {
        return null;
      }
    };

    var QUALITY_ORDER = ['tiny', 'small', 'medium', 'large', 'hd720', 'hd1080'];
    var lastQualityVideoId = '';

    var pickClosestQuality = function (target, available) {
      try {
        if (!Array.isArray(available) || available.length === 0) return target;
        if (available.indexOf(target) !== -1) return target;

        var targetIdx = QUALITY_ORDER.indexOf(target);
        if (targetIdx === -1) return target;

        // Prefer the highest available quality at or below target to save data.
        var bestLower = null;
        var bestLowerIdx = -1;
        var bestHigher = null;
        var bestHigherIdx = 999;

        for (var i = 0; i < available.length; i++) {
          var level = available[i];
          var idx = QUALITY_ORDER.indexOf(level);
          if (idx === -1) continue;
          if (idx <= targetIdx && idx > bestLowerIdx) {
            bestLowerIdx = idx;
            bestLower = level;
          } else if (idx > targetIdx && idx < bestHigherIdx) {
            bestHigherIdx = idx;
            bestHigher = level;
          }
        }
        return bestLower || bestHigher || target;
      } catch (_) {
        return target;
      }
    };

    var applyVideoQuality = function () {
      try {
        var player = getPlayer();
        if (!player) return;
        var q = window.__ytmVideoQuality || 'auto';

        if (q === 'auto') {
          if (typeof player.setPlaybackQualityRange === 'function') {
            try {
              player.setPlaybackQualityRange('tiny', 'highres');
            } catch (_) {
              try {
                player.setPlaybackQualityRange('auto');
              } catch (_) {}
            }
          }
          if (typeof player.setPlaybackQuality === 'function') {
            player.setPlaybackQuality('default');
          }
          return;
        }

        var levels = [];
        if (typeof player.getAvailableQualityLevels === 'function') {
          levels = player.getAvailableQualityLevels() || [];
        }
        var chosen = pickClosestQuality(q, levels);
        if (typeof player.setPlaybackQualityRange === 'function') {
          player.setPlaybackQualityRange(chosen, chosen);
        }
        if (typeof player.setPlaybackQuality === 'function') {
          player.setPlaybackQuality(chosen);
        }
      } catch (_) {}
    };

    window.__ytmSetVideoQuality = function (q) {
      try {
        window.__ytmVideoQuality = q || 'auto';
        applyVideoQuality();
      } catch (_) {}
    };

    var lastReportedVideoId = '';
    var lastReportedListId = '';
    var lastReportedSec = -100;

    var reportTrack = function (force) {
      try {
        // Avoid overwriting saved resume position before the resume target is applied.
        if (window.__ytmResume && window.__ytmResume.active && !force) {
          return;
        }
        var t = readTrack();
        if (!t) return;
        if (t.videoId !== lastQualityVideoId) {
          lastQualityVideoId = t.videoId;
          applyVideoQuality();
        }
        var changed =
          force ||
          t.videoId !== lastReportedVideoId ||
          t.listId !== lastReportedListId ||
          Math.abs(t.timeSec - lastReportedSec) >= 5;
        if (!changed) return;

        lastReportedVideoId = t.videoId;
        lastReportedListId = t.listId;
        lastReportedSec = t.timeSec;
        post('state:track:' + t.videoId + '|' + t.listId + '|' + t.timeSec);
      } catch (_) {}
    };

    window.__ytmClearResume = function () {
      try {
        if (window.__ytmResume) {
          window.__ytmResume.active = false;
        }
      } catch (_) {}
    };

    var resumeSeeked = false;
    var applyResumeIfActive = function (video) {
      try {
        var r = window.__ytmResume;
        if (!r || !r.active || !video) return;

        if (!resumeSeeked && r.timeSec > 0 && Number.isFinite(video.duration) && video.duration > 1) {
          var target = Math.min(r.timeSec, Math.max(0, video.duration - 1));
          try {
            video.currentTime = target;
          } catch (_) {}
          resumeSeeked = true;
        }
        if (!video.paused) {
          video.pause();
        }
      } catch (_) {}
    };

    var initResumeGuards = function () {
      try {
        var r = window.__ytmResume;
        if (!r || !r.active) return;

        var clearOnGesture = function () {
          window.__ytmClearResume();
          document.removeEventListener('pointerdown', clearOnGesture, true);
          document.removeEventListener('keydown', clearOnGesture, true);
        };
        document.addEventListener('pointerdown', clearOnGesture, true);
        document.addEventListener('keydown', clearOnGesture, true);

        setTimeout(function () {
          try {
            clearOnGesture();
          } catch (_) {}
        }, 12000);
      } catch (_) {}
    };

    var boundVideo = null;
    var bindVideoEvents = function () {
      try {
        var video = getVideo();
        if (!video || video === boundVideo) return;
        boundVideo = video;

        var onStateEvent = function () {
          applyResumeIfActive(video);
          reportTrack(true);
        };

        video.addEventListener('loadedmetadata', function () {
          applyResumeIfActive(video);
          applyVideoQuality();
          setTimeout(applyVideoQuality, 1000);
        });
        video.addEventListener('canplay', function () {
          applyResumeIfActive(video);
        });
        video.addEventListener('playing', function () {
          applyResumeIfActive(video);
          applyVideoQuality();
          reportTrack(true);
        });
        video.addEventListener('pause', onStateEvent);
        video.addEventListener('seeked', onStateEvent);
        video.addEventListener('ended', onStateEvent);

        applyResumeIfActive(video);
      } catch (_) {}
    };

    initResumeGuards();

    var boot = function () {
      try {
        bindVideoEvents();
        window.addEventListener('pagehide', function () {
          reportTrack(true);
        });
        window.addEventListener('beforeunload', function () {
          reportTrack(true);
        });
        document.addEventListener('visibilitychange', function () {
          if (document.hidden) reportTrack(true);
        });

        setInterval(function () {
          try {
            bindVideoEvents();
            reportTrack(false);
          } catch (_) {}
        }, 5000);
      } catch (_) {}
    };

    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', boot, { once: true });
    } else {
      boot();
    }
  } catch (_) {}
})();
