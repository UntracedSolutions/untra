#!/usr/bin/env python3
"""Добавка к urls.txt для прохода по 1060 доменам: python3 -I select_hsts.py <transport_security_state_static.json> [всего=1060] > urls-hsts.txt

Источник — список HSTS preload из исходников Chromium 157 (уже на томе; других
списков доменов там нет). Рангов популярности в нём нет, поэтому порядок такой: сначала старые записи, внесённые вручную
(policy custom и bulk-legacy), затем bulk-18-weeks и bulk-1-year; внутри каждой группы — по sha256 имени (выборка без
выбора руками, повторяемая). Берётся имя из двух частей (регистрируемый домен, не поддомен). Исключаются правилом: INFRA_RE,
INFRA_EXACT, ADULT_RE из select.py, SERVICE_RE (служебные имена), RISK_RE (взрослое, азартное, лекарства, пиратское — по
подстроке имени), имена с повтором первых шести букв уже взятого (варианты одной марки). Вредоносность по имени не видна:
отдельной проверки нет. Решение — только по имени, не по результату захода.
"""
import hashlib, importlib.util, json, os, re, sys
HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location('live300_select', os.path.join(HERE, 'select.py'))  # не import select: имя занято
_rules = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_rules)
INFRA_RE, INFRA_EXACT, ADULT_RE = _rules.INFRA_RE, _rules.INFRA_EXACT, _rules.ADULT_RE

SERVICE_RE = re.compile(r'api|static|asset|img|image|mail|smtp|imap|vpn|proxy|tor2|relay|server|host|cloud|status|login|auth|sso|'
                        r'ads?\.|advert|track|stat[sz]?\.|count|log\.|test|staging|dev\.|\.dev$|\.test$|\.zip$|\.mov$|gateway|node|'
                        r'cache|storage|backup|internal|intranet|localhost|xn--')
RISK_RE = re.compile(r'adult|escort|nude|naked|fetish|bdsm|milf|boob|dildo|hooker|cam(girl|s?\.)|swinger|dating|casino|poker|'
                     r'bet|gambl|slots?|lotto|jackpot|viagra|cialis|pharm|steroid|cannab|weed|drug|torrent|warez|crack|keygen|'
                     r'hack|exploit|malware|phish|botnet|stresser|booter|carding|darknet|onion|kink|lust|horny|fuck|cock|pussy|'
                     r'loli|imouto|2c-?b|anal|vibrator|prostit|stripper|incest|teen')
GROUPS = [('custom', 'bulk-legacy'), ('bulk-18-weeks',), ('bulk-1-year',)]


def main():
    total = int(sys.argv[2]) if len(sys.argv) > 2 else 1060
    base = [l.strip() for l in open(os.path.join(HERE, 'urls.txt')) if l.strip() and not l.startswith('#')]
    entries = json.loads(re.sub(r'^\s*//.*$', '', open(sys.argv[1]).read(), flags=re.M))['entries']
    out, brands = list(base), {d.split('.')[0][:6] for d in base}
    for group in GROUPS:
        names = sorted((e['name'] for e in entries if e.get('policy') in group), key=lambda n: hashlib.sha256(n.encode()).hexdigest())
        for n in names:
            if len(out) >= total:
                break
            if n.count('.') != 1 or INFRA_RE.search(n) or n in INFRA_EXACT or ADULT_RE.search(n) or SERVICE_RE.search(n) \
                    or RISK_RE.search(n) or n.split('.')[0][:6] in brands:
                continue
            brands.add(n.split('.')[0][:6])
            out.append(n)
    rule = [l for l in __doc__.strip().split('\n')[2:]]
    out = out[len(base):]
    print('# Добавка к urls.txt: %d доменов, по одному заходу на https://<домен>/.' % len(out))
    print('\n'.join('# ' + l for l in rule))
    print('\n'.join(out))


if __name__ == '__main__':
    main()
