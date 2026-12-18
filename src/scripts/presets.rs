//! Built-in Steam userscripts authored and maintained by Baozi.
//!
//! Only three focused, self-contained scripts are bundled by default:
//! 1. `Steam 跳过年龄验证` (`builtin-age-gate-bypass`)
//! 2. `Steam 创意工坊大图修复` (`builtin-workshop-image-repair`)
//! 3. `Steam 自动探索队列` (`builtin-auto-discovery-queue`)

use super::{UserScript, parse_userscript};

const PRESET_AGE_GATE_BYPASS: &str = r##"// ==UserScript==
// @name         Steam 跳过年龄验证
// @namespace    https://github.com/Summe-rsnow/Baozi
// @version      1.0.0
// @description  自动写入成年出生日期与成熟内容 Cookie，并自动确认 Steam 商店及社区的年龄验证拦截页
// @author       Baozi
// @match        *://store.steampowered.com/agecheck/*
// @match        *://store.steampowered.com/app/*
// @match        *://steamcommunity.com/app/*
// @match        *://steamcommunity.com/sharedfiles/filedetails*
// @match        *://steamcommunity.com/workshop/filedetails*
// @grant        none
// @run-at       document-start
// ==/UserScript==

(function() {
  'use strict';

  var BIRTH_TIME = '568022401';
  var AGE_CHECK_VALUE = '1-0-1988';
  var MAX_AGE = '31536000';
  var clickedOnce = false;

  function writeAgeCookies() {
    var host = (window.location.hostname || '').toLowerCase();
    var domains = [''];
    if (host.endsWith('steampowered.com')) {
      domains.push('; domain=.steampowered.com');
    } else if (host.endsWith('steamcommunity.com')) {
      domains.push('; domain=.steamcommunity.com');
    }

    var pairs = [
      ['birthtime', BIRTH_TIME],
      ['lastagecheckage', AGE_CHECK_VALUE],
      ['wants_mature_content', '1'],
      ['mature_content', '1']
    ];

    var secure = window.location.protocol === 'https:' ? '; Secure' : '';
    for (var d = 0; d < domains.length; d++) {
      for (var i = 0; i < pairs.length; i++) {
        try {
          document.cookie =
            pairs[i][0] + '=' + pairs[i][1] +
            '; path=/; max-age=' + MAX_AGE +
            domains[d] + '; SameSite=Lax' + secure;
        } catch (_) {}
      }
    }
  }

  function canAutoSubmitCurrentPath() {
    try {
      var key = 'baozi_age_bypass_' + window.location.pathname;
      var count = parseInt(sessionStorage.getItem(key) || '0', 10) || 0;
      if (count >= 2) return false;
      sessionStorage.setItem(key, String(count + 1));
      return true;
    } catch (_) {
      return true;
    }
  }

  function tryPassAgeGate() {
    if (clickedOnce) return;

    var daySel = document.getElementById('ageDay');
    var monthSel = document.getElementById('ageMonth');
    var yearSel = document.getElementById('ageYear');
    if (daySel && !daySel.value) daySel.value = '1';
    if (monthSel && !monthSel.value) monthSel.value = 'January';
    if (yearSel) yearSel.value = '1990';

    var path = window.location.pathname || '';
    var isAgeCheckPage = path.indexOf('/agecheck/') !== -1;

    var confirmBtn =
      document.getElementById('view_product_page_btn') ||
      document.getElementById('accept_mature_content') ||
      document.querySelector('#app_agegate a.btnv6_blue_hoverfade') ||
      document.querySelector('.agegate_text_container a.btnv6_blue_hoverfade') ||
      document.querySelector('.contentcheck_desc_ctn .btn_blue_steamui') ||
      document.querySelector('a[onclick*="Proceed"]');

    if (isAgeCheckPage && typeof window.ViewProductPage === 'function') {
      if (!canAutoSubmitCurrentPath()) return;
      clickedOnce = true;
      setTimeout(function() {
        try { window.ViewProductPage(); } catch (_) {
          if (confirmBtn) {
            try { confirmBtn.click(); } catch (__) {}
          }
        }
      }, 80);
      return;
    }

    if (confirmBtn && (isAgeCheckPage || document.getElementById('app_agegate') || document.getElementById('agecheck_form'))) {
      if (!canAutoSubmitCurrentPath()) return;
      clickedOnce = true;
      setTimeout(function() {
        try { confirmBtn.click(); } catch (_) {}
      }, 100);
    }
  }

  writeAgeCookies();

  function startObservers() {
    tryPassAgeGate();
    if (typeof MutationObserver === 'function' && document.documentElement) {
      var observer = new MutationObserver(function() {
        if (clickedOnce) {
          observer.disconnect();
          return;
        }
        tryPassAgeGate();
      });
      observer.observe(document.documentElement, { childList: true, subtree: true });
      setTimeout(function() { observer.disconnect(); }, 5000);
    }
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObservers, { once: true });
  } else {
    startObservers();
  }
})();
"##;

