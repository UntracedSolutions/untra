'use strict';
importScripts('cases.js');
(async () => {
  let fatal;
  try {
    interfaces();
    await device();
    const r = contextCases((w, h) => new OffscreenCanvas(w, h), 'worker offscreen');
    if (r) sync('worker transfer', () => colour(r[0].transferToImageBitmap()));
  } catch (e) { fatal = `${e && e.stack}`; }
  postMessage({ steps, fatal });
})();
