//! WebRTC под политикой Chrome `disable_non_proxied_udp` (ADR 114): предложение SDP без
//! кандидатов и адресов, сбор ICE без кандидатов, события и ошибки как у Blink
//! (`rtc_peer_connection.cc`, `rtc_data_channel.cc`, Chrome 157).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const WATCH: &str = "globalThis.log = [];
    globalThis.watch = pc => {
      for (const t of ['negotiationneeded', 'signalingstatechange', 'icegatheringstatechange',
                       'icecandidate', 'icecandidateerror', 'iceconnectionstatechange',
                       'connectionstatechange'])
        pc.addEventListener(t, e => log.push(t + ':' + (t == 'icecandidate'
          ? String(e.candidate) + ':' + (e instanceof RTCPeerConnectionIceEvent)
          : t == 'icegatheringstatechange' ? pc.iceGatheringState
          : t == 'signalingstatechange' ? pc.signalingState : '')));
    }; 0";

/// Сценарий «утечки IP» (createDataChannel → createOffer → setLocalDescription → сбор):
/// ни кандидатов, ни адресов, ни mDNS; порядок событий — как у Blink.
#[test]
fn offer_gathers_without_candidates() {
    let mut p = load();
    ev(&mut p, WATCH);
    ev(
        &mut p,
        "globalThis.pc = new RTCPeerConnection({iceServers: [{urls: 'stun:stun.example.org:19302'}]});
         watch(pc);
         globalThis.dc = pc.createDataChannel('leak');
         pc.createOffer().then(o => { globalThis.offer = o; log.push('offer');
           return pc.setLocalDescription(o); }).then(() => log.push('sld:' + pc.signalingState)); 0",
    );
    assert_eq!(ev(&mut p, "log.join()"), "", "события — только задачами");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "offer,negotiationneeded:,signalingstatechange:have-local-offer,sld:have-local-offer,\
         icegatheringstatechange:gathering,icegatheringstatechange:complete,icecandidate:null:true"
    );
    let sdp = ev(&mut p, "offer.sdp");
    assert!(!sdp.contains("a=candidate"), "кандидатов нет: {sdp}");
    assert!(!sdp.contains(".local"), "mDNS нет: {sdp}");
    assert!(sdp.contains("\r\nc=IN IP4 0.0.0.0\r\n"), "адрес — нулевой: {sdp}");
    assert!(sdp.contains("\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"), "{sdp}");
    // Адресов в SDP нет, кроме `127.0.0.1` строки `o=` и нулевого `c=` (libwebrtc).
    let addr = ev(
        &mut p,
        "offer.sdp.match(/\\b\\d{1,3}(\\.\\d{1,3}){3}\\b/g).filter(a => a != '127.0.0.1' && a != '0.0.0.0').length",
    );
    assert_eq!(addr, "0", "{sdp}");
    assert_eq!(
        ev(&mut p, "[typeof offer, offer instanceof RTCSessionDescription, Object.keys(offer).join()].join()"),
        "object,false,sdp,type"
    );
    assert_eq!(
        ev(
            &mut p,
            "[pc.localDescription === pc.pendingLocalDescription, pc.currentLocalDescription,
              pc.localDescription.type, pc.localDescription.sdp == offer.sdp, pc.remoteDescription,
              pc.iceConnectionState, pc.connectionState, pc.canTrickleIceCandidates, dc.readyState, dc.id].join()"
        ),
        "true,,offer,true,,new,new,,connecting,"
    );
    assert_eq!(ev(&mut p, "pc.localDescription.sdp.includes('a=candidate')"), "false", "после сбора — тоже");
}

/// Форма SDP libwebrtc: строки сессии и m-секции, `\r\n`, учётные данные ICE — алфавит base64,
/// версия `o=` растёт на каждое предложение, номер сессии и отпечаток — одни на соединение.
#[test]
fn offer_sdp_shape() {
    let mut p = load();
    ev(
        &mut p,
        "globalThis.pc = new RTCPeerConnection(); globalThis.out = [];
         pc.createOffer().then(o => out.push(o.sdp));
         pc.createDataChannel('x');
         pc.createOffer().then(o => out.push(o.sdp)); 0",
    );
    idle(&mut p);
    let empty = ev(&mut p, "out[0]");
    let re = regex_lines(&empty);
    assert_eq!(re, ["v=0", "o=- N 2 IN IP4 127.0.0.1", "s=-", "t=0 0", "a=extmap-allow-mixed", "a=msid-semantic: WMS"]);
    let full = ev(&mut p, "out[1]");
    assert_eq!(
        regex_lines(&full),
        [
            "v=0",
            "o=- N 3 IN IP4 127.0.0.1",
            "s=-",
            "t=0 0",
            "a=group:BUNDLE 0",
            "a=extmap-allow-mixed",
            "a=msid-semantic: WMS",
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel",
            "c=IN IP4 0.0.0.0",
            "a=ice-ufrag:U",
            "a=ice-pwd:P",
            "a=ice-options:trickle",
            "a=fingerprint:sha-256 F",
            "a=setup:actpass",
            "a=mid:0",
            "a=sctp-port:5000",
            "a=max-message-size:262144",
        ]
    );
    assert_eq!(
        ev(&mut p, "out[0].split('\\r\\n')[1].split(' ')[1] == out[1].split('\\r\\n')[1].split(' ')[1]"),
        "true",
        "номер сессии — один"
    );
}