const PRESET_WORKSHOP_IMAGE_REPAIR: &str = r##"// ==UserScript==
// @name         Steam 创意工坊大图修复
// @namespace    https://github.com/Summe-rsnow/Baozi
// @version      1.0.0
// @description  解除因外部视频脚本阻塞导致的创意工坊预览轮播空白，修复大图加载、切换与放大预览
// @author       Baozi
// @match        *://steamcommunity.com/sharedfiles/filedetails*
// @match        *://steamcommunity.com/workshop/filedetails*
// @grant        GM_addStyle
// @run-at       document-end
// ==/UserScript==

(function() {
  'use strict';

  var ytTriggered = false;

  GM_addStyle([
    '.workshopItemPreviewArea #previewImageMain, .workshopItemPreviewArea #previewImage { display: block !important; visibility: visible !important; opacity: 1 !important; max-width: 100%; height: auto; }',
    '#highlight_player_area .highlight_player_item.baozi-shot-active { display: block !important; visibility: visible !important; opacity: 1 !important; }',
    '#highlight_player_area .highlight_player_item.baozi-shot-active img { display: block !important; visibility: visible !important; opacity: 1 !important; max-width: 100%; height: auto; margin: 0 auto; }'
  ].join('\n'));

  function hydrateImage(img) {
    if (!img) return;
    if (img.dataset && img.dataset.src && (!img.src || img.src.indexOf('trans.gif') !== -1)) {
      img.src = img.dataset.src;
    }
    img.style.visibility = 'visible';
    img.style.opacity = '1';

    if (!img.dataset.baoziErrBound) {
      img.dataset.baoziErrBound = '1';
      img.addEventListener('error', function() {
        if (img.dataset.baoziRetried) return;
        img.dataset.baoziRetried = '1';
        var rawSrc = img.getAttribute('src') || '';
        if (!rawSrc) return;
        try {
          var parsed = new URL(rawSrc, window.location.href);
          parsed.searchParams.set('_baozi_r', '1');
          img.src = parsed.toString();
        } catch (_) {}
      });
    }
  }

  function activateShotItem(playerArea, targetItem, activeThumb) {
    if (!playerArea || !targetItem) return;
    var allItems = playerArea.querySelectorAll('.highlight_player_item');
    for (var i = 0; i < allItems.length; i++) {
      allItems[i].classList.remove('baozi-shot-active');
      allItems[i].style.display = 'none';
    }
    targetItem.classList.add('baozi-shot-active');
    targetItem.style.display = 'block';
    targetItem.style.opacity = '1';

    var imgs = targetItem.querySelectorAll('img');
    for (var j = 0; j < imgs.length; j++) {
      hydrateImage(imgs[j]);
    }

    if (activeThumb) {
      var allThumbs = document.querySelectorAll('.highlight_strip_item');
      for (var k = 0; k < allThumbs.length; k++) {
        allThumbs[k].classList.remove('focus');
      }
      activeThumb.classList.add('focus');
    }
  }

  function repairWorkshopPreview() {
    // 1. Unblock Steam's HighlightPlayer when YouTube iframe API cannot load in China
    if (!ytTriggered && typeof window.onYouTubeIframeAPIReady === 'function') {
      ytTriggered = true;
      try { window.onYouTubeIframeAPIReady(); } catch (_) {}
    }

    // 2. Ensure single-image preview works cleanly
    var mainImgs = document.querySelectorAll('#previewImageMain, #previewImage, .workshopItemPreviewImageMain img');
    for (var m = 0; m < mainImgs.length; m++) {
      hydrateImage(mainImgs[m]);
    }

    // 3. Ensure multi-screenshot highlight carousel shows a valid screenshot and switches on click
    var playerArea = document.getElementById('highlight_player_area');
    if (!playerArea) return;

    var shotItems = playerArea.querySelectorAll('.highlight_player_item.highlight_screenshot');
    for (var s = 0; s < shotItems.length; s++) {
      var nestedImgs = shotItems[s].querySelectorAll('img');
      for (var n = 0; n < nestedImgs.length; n++) {
        hydrateImage(nestedImgs[n]);
      }
    }

    var allItems = playerArea.querySelectorAll('.highlight_player_item');
    var hasVisibleItem = false;
    for (var i = 0; i < allItems.length; i++) {
      var style = window.getComputedStyle(allItems[i]);
      if (style.display !== 'none' && style.visibility !== 'hidden' && allItems[i].offsetHeight > 20) {
        // If only a blocked YouTube placeholder is visible, still prefer showing the first screenshot
        var isMovie = allItems[i].classList.contains('highlight_movie');
        if (!isMovie) {
          hasVisibleItem = true;
          break;
        }
      }
    }

    if (!hasVisibleItem && shotItems.length > 0) {
      var firstThumb = document.querySelector('.highlight_strip_item.highlight_strip_screenshot');
      activateShotItem(playerArea, shotItems[0], firstThumb);
    }

    var thumbs = document.querySelectorAll('.highlight_strip_item.highlight_strip_screenshot');
    for (var t = 0; t < thumbs.length; t++) {
      (function(thumb) {
        if (thumb.dataset.baoziThumbBound) return;
        thumb.dataset.baoziThumbBound = '1';
        thumb.addEventListener('click', function() {
          var idMatch = (thumb.id || '').match(/thumb_screenshot_(.+)$/);
          if (!idMatch) return;
          var targetItem = document.getElementById('highlight_screenshot_' + idMatch[1]);
          if (targetItem) {
            activateShotItem(playerArea, targetItem, thumb);
          }
        });
      })(thumbs[t]);
    }
  }

  repairWorkshopPreview();
  window.addEventListener('load', repairWorkshopPreview, { once: true });
  setTimeout(repairWorkshopPreview, 400);
  setTimeout(repairWorkshopPreview, 1200);

  if (typeof MutationObserver === 'function' && document.body) {
    var mo = new MutationObserver(function() {
      repairWorkshopPreview();
    });
    mo.observe(document.body, { childList: true, subtree: true });
    setTimeout(function() { mo.disconnect(); }, 6000);
  }
})();
"##;

