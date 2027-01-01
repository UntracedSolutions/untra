# testdriver для прогона WPT в Untra: сторона раннера, как у tools/wptrunner (executors/base.py CallbackHandler,
# executors/actions.py), только поверх CDP Untra. Страница кладёт действие в window.__wptrunner_message_queue
# (testdriver-extra.js), раннер забирает его, выполняет доверенным вводом Input.dispatch* и отвечает
# postMessage({type:"testdriver-complete",...}). Реализованы click, send_keys, action_sequence (key/pointer mouse|pen/
# wheel/none); остальное (get_computed_*, touch, ...) — честная ошибка «not implemented», число таких обращений
# попадает в результат теста (td_unimplemented).
import json, os, re, socket, subprocess, tempfile, time, urllib.request
import runner

MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT = 1, 2, 4, 8
BUTTONS = ['left', 'middle', 'right', 'back', 'forward']   # индекс кнопки WebDriver -> имя CDP
BUTTON_BIT = {0: 1, 1: 4, 2: 2, 3: 8, 4: 16}                # бит поля buttons
STEP_S = 0.016                                             # шаг движения/прокрутки с duration


class TDError(Exception):
    """Действие не удалось (WebDriver error): тесту уходит status=error."""


class NotImplementedAction(Exception):
    """Действие не поддержано: Untra по CDP этого не умеет или раннер не реализует."""


# ---- клавиши: kbd = (key, code, windowsVirtualKeyCode, location, text) ----
def _k(key, code, vk, loc=0, text=''):
    return {'key': key, 'code': code, 'vk': vk, 'loc': loc, 'text': text}


KEYS = {
    '\ue001': _k('Cancel', '', 3), '\ue002': _k('Help', 'Help', 47), '\ue003': _k('Backspace', 'Backspace', 8),
    '\ue004': _k('Tab', 'Tab', 9), '\ue005': _k('Clear', '', 12), '\ue006': _k('Enter', 'Enter', 13, 0, '\r'),
    '\ue007': _k('Enter', 'NumpadEnter', 13, 3, '\r'), '\ue008': _k('Shift', 'ShiftLeft', 16, 1),
    '\ue009': _k('Control', 'ControlLeft', 17, 1), '\ue00a': _k('Alt', 'AltLeft', 18, 1),
    '\ue00b': _k('Pause', 'Pause', 19), '\ue00c': _k('Escape', 'Escape', 27), '\ue00d': _k(' ', 'Space', 32, 0, ' '),
    '\ue00e': _k('PageUp', 'PageUp', 33), '\ue00f': _k('PageDown', 'PageDown', 34), '\ue010': _k('End', 'End', 35),
    '\ue011': _k('Home', 'Home', 36), '\ue012': _k('ArrowLeft', 'ArrowLeft', 37), '\ue013': _k('ArrowUp', 'ArrowUp', 38),
    '\ue014': _k('ArrowRight', 'ArrowRight', 39), '\ue015': _k('ArrowDown', 'ArrowDown', 40),
    '\ue016': _k('Insert', 'Insert', 45), '\ue017': _k('Delete', 'Delete', 46),
    '\ue018': _k(';', 'Semicolon', 186, 0, ';'), '\ue019': _k('=', 'Equal', 187, 0, '='),
    '\ue024': _k('*', 'NumpadMultiply', 106, 3, '*'), '\ue025': _k('+', 'NumpadAdd', 107, 3, '+'),
    '\ue026': _k(',', 'NumpadComma', 108, 3, ','), '\ue027': _k('-', 'NumpadSubtract', 109, 3, '-'),
    '\ue028': _k('.', 'NumpadDecimal', 110, 3, '.'), '\ue029': _k('/', 'NumpadDivide', 111, 3, '/'),
    '\ue03d': _k('Meta', 'MetaLeft', 91, 1), '\ue050': _k('Shift', 'ShiftRight', 16, 2),
    '\ue051': _k('Control', 'ControlRight', 17, 2), '\ue052': _k('Alt', 'AltRight', 18, 2),
    '\ue053': _k('Meta', 'MetaRight', 92, 2),
    '\ue054': _k('PageUp', 'Numpad9', 33, 3), '\ue055': _k('PageDown', 'Numpad3', 34, 3),
    '\ue056': _k('End', 'Numpad1', 35, 3), '\ue057': _k('Home', 'Numpad7', 36, 3),
    '\ue058': _k('ArrowLeft', 'Numpad4', 37, 3), '\ue059': _k('ArrowUp', 'Numpad8', 38, 3),
    '\ue05a': _k('ArrowRight', 'Numpad6', 39, 3), '\ue05b': _k('ArrowDown', 'Numpad2', 40, 3),
    '\ue05c': _k('Insert', 'Numpad0', 45, 3), '\ue05d': _k('Delete', 'NumpadDecimal', 46, 3),
}
for _i in range(10):
    KEYS[chr(0xe01a + _i)] = _k(str(_i), 'Numpad%d' % _i, 96 + _i, 3, str(_i))
