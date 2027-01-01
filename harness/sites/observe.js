function (sels, scenario) {
  var waitFor = function (cond, ms) {
    return new Promise(function (resolve) {
      var t0 = Date.now();
      (function poll() {
        var v = null;
        try { v = cond(); } catch (e) {}
        if (v) { resolve(v); return; }
        if (Date.now() - t0 > ms) { resolve(false); return; }
        setTimeout(poll, 50);
      })();
    });
  };
  var rects = {};
  sels.forEach(function (s) {
    var el = null;
    try { el = document.querySelector(s); } catch (e) {}
    if (!el) { rects[s] = null; return; }
    var r = el.getBoundingClientRect();
    rects[s] = [r.left, r.top, r.width, r.height].map(function (v) { return Math.round(v * 100) / 100; });
  });
  var nodes = document.getElementsByTagName('*').length;
  var title = document.title;
  var links = [];
  Array.prototype.forEach.call(document.querySelectorAll('link[rel~=icon],link[rel~=apple-touch-icon],link[rel~=manifest],link[rel~=search]'), function (l) { if (l.href) links.push(l.href); });
  var view = [window.innerWidth, window.innerHeight, window.devicePixelRatio, screen.width, screen.height, navigator.language, Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.platform, navigator.userAgent, navigator.languages.join(',')];
  var url = location.href;
  return Promise.resolve().then(function () { return scenario(waitFor); }).then(
    function (r) { return r === true ? 'ok' : 'условие не выполнено'; },
    function (e) { return 'исключение: ' + String(e && e.message || e).slice(0, 120); }
  ).then(function (res) {
    return JSON.stringify({ nodes: nodes, title: title, rects: rects, scenario: res, url: url, view: view, links: links });
  });
}