const PRESET_AUTO_DISCOVERY_QUEUE: &str = r##"// ==UserScript==
// @name         Steam 自动探索队列
// @namespace    https://github.com/Summe-rsnow/Baozi
// @version      1.0.0
// @description  快速并行完成 3 轮 Steam 探索队列（兼容新版商店首页与探索页，无需刷新页面）
// @author       Baozi
// @match        *://store.steampowered.com/
// @match        *://store.steampowered.com/?*
// @match        *://store.steampowered.com/explore*
// @grant        GM_addStyle
// @run-at       document-end
// ==/UserScript==

(function() {
  'use strict';

  var DEFAULT_ROUNDS = 3;

  function getSessionId() {
    if (typeof window.g_sessionID === 'string' && window.g_sessionID) {
      return window.g_sessionID;
    }
    var m = document.cookie.match(/(?:^|;\s*)sessionid=([^;]+)/);
    return m ? decodeURIComponent(m[1]) : '';
  }

  function postForm(url, params, signal) {
    var body = new URLSearchParams(params).toString();
    return fetch(url, {
      method: 'POST',
      credentials: 'include',
      signal: signal,
      headers: {
        'Content-Type': 'application/x-www-form-urlencoded; charset=UTF-8',
        'X-Requested-With': 'XMLHttpRequest'
      },
      body: body
    });
  }

  function createProgressModal(onStop) {
    var old = document.getElementById('baozi-queue-modal');
    if (old) old.remove();

    var overlay = document.createElement('div');
    overlay.id = 'baozi-queue-modal';
    overlay.innerHTML =
      '<div class="baozi-q-card">' +
        '<div class="baozi-q-title">Steam 快速自动探索队列</div>' +
        '<div class="baozi-q-progress-track"><div class="baozi-q-progress-bar" id="baoziQBar"></div></div>' +
        '<div class="baozi-q-msg" id="baoziQStatus">正在初始化…</div>' +
        '<div class="baozi-q-actions">' +
          '<button type="button" class="baozi-q-btn" id="baoziQStopBtn">停止</button>' +
        '</div>' +
      '</div>';
    document.body.appendChild(overlay);

    var stopBtn = document.getElementById('baoziQStopBtn');
    if (stopBtn) {
      stopBtn.addEventListener('click', function() {
        onStop();
        overlay.remove();
      });
    }

    return {
      update: function(pct, msg) {
        var bar = document.getElementById('baoziQBar');
        if (bar) bar.style.width = Math.max(0, Math.min(100, pct)) + '%';
        var el = document.getElementById('baoziQStatus');
        if (el) el.textContent = msg;
      },
      done: function(pct, msg) {
        var bar = document.getElementById('baoziQBar');
        if (bar) bar.style.width = Math.max(0, Math.min(100, pct)) + '%';
        var el = document.getElementById('baoziQStatus');
        if (el) el.textContent = msg;
        var btn = document.getElementById('baoziQStopBtn');
        if (btn) btn.textContent = '关闭';
      }
    };
  }

  async function runFastDiscoveryQueue(totalRounds) {
    var sessionId = getSessionId();
    if (!sessionId) {
      var warn = createProgressModal(function() {});
      warn.done(0, '未检测到 Steam 登录会话（sessionid），请先登录账号后再试。');
      return;
    }

    var stopped = false;
    var controller = typeof AbortController === 'function' ? new AbortController() : null;
    var modal = createProgressModal(function() {
      stopped = true;
      if (controller) {
        try { controller.abort(); } catch (_) {}
      }
    });

    var totalCleared = 0;

    try {
      for (var round = 1; round <= totalRounds && !stopped; round++) {
        modal.update(((round - 1) / totalRounds) * 100, '正在生成第 ' + round + ' / ' + totalRounds + ' 轮队列…');

        var genRes = await postForm(
          '/explore/generatenewdiscoveryqueue',
          { sessionid: sessionId, queuetype: '0' },
          controller ? controller.signal : undefined
        );
        if (!genRes.ok) {
          throw new Error('生成队列失败（HTTP ' + genRes.status + '）');
        }

        var data = await genRes.json();
        var appids = (data && Array.isArray(data.queue)) ? data.queue.slice() : [];
        if (!appids.length) {
          modal.done(100, '没有更多可探索队列（已完成 ' + (round - 1) + ' 轮，共 ' + totalCleared + ' 款）。');
          return;
        }

        var finishedInRound = 0;
        modal.update(
          ((round - 1) / totalRounds) * 100,
          '第 ' + round + ' / ' + totalRounds + ' 轮并行探索中（0 / ' + appids.length + '）…'
        );

        // Original fast pattern: fire all queue clear POSTs in parallel per round
        await Promise.all(appids.map(function(appid) {
          return postForm(
            '/app/10',
            {
              sessionid: sessionId,
              appid_to_clear_from_queue: String(appid)
            },
            controller ? controller.signal : undefined
          ).then(function(res) {
            if (!res.ok) {
              throw new Error('清除队列条目失败（HTTP ' + res.status + '）');
            }
            finishedInRound += 1;
            totalCleared += 1;
            var pct = (((round - 1) + (finishedInRound / appids.length)) / totalRounds) * 100;
            modal.update(
              pct,
              '第 ' + round + ' / ' + totalRounds + ' 轮并行探索中（' + finishedInRound + ' / ' + appids.length + '）…'
            );
          });
        }));
      }

      if (!stopped) {
        modal.done(100, '已完成全部 ' + totalRounds + ' 轮探索队列（共 ' + totalCleared + ' 款商品）！');
      }
    } catch (err) {
      if (!stopped) {
        modal.done(0, '探索出错：' + (err && err.message ? err.message : String(err)));
      }
    }
  }

  function injectQueueButton() {
    if (!document.body || document.getElementById('baozi-auto-queue-btn')) return;
    var path = window.location.pathname || '/';
    if (path !== '/' && path.indexOf('/explore') !== 0) return;

    GM_addStyle([
      '#baozi-auto-queue-btn { position: fixed; left: 18px; bottom: 20px; z-index: 99999; display: inline-flex; align-items: center; gap: 6px; padding: 8px 14px; border-radius: 6px; font-size: 13px; font-weight: 500; color: #ffffff !important; background: linear-gradient(90deg, #47bfff 0%, #1a44c2 100%); border: 1px solid rgba(255,255,255,0.22); box-shadow: 0 4px 14px rgba(0,0,0,0.4); cursor: pointer; }',
      '#baozi-auto-queue-btn:hover { filter: brightness(1.1); }',
      '#baozi-queue-modal { position: fixed; inset: 0; z-index: 100000; display: flex; align-items: center; justify-content: center; background: rgba(0,0,0,0.62); }',
      '.baozi-q-card { width: 350px; max-width: 90vw; padding: 18px 20px; border-radius: 10px; background: #1b2838; color: #c7d5e0; border: 1px solid rgba(103,193,245,0.35); box-shadow: 0 14px 36px rgba(0,0,0,0.55); font-family: system-ui, -apple-system, sans-serif; }',
      '.baozi-q-title { font-size: 15px; font-weight: 600; color: #ffffff; margin-bottom: 12px; }',
      '.baozi-q-progress-track { width: 100%; height: 6px; border-radius: 999px; background: rgba(255,255,255,0.1); overflow: hidden; margin-bottom: 10px; }',
      '.baozi-q-progress-bar { width: 0%; height: 100%; background: linear-gradient(90deg, #66c0f4 0%, #47bfff 100%); transition: width 0.15s ease; }',
      '.baozi-q-msg { font-size: 13px; line-height: 1.5; color: #c7d5e0; margin-bottom: 16px; }',
      '.baozi-q-actions { display: flex; justify-content: flex-end; }',
      '.baozi-q-btn { padding: 6px 14px; border-radius: 5px; border: 1px solid rgba(103,193,245,0.35); background: #2a475e; color: #ffffff; font-size: 12px; cursor: pointer; }',
      '.baozi-q-btn:hover { background: #3b6280; }'
    ].join('\n'));

    var btn = document.createElement('button');
    btn.id = 'baozi-auto-queue-btn';
    btn.type = 'button';
    btn.textContent = '自动探索 ' + DEFAULT_ROUNDS + ' 次队列';
    btn.addEventListener('click', function() {
      runFastDiscoveryQueue(DEFAULT_ROUNDS);
    });
    document.body.appendChild(btn);
  }

  injectQueueButton();
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', injectQueueButton);
  }
  setTimeout(injectQueueButton, 500);
})();
"##;

/// Returns the 3 built-in, Baozi-authored Steam userscripts.
pub fn built_in_steam_scripts() -> Vec<UserScript> {
    let presets = [
        ("builtin-age-gate-bypass", PRESET_AGE_GATE_BYPASS),
        (
            "builtin-workshop-image-repair",
            PRESET_WORKSHOP_IMAGE_REPAIR,
        ),
        ("builtin-auto-discovery-queue", PRESET_AUTO_DISCOVERY_QUEUE),
    ];

    presets
        .into_iter()
        .filter_map(|(id, src)| parse_userscript(src, Some(id.to_string()), true).ok())
        .collect()
}
