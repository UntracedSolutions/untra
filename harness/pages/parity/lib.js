// Общее для страниц ./x parity: строка «имя<TAB>значение» в <pre>, FNV-1a байтов.
const rows = document.getElementById('rows');
const row = (name, v) => { rows.append(`${name}\t${typeof v === 'string' ? v : JSON.stringify(v)}\n`); };
const attempt = async (name, f) => {
  try { row(name, await f()); } catch (e) { row(name, `${e.name}: ${e.message}`); }
};
const fnv = (bytes) => {
  let h = 0x811c9dc5;
  for (const b of bytes) h = Math.imul(h ^ b, 0x01000193) >>> 0;
  return h.toString(16).padStart(8, '0');
};
const bits = (x) => [...new Uint8Array(new Float64Array([x]).buffer)].reverse().map((b) => b.toString(16).padStart(2, '0')).join('');
