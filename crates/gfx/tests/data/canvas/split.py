#!/usr/bin/env python3
"""stdin: вывод `chrome --dump-dom scenes.html`; пишет <каталог>/<сцена>.png."""
import base64, json, re, sys
m = re.search(r'<pre id="out">(.*?)</pre>', sys.stdin.read(), re.S)
for name, url in json.loads(m.group(1)).items():
    with open(f"{sys.argv[1]}/{name}.png", "wb") as f:
        f.write(base64.b64decode(url.split(",", 1)[1]))
