// Сборщик геометрии текста (ADR 040, `./x geom text`): ширины и высоты строк в одну строку.
// Исполняется и в Chrome, и в untra; корпус построен здесь же, страница не важна.
(() => {
  const fams = ['DejaVu Sans', 'DejaVu Serif', 'DejaVu Sans Mono', 'Ubuntu', 'Ubuntu Mono', 'sans-serif', 'serif', 'monospace'];
  const strs = [
    'Hello, world', 'The quick brown fox jumps over the lazy dog', 'AVATAR To Wa Ty', 'ffi fl office affluent',
    '0123456789', 'Съешь же ещё этих мягких французских булок', 'iiiiiiiiii', 'WWWWWWWWWW', 'a b  c', '½ € ™ — «»',
  ];
  const styles = [['16px', '400', 'normal'], ['13px', '400', 'normal'], ['23.5px', '700', 'normal'], ['16px', '400', 'italic']];
  const root = document.createElement('div');
  root.style.cssText = 'position:absolute;left:0;top:0;width:10000px';
  document.body.appendChild(root);
  const cells = [];
  for (const f of fams) for (const [size, weight, style] of styles) for (const s of strs) {
    const d = document.createElement('div');
    const sp = document.createElement('span');
    sp.style.cssText = `font-family:'${f}';font-size:${size};font-weight:${weight};font-style:${style};white-space:pre;line-height:normal`;
    if (['sans-serif', 'serif', 'monospace'].includes(f)) sp.style.fontFamily = f;
    sp.textContent = s;
    d.appendChild(sp);
    root.appendChild(d);
    cells.push([`${f}|${size}|${weight}|${style}|${s}`, sp]);
  }
  const items = {};
  for (const [k, sp] of cells) {
    const r = sp.getBoundingClientRect();
    items[k] = [r.width, r.height];
  }
  root.remove();
  return JSON.stringify({ items });
})()
