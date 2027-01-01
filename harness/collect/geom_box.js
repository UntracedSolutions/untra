// Сборщик прямоугольников элементов (ADR 040, `./x geom box`): getBoundingClientRect каждого
// элемента документа в порядке обхода. Путь — индексы среди дочерних элементов от <html>, по нему
// сопоставляются стороны. Исполняется и в Chrome, и в untra на страницах harness/pages/geom/.
(() => {
  const els = [];
  const walk = (el, path) => {
    const r = el.getBoundingClientRect();
    els.push([path, el.localName, getComputedStyle(el).display, r.x, r.y, r.width, r.height]);
    for (let i = 0; i < el.children.length; i++) walk(el.children[i], `${path}/${i}`);
  };
  walk(document.documentElement, '0');
  return JSON.stringify({ view: [innerWidth, innerHeight, devicePixelRatio], elements: els });
})()
