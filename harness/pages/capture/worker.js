fetch('/worker-data', { method: 'POST', body: 'from-worker' })
  .then((r) => r.text())
  .then((t) => postMessage('w:' + t.length), (e) => postMessage('err:' + e));
