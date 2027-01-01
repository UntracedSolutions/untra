// Вторая часть сбора: исполняется после выдачи разрешения localFonts через CDP (иначе разрешение
// `local-fonts` в разделе `permissions` изменилось бы). Возвращает локальные шрифты и список
// тестовых узлов; платформенные шрифты по узлам запрашивает сборщик через CSS.getPlatformFontsForNode.
(async () => {
  const lt = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
  let local;
  try {
    const list = await queryLocalFonts();
    local = list
      .map((f) => ({ family: f.family, fullName: f.fullName, postscriptName: f.postscriptName, style: f.style }))
      .sort((a, b) => lt(a.family, b.family) || lt(a.postscriptName, b.postscriptName) || lt(a.fullName, b.fullName) || lt(a.style, b.style));
  } catch (e) {
    local = { error: String((e && e.name) || e) };
  }
  const families = [null, 'serif', 'sans-serif', 'monospace', 'cursive', 'fantasy', 'system-ui', 'ui-serif',
    'ui-sans-serif', 'ui-monospace', 'ui-rounded', 'math', 'emoji', 'fangsong'];
  const samples = {
    latin: 'Hamburgefonstiv', cyrillic: 'Привет мир', greek: 'Γειά σου', emoji: '\u{1F600}', han: '漢字',
    kana: 'ひらがな', hangul: '한글', arabic: 'مرحبا', hebrew: 'שלום', devanagari: 'नमस्ते', thai: 'สวัสดี',
  };
  const box = document.createElement('div');
  document.body.appendChild(box);
  const probes = [];
  families.forEach((f, i) => {
    for (const [name, text] of Object.entries(samples)) {
      const d = document.createElement('div');
      d.id = `probe-${i}-${name}`;
      if (f !== null) d.style.fontFamily = f;
      d.textContent = text;
      box.appendChild(d);
      probes.push({ id: d.id, family: f === null ? '(default)' : f, sample: name });
    }
  });
  // Пробы запасных шрифтов (n/collect-fallback): по одному характерному знаку блока или письменности, чтобы
  // снять, какой шрифт Chrome берёт на узел, и сверить с таблицами `font_fallback_win.cc` (GetFontBasedOnUnicodeBlock,
  // kScriptToFontFamilies). Ключ — `block:<имя блока ICU>`, `script:<письменность>`, `plane:U+<код>`, `char:U+<код>`.
  const extra = [
    // блоки GetFontBasedOnUnicodeBlock
    ['block:Arrows', '\u2190'], ['block:Mathematical_Operators', '\u2200'],
    ['block:Miscellaneous_Technical', '\u2318'], ['block:Geometric_Shapes', '\u25A0'],
    ['block:Miscellaneous_Symbols', '\u2603'], ['block:Dingbats', '\u2702'],
    // Emoticons: U+1F60A в текстовой подаче (VS15), U+263A без VS16 и с U+FE0E, как в задании
    ['block:Emoticons', '\u{1F60A}\uFE0E'], ['char:U+263A', '\u263A'], ['char:U+263A+FE0E', '\u263A\uFE0E'],
    ['block:Enclosed_Alphanumeric_Supplement', '\u{1F170}'], ['block:Playing_Cards', '\u{1F0A1}'],
    ['block:Miscellaneous_Symbols_And_Arrows', '\u2B50'], ['block:Miscellaneous_Symbols_And_Pictographs', '\u{1F300}'],
    ['block:Transport_And_Map_Symbols', '\u{1F680}'], ['block:Alchemical_Symbols', '\u{1F700}'],
    ['block:Miscellaneous_Mathematical_Symbols_A', '\u27C0'], ['block:Supplemental_Arrows_A', '\u27F5'],
    ['block:Supplemental_Arrows_B', '\u2900'], ['block:Miscellaneous_Mathematical_Symbols_B', '\u2980'],
    ['block:Supplemental_Mathematical_Operators', '\u2A00'], ['block:Mathematical_Alphanumeric_Symbols', '\u{1D400}'],
    ['block:Arabic_Mathematical_Alphabetic_Symbols', '\u{1EE00}'], ['block:Geometric_Shapes_Extended', '\u{1F780}'],
    // письменности kScriptToFontFamilies: первая буква алфавита
    ['script:bengali', '\u0995'], ['script:tamil', '\u0BA4'], ['script:telugu', '\u0C24'],
    ['script:gujarati', '\u0A97'], ['script:gurmukhi', '\u0A17'], ['script:kannada', '\u0C95'],
    ['script:malayalam', '\u0D2E'], ['script:sinhala', '\u0DC3'], ['script:khmer', '\u1780'],
    ['script:lao', '\u0E81'], ['script:tibetan', '\u0F40'], ['script:myanmar', '\u1000'],
    ['script:georgian', '\u10D0'], ['script:armenian', '\u0531'], ['script:ethiopic', '\u12A0'],
    ['script:syriac', '\u0710'], ['script:thaana', '\u0780'],
    // плоскости 1-3: готика (блок Gothic), первый знак CJK Ext B и Ext G
    ['plane:U+10330', '\u{10330}'], ['plane:U+20000', '\u{20000}'], ['plane:U+30000', '\u{30000}'],
  ];
  // han, kana, hangul с явным языком: Blink выбирает по нему шрифт CJK (узел без lang остаётся пробой выше)
  const langs = { Jpan: 'ja', Kore: 'ko', Hans: 'zh-Hans', Hant: 'zh-Hant' };
  for (const name of ['han', 'kana', 'hangul']) {
    for (const [suffix, lang] of Object.entries(langs)) extra.push([`${name}:${suffix}`, samples[name], lang]);
  }
  families.forEach((f, i) => {
    extra.forEach(([name, text, lang], k) => {
      const d = document.createElement('div');
      d.id = `probe-${i}-x${k}`;
      if (f !== null) d.style.fontFamily = f;
      if (lang) d.lang = lang;
      d.textContent = text;
      box.appendChild(d);
      probes.push({ id: d.id, family: f === null ? '(default)' : f, sample: name });
    });
  });
  const size = (css) => {
    const d = document.createElement('div');
    if (css) d.style.cssText = css;
    d.textContent = 'x';
    box.appendChild(d);
    return parseFloat(getComputedStyle(d).fontSize);
  };
  // Настройка «стандартный шрифт» Chrome: страница видит её как вычисленный font-family корня без авторских
  // стилей. Настройки serif/sans-serif/monospace страница не видит (generic остаётся ключевым словом).
  const standard = getComputedStyle(document.documentElement).fontFamily;
  // Проба lineGap (n/collect-linegap): высота блока с `line-height: normal` (ascent+descent+lineGap) и высота
  // span внутри (ascent+descent) для семейство × размер; разность даёт lineGap одним замером. Одно имя семейства
  // без запасного списка; числа как отдаёт Chrome. Ключ: `lineGap/<семейство>/<размер>px` → { block, span }.
  const gapFamilies = ['Arial', 'Times New Roman', 'Verdana', 'Tahoma', 'Georgia', 'Courier New', 'Segoe UI', 'Calibri',
    'Cambria', 'Consolas', 'Trebuchet MS', 'sans-serif', 'serif', 'monospace', 'DejaVu Sans', 'DejaVu Serif',
    'DejaVu Sans Mono', 'Ubuntu', 'Ubuntu Mono'];
  const generic = new Set(['sans-serif', 'serif', 'monospace']);
  const gapSizes = [10, 12, 13, 14, 16, 18, 20, 23.5, 24, 32];
  const gapBox = document.createElement('div');
  gapBox.style.cssText = 'position:absolute;left:0;top:0;width:10000px;margin:0;padding:0;border:0';
  document.body.appendChild(gapBox);
  const lineGap = {};
  for (const f of gapFamilies) {
    lineGap[f] = {};
    for (const n of gapSizes) {
      const d = document.createElement('div');
      d.style.cssText = `margin:0;padding:0;border:0;white-space:nowrap;line-height:normal;font-family:${generic.has(f) ? f : `"${f}"`};font-size:${n}px`;
      const sp = document.createElement('span');
      sp.textContent = 'Hamburgefonstiv';
      d.appendChild(sp);
      gapBox.appendChild(d);
      lineGap[f][`${n}px`] = { block: d.getBoundingClientRect().height, span: sp.getBoundingClientRect().height };
    }
  }
  gapBox.remove();
  // Системные шрифты CSS (n/collect-sysfonts): `font: <имя>` на узле, вычисленные свойства строками как у Chrome.
  // Ключ: `system/<имя>/<свойство>`.
  const system = {};
  for (const n of ['caption', 'icon', 'menu', 'message-box', 'small-caption', 'status-bar']) {
    const d = document.createElement('div');
    d.setAttribute('style', `font: ${n}`);
    d.textContent = 'x';
    box.appendChild(d);
    const cs = getComputedStyle(d);
    system[n] = {};
    for (const k of ['font-family', 'font-size', 'font-weight', 'font-style', 'font-stretch', 'line-height', 'font-variant-caps']) {
      system[n][k] = cs.getPropertyValue(k);
    }
  }
  return { local, probes, lineGap, system, defaultSizes: { standard: size(''), fixed: size('font-family: monospace') },
    defaultFamilies: { standard } };
})()
