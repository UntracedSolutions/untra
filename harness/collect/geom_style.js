// Сборщик вычисленных стилей элементов для разбора расхождений geom (`./x geom why`): тот же обход и
// те же пути, что у geom_box.js, по каждому элементу — значения getComputedStyle из списка `props`.
// Исполняется и в Chrome (эталон geom-style.json), и в untra на страницах harness/pages/geom/.
(() => {
  const props = [
    'display', 'position', 'float', 'width', 'height',
    'margin-top', 'margin-right', 'margin-bottom', 'margin-left',
    'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
    'border-top-width', 'border-right-width', 'border-bottom-width', 'border-left-width',
    'font-size', 'font-family', 'line-height', 'box-sizing', 'writing-mode',
    'overflow-x', 'overflow-y', 'white-space', 'transform',
  ];
  const els = [];
  const walk = (el, path) => {
    const cs = getComputedStyle(el);
    els.push([path, el.localName, props.map((p) => cs.getPropertyValue(p))]);
    for (let i = 0; i < el.children.length; i++) walk(el.children[i], `${path}/${i}`);
  };
  walk(document.documentElement, '0');
  return JSON.stringify({ props, elements: els });
})()