for _i in range(12):
    KEYS[chr(0xe031 + _i)] = _k('F%d' % (_i + 1), 'F%d' % (_i + 1), 112 + _i)
MODIFIER_BITS = {'Alt': MOD_ALT, 'Control': MOD_CTRL, 'Meta': MOD_META, 'Shift': MOD_SHIFT}
# Символы, которые W3C send keys превращает в клавиши (раздел «normalised key value»).
CHAR_KEYS = {'\t': '\ue004', '\b': '\ue003', '\r': '\ue006', '\n': '\ue006', '\x1b': '\ue00c'}

# Раскладка US: базовый символ -> (code, vk); сдвинутый символ -> базовый.
BASE = {' ': ('Space', 32)}
for _c in 'abcdefghijklmnopqrstuvwxyz':
    BASE[_c] = ('Key' + _c.upper(), ord(_c.upper()))
for _c in '0123456789':
    BASE[_c] = ('Digit' + _c, ord(_c))
for _c, _n, _v in [(';', 'Semicolon', 186), ('=', 'Equal', 187), (',', 'Comma', 188), ('-', 'Minus', 189),
                   ('.', 'Period', 190), ('/', 'Slash', 191), ('`', 'Backquote', 192), ('[', 'BracketLeft', 219),
                   ('\\', 'Backslash', 220), (']', 'BracketRight', 221), ("'", 'Quote', 222)]:
    BASE[_c] = (_n, _v)
SHIFTED = {c.upper(): c for c in 'abcdefghijklmnopqrstuvwxyz'}
SHIFTED.update(zip('!@#$%^&*()', '1234567890'))
SHIFTED.update(zip(':+<_>?~{|}"', ";=,-./`[\\]'"))
UNSHIFTED = {v: k for k, v in SHIFTED.items()}


def char_key(ch, shift):
    """Клавиша для печатного символа (раскладка US); при зажатом Shift — его сдвинутая форма."""
    if shift and ch in BASE and ch != ' ':
        ch = UNSHIFTED.get(ch, ch)
    base = SHIFTED.get(ch, ch)
    code, vk = BASE.get(base, ('', 0))
    return _k(ch, code, vk, 0, ch)


# ---- JS-вспомогательные функции (вычисляют геометрию/находят узел, ввод не подделывают) ----
FIND_WIN = ('function fw(w,id){try{if(w.__wptrunner_id===id)return w;for(let i=0;i<w.frames.length;i++){'
            'const r=fw(w.frames[i],id);if(r)return r}}catch(e){}return null}')
RESOLVE = ('(function(ctx,sel){' + FIND_WIN + ';let win=window;if(ctx){win=fw(window,ctx);'
           'if(!win)throw new Error("no such window")}let root=win.document,el=null;'
           'for(let i=0;i<sel.length;i++){el=root.querySelector(sel[i]);if(!el)throw new Error("no such element");'
           'if(i<sel.length-1){root=el.shadowRoot;if(!root)throw new Error("no such shadow root")}}return el})(%s,%s)')
GEOMETRY = ('function(check){const el=this,doc=el.ownerDocument,win=doc.defaultView;const rs=el.getClientRects();'
            'if(!rs.length)return{err:"element not interactable"};const r=rs[0];'
            'const l=Math.max(0,Math.min(r.x,r.x+r.width)),rt=Math.min(win.innerWidth,Math.max(r.x,r.x+r.width)),'
            't=Math.max(0,Math.min(r.y,r.y+r.height)),b=Math.min(win.innerHeight,Math.max(r.y,r.y+r.height));'
            'const x=Math.floor((l+rt)/2),y=Math.floor((t+b)/2);'
            'if(check){const root=el.getRootNode();const q=root.elementFromPoint?root:doc;const top=q.elementFromPoint(x,y);'
            'if(!top)return{err:"element not interactable"};let n=top,ok=false;'
            'while(n){if(n===el){ok=true;break}n=n.parentNode||n.host}'
            'if(!ok)return{err:"element click intercepted"}}'
            'let ox=0,oy=0,w=win;while(w!==w.top){const fe=w.frameElement;if(!fe)break;const fr=fe.getBoundingClientRect();'
            'ox+=fr.left+fe.clientLeft;oy+=fr.top+fe.clientTop;w=w.parent}return{x:x+ox,y:y+oy}}')
