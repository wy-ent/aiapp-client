// 「选择元素」拾取器：随 WebView 初始化脚本注入，每次导航都由 wry 重新执行一遍。
//
// 开关不在这里决定：Rust 侧用 evaluate_script 调 window.__aiappPicker.arm() /
// disarm()。装好之后监听器一直挂着，未进入拾取模式时一律直接返回，页面本身
// 感觉不到这段脚本存在。
//
// 选中的元素用 window.ipc.postMessage 回传（JSON 字符串）：{ kind: "pick",
// element: {...} }；在页面里按 Esc 退出则是 { kind: "cancel" }。
(function () {
  'use strict';
  // 同一张页面只装一份（脚本可能被重复注入）。
  if (window.__aiappPicker) return;

  var BOX_ID = '__aiapp_pick_box';
  var TAG_ID = '__aiapp_pick_tag';
  // 回传给模型的文字要短：可见文本与祖先链都只留开头。
  var TEXT_LIMIT = 40;
  var CLASS_LIMIT = 6;
  var ANCESTOR_LIMIT = 3;

  var armed = false;
  var hovered = null;
  var box = null;
  var tag = null;
  var frame = 0;

  function post(payload) {
    try {
      window.ipc.postMessage(JSON.stringify(payload));
    } catch (error) {
      // 没有 IPC 通道（脚本不是 wry 注入的）或页面正在卸载：无从补救，放弃。
    }
  }

  function classesOf(el) {
    var raw = typeof el.className === 'string' ? el.className : '';
    return raw.trim().split(/\s+/).filter(Boolean);
  }

  function escapeIdent(value) {
    // CSS.escape：类名里带冒号 / 斜杠（Tailwind、BEM 常见）时的正确转义。
    if (window.CSS && window.CSS.escape) return window.CSS.escape(value);
    return value.replace(/[^\w-]/g, '\\$&');
  }

  // 只用来给人 / 模型看的短名：`button.btn.primary`
  function describe(el) {
    var name = el.tagName.toLowerCase();
    var classes = classesOf(el).slice(0, 2);
    return classes.length ? name + '.' + classes.join('.') : name;
  }

  // 能定位到这一个元素的 CSS 选择器：有 id 用 id，否则一段带 :nth-of-type 的路径。
  function selectorFor(el) {
    if (el.id) return '#' + escapeIdent(el.id);
    var parts = [];
    var node = el;
    while (node && node.nodeType === 1 && node !== document.documentElement) {
      if (node.id) {
        parts.unshift('#' + escapeIdent(node.id));
        break;
      }
      var part = node.tagName.toLowerCase();
      var classes = classesOf(node).slice(0, 2);
      if (classes.length) part += '.' + classes.map(escapeIdent).join('.');
      var parent = node.parentElement;
      if (parent) {
        var same = [].filter.call(parent.children, function (child) {
          return child.tagName === node.tagName;
        });
        if (same.length > 1) part += ':nth-of-type(' + (same.indexOf(node) + 1) + ')';
      }
      parts.unshift(part);
      node = node.parentElement;
    }
    return parts.join(' > ');
  }

  function payloadFor(el) {
    var rect = el.getBoundingClientRect();
    var text = (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
    if (text.length > TEXT_LIMIT) text = text.slice(0, TEXT_LIMIT) + '…';
    var ancestors = [];
    var parent = el.parentElement;
    while (parent && parent !== document.documentElement && ancestors.length < ANCESTOR_LIMIT) {
      ancestors.push(describe(parent));
      parent = parent.parentElement;
    }
    return {
      selector: selectorFor(el),
      tag: el.tagName.toLowerCase(),
      id: el.id || '',
      classes: classesOf(el).slice(0, CLASS_LIMIT),
      text: text,
      x: Math.round(rect.left),
      y: Math.round(rect.top),
      width: Math.round(rect.width),
      height: Math.round(rect.height),
      ancestors: ancestors
    };
  }

  function ensureLayers() {
    if (box) return;
    box = document.createElement('div');
    box.id = BOX_ID;
    // 高亮层画在页面里，不是 GPUI 浮层：WebView 是原生子视图，GPUI 盖不住它。
    box.style.cssText = [
      'position:fixed',
      'left:0',
      'top:0',
      'z-index:2147483647',
      'pointer-events:none',
      'box-sizing:border-box',
      'border:2px solid #2563eb',
      'border-radius:3px',
      'background:rgba(37,99,235,.16)',
      'display:none'
    ].join(';');
    tag = document.createElement('div');
    tag.id = TAG_ID;
    tag.style.cssText = [
      'position:fixed',
      'left:0',
      'top:0',
      'z-index:2147483647',
      'pointer-events:none',
      'box-sizing:border-box',
      'max-width:320px',
      'overflow:hidden',
      'white-space:nowrap',
      'text-overflow:ellipsis',
      'padding:2px 6px',
      'border-radius:4px',
      'background:#2563eb',
      'color:#fff',
      'font:11px/16px -apple-system,BlinkMacSystemFont,"PingFang SC",sans-serif',
      'display:none'
    ].join(';');
    var host = document.body || document.documentElement;
    if (!host) return;
    host.appendChild(box);
    host.appendChild(tag);
  }

  function hide() {
    if (box) box.style.display = 'none';
    if (tag) tag.style.display = 'none';
  }

  // 每帧重算：页面滚动 / 缩放 / 窗口变化都会让元素的矩形跑掉。
  function place() {
    if (!armed || !hovered || !hovered.isConnected) {
      hide();
      return;
    }
    ensureLayers();
    if (!box || !tag) return;
    var rect = hovered.getBoundingClientRect();
    box.style.display = 'block';
    box.style.left = rect.left + 'px';
    box.style.top = rect.top + 'px';
    box.style.width = Math.max(rect.width, 1) + 'px';
    box.style.height = Math.max(rect.height, 1) + 'px';
    var label = describe(hovered);
    var text = (hovered.innerText || '').replace(/\s+/g, ' ').trim();
    if (text) label += '  ' + (text.length > 24 ? text.slice(0, 24) + '…' : text);
    tag.textContent = label;
    tag.style.display = 'block';
    // 上方放不下（贴着视口顶）就压到框下面。
    var labelTop = rect.top >= 24 ? rect.top - 22 : rect.bottom + 4;
    tag.style.left = Math.max(0, Math.min(rect.left, window.innerWidth - 160)) + 'px';
    tag.style.top = Math.max(0, labelTop) + 'px';
  }

  function tick() {
    frame = 0;
    if (!armed) return;
    place();
    frame = window.requestAnimationFrame(tick);
  }

  function startFrames() {
    if (!frame) frame = window.requestAnimationFrame(tick);
  }

  function stopFrames() {
    if (frame) {
      window.cancelAnimationFrame(frame);
      frame = 0;
    }
  }

  // 鼠标下面那个元素。composedPath 能穿进 shadow DOM，比 event.target 更准。
  function elementAt(event) {
    var node = null;
    if (typeof event.composedPath === 'function') {
      var path = event.composedPath();
      if (path && path.length) node = path[0];
    }
    if (!node) node = event.target;
    if (node && node.nodeType === 3) node = node.parentElement;
    if (!node || node.nodeType !== 1) return null;
    if (node.id === BOX_ID || node.id === TAG_ID) return null;
    return node;
  }

  function swallow(event) {
    event.preventDefault();
    event.stopPropagation();
    if (event.stopImmediatePropagation) event.stopImmediatePropagation();
  }

  function onMove(event) {
    if (!armed) return;
    var el = elementAt(event);
    if (!el || el === hovered) return;
    hovered = el;
    place();
  }

  // 页面自己的点击、按下都不该发生：捕获阶段拦住，选完页面保持原样。
  function onPress(event) {
    if (!armed) return;
    swallow(event);
  }

  function onClick(event) {
    if (!armed) return;
    swallow(event);
    var el = elementAt(event) || hovered;
    if (!el) return;
    hovered = null;
    disarm();
    post({ kind: 'pick', element: payloadFor(el) });
  }

  function onKeyDown(event) {
    if (!armed || event.key !== 'Escape') return;
    swallow(event);
    hovered = null;
    disarm();
    post({ kind: 'cancel' });
  }

  document.addEventListener('mousemove', onMove, true);
  document.addEventListener('mousedown', onPress, true);
  document.addEventListener('mouseup', onPress, true);
  document.addEventListener('pointerdown', onPress, true);
  document.addEventListener('pointerup', onPress, true);
  document.addEventListener('click', onClick, true);
  document.addEventListener('dblclick', onPress, true);
  document.addEventListener('keydown', onKeyDown, true);

  function arm() {
    if (armed) return;
    armed = true;
    ensureLayers();
    if (document.documentElement) {
      document.documentElement.style.cursor = 'crosshair';
    }
    startFrames();
  }

  function disarm() {
    if (!armed) return;
    armed = false;
    hovered = null;
    stopFrames();
    hide();
    if (document.documentElement) {
      document.documentElement.style.cursor = '';
    }
  }

  window.__aiappPicker = { arm: arm, disarm: disarm, armed: function () { return armed; } };
})();