/// Заменяет случайные части строк SDP метками, проверяя их форму.
fn regex_lines(sdp: &str) -> Vec<String> {
    assert!(sdp.ends_with("\r\n"), "строки — через CRLF: {sdp:?}");
    let b64 = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    sdp.trim_end_matches("\r\n")
        .split("\r\n")
        .map(|l| {
            if let Some(rest) = l.strip_prefix("o=- ") {
                let (id, tail) = rest.split_once(' ').expect("o=");
                let n: u64 = id.parse().expect("номер сессии — число");
                assert!(n <= i64::MAX as u64, "INT64_MAX");
                format!("o=- N {tail}")
            } else if let Some(u) = l.strip_prefix("a=ice-ufrag:") {
                assert!(u.len() == 4 && b64(u), "{u}");
                "a=ice-ufrag:U".into()
            } else if let Some(u) = l.strip_prefix("a=ice-pwd:") {
                assert!(u.len() == 24 && b64(u), "{u}");
                "a=ice-pwd:P".into()
            } else if let Some(f) = l.strip_prefix("a=fingerprint:sha-256 ") {
                let parts: Vec<&str> = f.split(':').collect();
                assert!(
                    parts.len() == 32
                        && parts.iter().all(|h| h.len() == 2 && h.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))),
                    "{f}"
                );
                "a=fingerprint:sha-256 F".into()
            } else {
                l.to_string()
            }
        })
        .collect()
}

/// `setLocalDescription`: неявное предложение, изменённый отпечаток, откат, без m-секций —
/// без сбора; повторное предложение того же транспорта — без нового сбора.
#[test]
fn set_local_description_paths() {
    let mut p = load();
    ev(&mut p, WATCH);
    ev(
        &mut p,
        "globalThis.pc = new RTCPeerConnection(); watch(pc);
         pc.setLocalDescription().then(() => log.push('implicit:' + pc.localDescription.type)); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "signalingstatechange:have-local-offer,implicit:offer", "без m-секций сбора нет");
    assert_eq!(ev(&mut p, "pc.iceGatheringState"), "new");

    ev(
        &mut p,
        "log.length = 0;
         pc.setLocalDescription({type: 'rollback'}).then(() => log.push('rb:' + pc.localDescription));
         0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "signalingstatechange:stable,rb:null");

    ev(
        &mut p,
        "log.length = 0; pc.createDataChannel('a');
         pc.createOffer().then(async o => {
           const bad = o.sdp.replace(/(a=fingerprint:sha-256 )../, '$1ZZ');
           await pc.setLocalDescription({type: 'offer', sdp: bad}).catch(e => log.push(e.name + ':' + e.message));
           await pc.setLocalDescription({type: 'offer'});
           log.push('sld');
           await pc.setLocalDescription({type: 'answer', sdp: ''}).catch(e => log.push(e.name + ':' + e.message));
           await pc.setLocalDescription({type: 'rollback'}).catch(e => log.push(e.name));
         }); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "InvalidModificationError:Failed to execute 'setLocalDescription' on 'RTCPeerConnection': The SDP does not match the previously generated SDP for this type\
         |negotiationneeded:|signalingstatechange:have-local-offer|sld\
         |InvalidStateError:Failed to execute 'setLocalDescription' on 'RTCPeerConnection': The type of the description does not match the expected signaling state.\
         |signalingstatechange:stable|icegatheringstatechange:gathering|icegatheringstatechange:new|negotiationneeded:",
        "откат первого предложения закрывает транспорт: сбор — «new»"
    );

    // Новое предложение — новый транспорт и сбор; повторное тем же транспортом — без сбора.
    ev(&mut p, "log.length = 0; pc.setLocalDescription(); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('|')"),
        "signalingstatechange:have-local-offer|icegatheringstatechange:gathering|icegatheringstatechange:complete\
         |icecandidate:null:true"
    );
    ev(
        &mut p,
        "log.length = 0; globalThis.ufrag = sdp => sdp.match(/a=ice-ufrag:(.*)/)[1];
         const before = ufrag(pc.localDescription.sdp);
         pc.createOffer().then(o => { log.push('same:' + (ufrag(o.sdp) == before)); return pc.setLocalDescription(o); })
           .then(() => log.push('re:' + pc.iceGatheringState)); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join('|')"), "same:true|re:complete");
}