FOCUS = ('function(){const el=this,root=el.getRootNode();const act=root.activeElement||el.ownerDocument.activeElement;'
         'if(act!==el){el.focus();if((el instanceof HTMLInputElement||el instanceof HTMLTextAreaElement)'
         '&&!el.isContentEditable){try{const n=el.value.length;el.setSelectionRange(n,n)}catch(e){}}}'
         'const a2=root.activeElement||el.ownerDocument.activeElement;'
         'return{active:a2===el||el.isContentEditable,file:el instanceof HTMLInputElement&&el.type==="file"}}')

POLL = ('(function(){const e=%s;if(e!==null)return{d:e};'
        'if(!window.__wptrunner_message_queue||!window.__wptrunner_process_next_event)return{};'
        'if(!window.__wptrunner_testdriver_callback){window.__wptrunner_testdriver_callback=function(m){'
        'window.__wptrunner_td_msg=m};window.__wptrunner_process_next_event()}'
        'const m=window.__wptrunner_td_msg;if(m){window.__wptrunner_td_msg=null;return{m:JSON.stringify(m)}}return{}})()')


class Driver:
    def __init__(self, ws):
        self.ws = ws
        self.performed = False
        self.down = {}       # (id источника, значение клавиши) -> описание клавиши
        self.pointers = {}   # id источника -> {x, y, pressed: [кнопки], type}
        self.last_press = None   # (время, x, y, кнопка, clickCount)
        self.mouse = (0, 0)
        self.unimplemented = {}

    # -- CDP --
    def cdp(self, method, params=None):
        r = self.ws.call(method, params or {})
        if 'error' in r:
            raise TDError('%s: %s' % (method, r['error'].get('message', r['error'])))
        return r.get('result', {})

    def js_error(self, res):
        d = res.get('exceptionDetails')
        if not d:
            return None
        e = d.get('exception') or {}
        text = (e.get('description') or d.get('text') or 'exception').splitlines()[0]
        return re.sub(r'^Error: ', '', text)

    def element(self, ctx, selectors):
        res = self.cdp('Runtime.evaluate', {'expression': RESOLVE % (json.dumps(ctx), json.dumps(selectors)),
                                            'returnByValue': False})
        err = self.js_error(res)
        if err:
            raise TDError(err)
        oid = res['result'].get('objectId')
        if not oid:
            raise TDError('no such element')
        return oid

    def call_on(self, oid, fn, *args):
        res = self.cdp('Runtime.callFunctionOn', {'objectId': oid, 'functionDeclaration': fn, 'returnByValue': True,
                                                  'arguments': [{'value': a} for a in args]})
        err = self.js_error(res)
        if err:
            raise TDError(err)
        return res['result'].get('value')

    def point(self, oid, check):
        """Центр элемента в окне (после прокрутки в видимую область), как «in-view center point» WebDriver."""
        self.cdp('DOM.scrollIntoViewIfNeeded', {'objectId': oid})
        g = self.call_on(oid, GEOMETRY, check)
        if g.get('err'):
            raise TDError(g['err'])
        return g['x'], g['y']

    # -- события --
    def mods(self):
        m = 0
        for k in self.down.values():
            m |= MODIFIER_BITS.get(k['key'], 0)
        return m

    def buttons(self):
        m = 0
        for p in self.pointers.values():
            for b in p['pressed']:
                m |= BUTTON_BIT.get(b, 0)
        return m

    def key_event(self, typ, k, repeat=False):
        mods = self.mods()
        p = {'type': typ, 'modifiers': mods, 'key': k['key'], 'code': k['code'], 'windowsVirtualKeyCode': k['vk'],
             'nativeVirtualKeyCode': k['vk']}
        if k['loc'] == 3:
            p['isKeypad'] = True
        elif k['loc']:
            p['location'] = k['loc']
        if repeat:
            p['autoRepeat'] = True
        if typ != 'keyUp':
            text = k['text']
            if text and not mods & (MOD_CTRL | MOD_META | MOD_ALT):
                p['type'] = 'keyDown'
                p['text'] = p['unmodifiedText'] = text
            else:
                p['type'] = 'rawKeyDown'
        self.cdp('Input.dispatchKeyEvent', p)

    def key_down(self, src, k):
        key = (src, k['key'] + k['code'])
        repeat = key in self.down
        self.down[key] = k
        self.key_event('keyDown', k, repeat)

    def key_up(self, src, k):
        key = (src, k['key'] + k['code'])
        if key not in self.down:
            return
        del self.down[key]
        self.key_event('keyUp', k)

    def mouse_event(self, typ, x, y, button='none', ptype='mouse', **kw):
        p = {'type': typ, 'x': x, 'y': y, 'button': button, 'buttons': self.buttons(), 'modifiers': self.mods(),
             'pointerType': ptype}
        p.update(kw)
        self.cdp('Input.dispatchMouseEvent', p)
        self.mouse = (x, y)

    def press(self, st, button):
        now = time.monotonic()
        n = 1
        lp = self.last_press
        if lp and lp[3] == button and now - lp[0] < 0.5 and abs(lp[1] - st['x']) <= 4 and abs(lp[2] - st['y']) <= 4:
            n = lp[4] + 1
        self.last_press = (now, st['x'], st['y'], button, n)
        st['pressed'].append(button)
        st['click_count'] = n
        self.mouse_event('mousePressed', st['x'], st['y'], BUTTONS[button], st['type'], clickCount=n)

    def release_button(self, st, button):
        st['pressed'].remove(button)
        self.mouse_event('mouseReleased', st['x'], st['y'], BUTTONS[button], st['type'], clickCount=st.get('click_count', 1))

    # -- действия --
    def run_action(self, name, params):
        fn = getattr(self, 'act_' + name, None)
        if fn is None:
            self.unimplemented[name] = self.unimplemented.get(name, 0) + 1
            raise NotImplementedAction(name)
        return fn(params)

    def act_click(self, params):
        oid = self.element(params.get('context'), params['selectors'])
        x, y = self.point(oid, True)
        self.mouse_event('mouseMoved', x, y)
        st = {'x': x, 'y': y, 'pressed': [], 'type': 'mouse'}
        self.press(st, 0)
        self.release_button(st, 0)

    def act_send_keys(self, params):
        oid = self.element(params.get('context'), params['selectors'])
        f = self.call_on(oid, FOCUS)
        if f.get('file'):
            self.unimplemented['send_keys(file)'] = self.unimplemented.get('send_keys(file)', 0) + 1
            raise NotImplementedAction('send_keys to input type=file')
        if not f.get('active'):
            raise TDError('element not interactable')
        src = '_send_keys'
        try:
            for ch in params['keys']:
                if ch == '\ue000':
                    self.release_modifiers(src)
                    continue
                ch = CHAR_KEYS.get(ch, ch)
                k = KEYS.get(ch)
                if k and k['key'] in MODIFIER_BITS:
                    if (src, k['key'] + k['code']) in self.down:
                        self.key_up(src, k)
                    else:
                        self.key_down(src, k)
                    continue
                if k is None:
                    k = char_key(ch, bool(self.mods() & MOD_SHIFT))
                self.key_down(src, k)
                self.key_up(src, k)
        finally:
            self.release_modifiers(src)

    def release_modifiers(self, src):
        for key in [kk for kk in self.down if kk[0] == src][::-1]:
            self.key_up(src, self.down[key])

    def release(self):
        for key in list(self.down)[::-1]:
            self.key_up(key[0], self.down[key])
        for st in self.pointers.values():
            for b in st['pressed'][::-1]:
                self.release_button(st, b)
        self.pointers.clear()
        self.last_press = None

    def act_action_sequence(self, params):
        if self.performed:
            self.release()
        self.performed = True
        seqs = params['actions']
        for seq in seqs:
            if seq['type'] == 'pointer':
                pt = (seq.get('parameters') or {}).get('pointerType', 'mouse')
                if pt == 'touch':
                    self.unimplemented['action_sequence(touch)'] = self.unimplemented.get('action_sequence(touch)', 0) + 1
                    raise NotImplementedAction('touch pointer (Input.dispatchTouchEvent)')
                self.pointers.setdefault(seq['id'], {'x': 0, 'y': 0, 'pressed': [], 'type': pt})
            elif seq['type'] not in ('key', 'none', 'wheel'):
                raise TDError('invalid argument: unknown source type %r' % seq['type'])
        for t in range(max([len(s['actions']) for s in seqs] or [0])):
            self.tick([(s, s['actions'][t]) for s in seqs if t < len(s['actions'])])

    def tick(self, acts):
        dur = 0.0
        for _s, a in acts:
            if a['type'] in ('pause', 'pointerMove', 'scroll'):
                d = a.get('duration')
                if d is not None:
                    dur = max(dur, d / 1000.0)
        state = {}
        start = time.monotonic()
        first = True
        while True:
            el = time.monotonic() - start
            for i, (s, a) in enumerate(acts):
                self.do_action(s, a, el, first, state.setdefault(i, {}))
            first = False
            if el >= dur:
                break
            time.sleep(min(STEP_S, max(dur - el, 0)))

    def origin_point(self, a, st):
        o = a.get('origin', 'viewport')
        if o == 'viewport':
            return 0, 0
        if o == 'pointer':
            return st['x'], st['y']
        if isinstance(o, dict) and 'selectors' in o:
            return self.point(self.element(o.get('context'), o['selectors']), False)
        raise TDError('invalid argument: origin')

    def do_action(self, src, a, el, first, mem):
        typ, sid = a['type'], src['id']
        if typ == 'pause':
            return
        if src['type'] == 'key':
            if not first:
                return
            v = a['value']
            if typ == 'keyDown':
                self.key_down(sid, KEYS.get(v) or char_key(v, bool(self.mods() & MOD_SHIFT)))
            elif typ == 'keyUp':
                k0 = KEYS.get(v) or char_key(v, False)
                k = next((k for (s, _n), k in self.down.items()
                          if s == sid and (k['code'] == k0['code'] if k0['code'] else k['key'] == k0['key'])), k0)
                self.key_up(sid, k)
            else:
                raise TDError('invalid argument: key action %s' % typ)
        elif src['type'] == 'pointer':
            st = self.pointers[sid]
            if typ == 'pointerMove':
                dur = (a.get('duration') or 0) / 1000.0
                if first:
                    ox, oy = self.origin_point(a, st)
                    mem['sx'], mem['sy'] = st['x'], st['y']
                    mem['tx'], mem['ty'] = ox + a.get('x', 0), oy + a.get('y', 0)
                    mem['dur'] = dur
                elif mem.get('dur', 0) <= 0:
                    return
                frac = 1.0 if mem['dur'] <= 0 else min(el / mem['dur'], 1.0)
                x = round(mem['sx'] + frac * (mem['tx'] - mem['sx']))
                y = round(mem['sy'] + frac * (mem['ty'] - mem['sy']))
                if (x, y) != (st['x'], st['y']):
                    st['x'], st['y'] = x, y
                    self.mouse_event('mouseMoved', x, y, BUTTONS[st['pressed'][-1]] if st['pressed'] else 'none', st['type'])
            elif not first:
                return
            elif typ == 'pointerDown':
                if a['button'] not in st['pressed']:
                    self.press(st, a['button'])
            elif typ == 'pointerUp':
                if a['button'] in st['pressed']:
                    self.release_button(st, a['button'])
            elif typ == 'pointerCancel':
                pass
            else:
                raise TDError('invalid argument: pointer action %s' % typ)
        elif src['type'] == 'wheel':
            if typ != 'scroll':
                raise TDError('invalid argument: wheel action %s' % typ)
            dur = (a.get('duration') or 0) / 1000.0
            if first:
                o = a.get('origin', 'viewport')
                if o == 'viewport':
                    ox, oy = 0, 0
                elif isinstance(o, dict) and 'selectors' in o:
                    ox, oy = self.point(self.element(o.get('context'), o['selectors']), False)
                else:
                    raise TDError('invalid argument: origin')
                mem.update(x=ox + a.get('x', 0), y=oy + a.get('y', 0), dx=a.get('deltaX', 0), dy=a.get('deltaY', 0),
                           sent_x=0, sent_y=0, dur=dur)
            elif mem.get('dur', 0) <= 0:
                return
            frac = 1.0 if mem['dur'] <= 0 else min(el / mem['dur'], 1.0)
            tx, ty = round(frac * mem['dx']), round(frac * mem['dy'])
            ddx, ddy = tx - mem['sent_x'], ty - mem['sent_y']
            if ddx or ddy:
                mem['sent_x'], mem['sent_y'] = tx, ty
                self.cdp('Input.dispatchMouseEvent', {'type': 'mouseWheel', 'x': mem['x'], 'y': mem['y'], 'deltaX': ddx,
                                                      'deltaY': ddy, 'modifiers': self.mods(), 'buttons': self.buttons()})


