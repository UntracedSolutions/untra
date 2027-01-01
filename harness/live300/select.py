#!/usr/bin/env python3
"""Отбор urls.txt из списка Tranco (CSV «ранг,домен»): python3 select.py <top.csv> [--show-rest N]

Правило отбора: идём по рангам сверху и берём домен, если https://<домен>/ — страница для человека. Исключаются:
(1) инфраструктура — CDN, DNS, облачные и сетевые имена, API, рекламные сети и счётчики, телеметрия, сокращатели
ссылок, служебные имена (INFRA_RE — по подстроке имени, INFRA_EXACT — домены, замеченные при просмотре верхней части
списка); (2) сайты для взрослых (ADULT_RE); остановка на 300 доменах. Решение по домену принимается по самому домену
и его назначению, не по результатам прохода. Результат — в stdout (тело urls.txt без заголовка).
"""
import re, sys

INFRA_RE = re.compile(r'cdn|akam|edge(key|suite)|dns|fastly|cloudfront|amazonaws|azure|msedge|aliyun|googleapis|gstatic|'
                      r'googlevideo|googleusercontent|googlesyndication|googleadservices|googletag|google-analytics|'
                      r'doubleclick|root-servers|gtld|trafficmanager|analytics|appsflyer|crashlytics|metrics|telemetry|'
                      r'adservice|adsystem|adtraffic|tracking|pixel|beacon|sentry|datadog|dynatrace|omtrdc|demdex|'
                      r'scorecard|criteo|rubicon|casalemedia|smartadserver|amplitude|app-measurement|launchdarkly|'
                      r'cloudflare|windowsupdate|msftconnect|msftncsi|firefox-portal|lencr|digicert|awswaf|awsglobal|'
                      r'elasticbeanstalk|workers\.dev|pages\.dev|myfritz|duckdns|quickconnect|nflx|tiktokv|byteoversea|'
                      r'bytefcdn|ttvnw|ytimg|ggpht|gvt\d|2mdn|twimg|fbcdn|rbxcdn|online-metrix|vungle|applovin|dotomi|'
                      r'clarity\.ms|sfx\.ms|a2z\.com|aws\.dev|amazon\.dev|on\.aws|microsoftonline|windows\.net|office\.net|'
                      r'static\.microsoft|aaplimg|cdn-apple|gwfb|pv-cdn|h264\.io|hcaptcha|recaptcha|domaincontrol|'
                      r'registrar-servers|name-services|plex\.direct|ntp\.org|\.arpa$|-msedge|publicnode|ipify|ip-api')
INFRA_EXACT = set('''ezviz7.com hicloudcam.com centinel-analytica.com triplinkintl.com aws.dev astrumu.io supertms.com
dotaplabs.net lsrelayaccess.com googledomains.com tbcache.com gandi.net pki.goog wa.me goo.gl bit.ly forms.gle
discord.gg youtu.be doi.org archive.is archive.ph tinyurl.com t.co linktr.ee onelink.me branch.io api.com
f5.com meraki.com cpanel.net cookiedatabase.org r2zb9by05ne1mdf3-a.com wsdvs.com avcdn.net mtgglobals.com
imcmdb.net xcal.tv nmrodam.com allawnos.com vedcdnlb.com volcfcdndvs.com shifen.com hichina.com alicdn.com
myhuaweicloud.com heytapmobile.com miui.com dashnxdomain.net jomodns.com netcraze.io skyhigh.cloud pushy.io
crcdn.pro freilassing.ru telecid.ru vkuserphoto.ru okcdn.ru yandexcloud.net yandex.net vercel-dns-016.com
gamepass.com xboxlive.com ailawandorder.com steamserver.net sharepoint.com live.com skype.com ntp.org
3gppnetwork.org netease.com shiabank.com manulife-sinochem.com iiko.it chatgpt.site nic.ru reg.ru macromedia.com
live-video.net sfx.ms cloud.microsoft office.com office365.com mts.ru ui.com wpengine.com app-analytics-services.com
adtrafficquality.google withgoogle.com googleblog.com shopifysvc.com myshopify.com wixsite.com github.io blogspot.com
playstation.net samsungcloud.com ksyuncdn.com dnsowl.com trbcdn.net okta.com forter.com xiaomi.com douyincdn.com
'''.split()
                  + '''whatsapp.net virginm.net telekom.net comcast.net charter.net adobe.net githubusercontent.com adobedc.net afternic.com
amazontrust.com worldnic.com userapi.com sl-reverse.com tencent-cloud.net ibyteimg.com myqcloud.com capcutapi.com adnxs.com
run.app bunnyinfra.net heytapdl.com firetvcaptiveportal.com kwai-pro.com pangle.io tiktokpangle.us usercontent.goog
eye4.cn statsigapi.net samsungcloudsolution.com xiaomi.net amagi.tv manutouch.com.cn g.page featureassets.org
prodregistryv2.org mangosip.ru adsafeprotected.com ripn.net kwai.net tplinkcloud.com wbx2.com oraclecloud.com facebook.net
markmonitor.com atlassian.net usgovcloudapi.net nexthink.cloud gandi-ns.fr conviva.com openx.net list-manage.com
immedia-semi.com nease.net dropcatch.com icloud-content.com trueconf.net kaspersky-labs.com addtoany.com wp.com shop.app
mybluehost.me beian.gov.cn miit.gov.cn taboola.com inmobi.com media-amazon.com jsdelivr.net youtube-nocookie.com
share.google spaceweb.pro selectel.ru netangels.ru amazon.co.za expireddomains.com sourceforge.net
adobedtm.com vercel.app mzstatic.com nr-data.net goskope.com ezvizlife.com 3lift.com sc-gw.com bodis.com whecloud.com
pixiepuff.ru amzn.to byteglb.com pubmatic.com samsungqbe.com exp-tas.com vkuser.net 360yield.com adsrvr.org media.net
mynetname.net supabase.co bamgrid.com intercom.io svc.ms dyingbirds.com live.net onetrust.com hotjar.com discord.media
e2ro.com aboutads.info force.com
zpath.net gtm-a2b2.com stackadapt.com smaato.net attn.tv msidentity.com imrworldwide.com hostedemail.com hicloud.com
doubleverify.com netflix.net easebar.com inner-active.mobi verisign.com
telephony.goog flurry.com vidaahub.com hstgr.net optimizely.com'''.split())
ADULT_RE = re.compile(r'porn|xvideos|xnxx|xhamster|redtube|youporn|onlyfans|chaturbate|xxx|sex|bongacams|stripchat|'
                      r'livejasmin|spankbang|hentai|erotic|camsoda|brazzers|tube8|fansly|nsfw')

if __name__ == '__main__':
    out = []
    for line in open(sys.argv[1]):
        rank, dom = line.strip().split(',', 1)
        if INFRA_RE.search(dom) or dom in INFRA_EXACT or ADULT_RE.search(dom):
            continue
        out.append(dom)
        if len(out) == 300:
            break
    print('\n'.join(out))
