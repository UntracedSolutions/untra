function (spec) {
  var round = function (v) { return Math.round(v * 100) / 100; };
  var fail = function (e) { return 'throw: ' + String(e && e.message || e).slice(0, 160); };
  var out = { sel: {}, js: {} };
  spec.sels.forEach(function (s) {
    var list;
    try { list = document.querySelectorAll(s); } catch (e) { out.sel[s] = { error: fail(e) }; return; }
    var items = [];
    for (var i = 0; i < list.length && i < 8; i++) {
      var item = {};
      try {
        var r = list[i].getBoundingClientRect();
        item.rect = [r.x, r.y, r.width, r.height].map(round);
      } catch (e) { item.rect_error = fail(e); }
      item.style = {};
      spec.styles.forEach(function (p) {
        try { item.style[p] = String(getComputedStyle(list[i]).getPropertyValue(p)); } catch (e) { item.style[p] = fail(e); }
      });
      items.push(item);
    }
    out.sel[s] = { count: list.length, items: items };
  });
  spec.js.forEach(function (j) {
    try { out.js[j] = String((0, eval)(j)); } catch (e) { out.js[j] = fail(e); }
  });
  return out;
}