def free_port():
    s = socket.socket()
    s.bind(('127.0.0.1', 0))
    p = s.getsockname()[1]
    s.close()
    return p


def run(url, script_ms, limit_s):
    """Один тест в `untra cdp`: навигация, цикл действий testdriver, затем тот же разбор #log, что у `untra run --eval`."""
    t0 = time.time()
    port = free_port()
    err = tempfile.TemporaryFile(dir=runner.OUT)
    cmd = [runner.UNTRA, 'cdp', '--port', str(port), '--profile', runner.PROFILE, '--allow-private',
           '--script-timeout-ms', str(script_ms)] + os.environ.get('UNTRA_ARGS', '').split()
    proc = subprocess.Popen(cmd, stdout=err, stderr=err, cwd=runner.OUT)
    ws = None
    res, unimpl, note, actions = None, {}, '', 0
    try:
        for _ in range(100):
            if proc.poll() is not None:
                raise RuntimeError('untra cdp завершился (код %s)' % proc.returncode)
            try:
                urllib.request.urlopen('http://127.0.0.1:%d/json/version' % port, timeout=2).read()
                break
            except OSError:
                time.sleep(0.1)
        req = urllib.request.Request('http://127.0.0.1:%d/json/new?about:blank' % port, method='PUT')
        tab = json.load(urllib.request.urlopen(req, timeout=30))
        ws = runner.WS(tab['webSocketDebuggerUrl'])
        ws.s.settimeout(limit_s)
        drv = Driver(ws)
        ws.call('Page.enable')
        ws.call('Page.navigate', {'url': url})
        poll = POLL % runner.EXTRACT.strip()
        deadline = t0 + limit_s - 3
        while time.time() < deadline:
            r = ws.call('Runtime.evaluate', {'expression': poll, 'returnByValue': True})
            v = r.get('result', {}).get('result', {}).get('value')
            if not isinstance(v, dict):
                time.sleep(0.05)
                continue
            if 'd' in v:
                res = v['d']
                break
            if 'm' in v:
                msg = json.loads(v['m'])
                if msg[1] == 'action':
                    actions += 1
                    answer(drv, ws, msg[2])
                continue
            time.sleep(0.05)
        unimpl = drv.unimplemented
    except (OSError, EOFError, RuntimeError, ValueError) as e:
        note = repr(e)[:200]
    finally:
        if ws:
            ws.close()
        proc.terminate()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        err.seek(0)
        tail = err.read().decode('utf-8', 'replace')
        err.close()
    d = runner.parse(res)
    d['secs'] = round(time.time() - t0, 1)
    d['td_actions'] = actions
    if unimpl:
        d['td_unimplemented'] = unimpl
    if res is None:
        lines = [l for l in tail.splitlines() if l.strip()]
        d['hmsg'] = ' | '.join(([note] if note else []) + lines[-2:])[:300]
        d['rc'] = proc.returncode
    return d


def answer(drv, ws, payload):
    cmd_id, name = payload['id'], payload['action']
    try:
        result = drv.run_action(name, payload.get('params') or {})
        obj = {'cmd_id': cmd_id, 'type': 'testdriver-complete', 'status': 'success',
               'message': json.dumps({'result': result})}
    except NotImplementedAction:
        obj = {'cmd_id': cmd_id, 'type': 'testdriver-complete', 'status': 'error',
               'message': 'Action %s not implemented' % name}
    except TDError as e:
        obj = {'cmd_id': cmd_id, 'type': 'testdriver-complete', 'status': 'error', 'message': 'Action %s failed: %s' % (name, e)}
    ws.call('Runtime.evaluate', {'expression': 'window.postMessage(%s,"*")' % json.dumps(obj)})
