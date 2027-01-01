#!/usr/bin/env python3
"""stdin: вывод `chrome --dump-dom metrics.html`; stdout: JSON из <pre id=out>, запись на строку."""
import html, json, re, sys
m = re.search(r'<pre id="out">(.*?)</pre>', sys.stdin.read(), re.S)
d = json.loads(html.unescape(m.group(1)))
items = d.pop("items")
head = json.dumps(d, ensure_ascii=False)[:-1]
rows = ",\n".join(f"  {json.dumps(k, ensure_ascii=False)}: {json.dumps(v)}" for k, v in items.items())
print(f'{head}, "items": {{\n{rows}\n}}}}')
