// Урезание страницы для минимизатора `./x geom min`: исходный HTML разбирается DOMParser'ом Chrome,
// узлы нумеруются в порядке дерева (элементы, непустой текст, комментарии; пробельный текст не
// считается), правила CSS — по элементам <style> в порядке документа.
// a.mode 'list' — {nodes: [[родитель, вид, подпись]], styles: [число правил], target, protect};
// a.mode 'cut' — убирает узлы a.nodes и правила a.rules ([стиль, правило]), возвращает
// {html, path}: сериализацию и путь цели (индексы детей от <html>, как в geom_box.js).
(a) => {
  const doc = new DOMParser().parseFromString(a.html, 'text/html');
  const nodes = [];
  const index = new Map();
  const tw = doc.createTreeWalker(doc.documentElement, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT | NodeFilter.SHOW_COMMENT);
  for (let n = tw.currentNode; n; n = tw.nextNode()) {
    if (n.nodeType === Node.TEXT_NODE && !n.data.trim()) continue;
    index.set(n, nodes.length);
    nodes.push(n);
  }
  let target = null;
  if (a.target.sel !== undefined) {
    target = doc.querySelector(a.target.sel);
  } else {
    target = doc.documentElement;
    for (const i of a.target.path.split('/').slice(1)) target = target && target.children[Number(i)];
  }
  const styles = [...doc.querySelectorAll('style')];
  const parse = (st) => {
    const sh = new CSSStyleSheet();
    try { sh.replaceSync(st.textContent); } catch (e) { return []; }
    return [...sh.cssRules].map((r) => r.cssText);
  };
  if (a.mode === 'list') {
    const protect = [];
    for (let n = target; n; n = n.parentElement) protect.push(index.get(n));
    const label = (n) => n.nodeType === Node.ELEMENT_NODE ? n.localName : n.nodeType === Node.TEXT_NODE ? '#text' : '#comment';
    return JSON.stringify({
      nodes: nodes.map((n) => [n.parentNode && index.has(n.parentNode) ? index.get(n.parentNode) : -1, label(n)]),
      styles: styles.map((st) => parse(st).length),
      target: target ? index.get(target) : null,
      protect,
    });
  }
  const cut = new Map();
  for (const [s, r] of a.rules) {
    if (!cut.has(s)) cut.set(s, new Set());
    cut.get(s).add(r);
  }
  for (const [s, rs] of cut) {
    const st = styles[s];
    if (st) st.textContent = '\n' + parse(st).filter((_, i) => !rs.has(i)).join('\n') + '\n';
  }
  for (const i of a.nodes) nodes[i] && nodes[i].remove();
  let path = null;
  if (target && target.isConnected) {
    const p = [];
    for (let n = target; n !== doc.documentElement; n = n.parentElement) p.unshift([...n.parentElement.children].indexOf(n));
    path = ['0', ...p].join('/');
  }
  const dt = doc.doctype;
  const head = dt ? `<!DOCTYPE ${dt.name}${dt.publicId ? ` PUBLIC "${dt.publicId}"` : ''}${dt.systemId ? ` "${dt.systemId}"` : ''}>\n` : '';
  return JSON.stringify({ html: head + doc.documentElement.outerHTML + '\n', path });
}