/// Закрытое соединение: состояния «closed», события подавлены, ошибки Blink; легаси-колбэки.
#[test]
fn closed_and_legacy() {
    let mut p = load();
    ev(&mut p, WATCH);
    ev(
        &mut p,
        "globalThis.pc = new RTCPeerConnection(); watch(pc);
         globalThis.dc = pc.createDataChannel('c');
         pc.createOffer((o) => log.push('legacy:' + o.type + ':' + (o instanceof RTCSessionDescription)),
                        e => log.push('fail'))
           .then(v => log.push('promise:' + v)); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "promise:undefined,legacy:offer:false,negotiationneeded:");
    ev(
        &mut p,
        "log.length = 0; pc.createOffer().then(() => log.push('late')); pc.close();
         log.push([pc.signalingState, pc.iceConnectionState, pc.connectionState, pc.iceGatheringState,
                   dc.readyState].join('/'));
         pc.createOffer().catch(e => log.push(e.name + ':' + e.message));
         pc.createOffer(() => log.push('ok'), e => log.push('cb:' + e.name)).then(v => log.push('p:' + v));
         try { pc.createDataChannel('x'); } catch (e) { log.push('dc:' + e.name); }
         pc.setLocalDescription({type: 'offer'}).catch(e => log.push('sld:' + e.name)); 0",
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "closed/closed/closed/new/closed,dc:InvalidStateError,\
         InvalidStateError:Failed to execute 'createOffer' on 'RTCPeerConnection': The RTCPeerConnection's signalingState is 'closed'.,cb:InvalidStateError,p:undefined,\
         sld:InvalidStateError"
    );
}

/// Конструктор: проверки `iceServers` по Blink `ParseConfiguration`.
#[test]
fn ice_server_validation() {
    let mut p = load();
    let r = ev(
        &mut p,
        "const out = [];
         for (const s of [{}, {urls: 'nope'}, {urls: 'http://example.org'}, {urls: 'turn:t.example.org'},
                          {urls: ['stun:s.example.org', 'turns:t.example.org?transport=tcp'], username: 'u', credential: 'c'},
                          {urls: 'stun:s.example.org?x=1'}]) {
           try { new RTCPeerConnection({iceServers: [s]}); out.push('ok'); }
           catch (e) { out.push(e.name + ':' + e.message); }
         }
         out.join('|')",
    );
    assert_eq!(
        r,
        "TypeError:Failed to construct 'RTCPeerConnection': Malformed RTCIceServer\
         |SyntaxError:Failed to construct 'RTCPeerConnection': 'nope' is not a valid URL.\
         |SyntaxError:Failed to construct 'RTCPeerConnection': 'http://example.org' is not a valid stun or turn URL.\
         |InvalidAccessError:Failed to construct 'RTCPeerConnection': Both username and credential are required when the URL scheme is \"turn\" or \"turns\".\
         |ok\
         |SyntaxError:Failed to construct 'RTCPeerConnection': 'stun:s.example.org?x=1' is not a valid stun or turn URL."
    );
}

/// `RTCDataChannel`: поля из словаря, проверки Blink, `send` до открытия, `close`.
#[test]
fn data_channel() {
    let mut p = load();
    let r = ev(
        &mut p,
        "globalThis.pc = new RTCPeerConnection();
         const d = pc.createDataChannel('l', {ordered: false, maxRetransmits: 2, protocol: 'p', negotiated: true, id: 7});
         const out = [d.label, d.ordered, d.maxPacketLifeTime, d.maxRetransmits, d.protocol, d.negotiated, d.id,
                      d.readyState, d.bufferedAmount, d.binaryType, d.reliable];
         for (const init of [{negotiated: true}, {maxRetransmits: 1, maxPacketLifeTime: 1},
                             {negotiated: true, id: 65535}, {negotiated: true, id: 7}]) {
           try { pc.createDataChannel('', init); out.push('ok'); } catch (e) { out.push(e.name + ':' + e.message); }
         }
         try { d.send('x'); } catch (e) { out.push(e.name + ':' + e.message); }
         out.join('|')",
    );
    assert_eq!(
        r,
        "l|false||2|p|true|7|connecting|0|arraybuffer|false\
         |TypeError:Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannel must have id set if negotiated is true\
         |TypeError:Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannel cannot have both max retransmits and max lifetime\
         |TypeError:Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannel cannot have id > 65534\
         |OperationError:Failed to execute 'createDataChannel' on 'RTCPeerConnection': RTCDataChannel creation failed\
         |InvalidStateError:Failed to execute 'send' on 'RTCDataChannel': RTCDataChannel.readyState is not 'open'"
    );
    ev(
        &mut p,
        "globalThis.log = []; globalThis.c = pc.createDataChannel('z');
         c.onclosing = () => log.push('closing'); c.onclose = e => log.push('close:' + c.readyState);
         c.close(); log.push(c.readyState); c.binaryType = 'blob'; log.push(c.binaryType); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "closing,blob,close:closed");
}

/// `RTCSessionDescription` и `RTCPeerConnectionIceEvent`, созданные скриптом.
#[test]
fn description_and_ice_event() {
    let mut p = load();
    let r = ev(
        &mut p,
        "const d = new RTCSessionDescription({type: 'offer'});
         const a = JSON.stringify(d.toJSON());
         d.sdp = null; d.type = null;
         const e = new RTCPeerConnectionIceEvent('icecandidate');
         [a, JSON.stringify(d), e.candidate, e.isTrusted, e.bubbles].join('|')",
    );
    assert_eq!(r, "{\"type\":\"offer\",\"sdp\":\"\"}|{\"type\":null,\"sdp\":null}||false|false");
}
