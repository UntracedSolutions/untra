//! Web Audio (`untra-dom` `webaudio/`, движок `untra-audio`): оба сценария `harness/collect/fp.js`
//! как страница, числа — эталон Chrome из `crates/audio/tests/it/{chrome,analyser}.rs`, исключения —
//! по Blink `modules/webaudio/*.cc`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

/// Профиль aarch64 (эталон Linux x64 с другой архитектурой и производной от неё подсказкой
/// `Sec-CH-UA-Arch`): ядро осциллятора Neon.
fn load_neon() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json")
        .replacen("\"arch\": \"x86_64\"", "\"arch\": \"aarch64\"", 1)
        .replacen("\"architecture\": \"x86\"", "\"architecture\": \"arm\"", 1);
    let report = untra_profile::validate(&text, None);
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let p = report.profile.expect("профиль");
    assert_eq!(p.meta.os.arch, untra_profile::types::Arch::Aarch64);
    load_with(p)
}

/// Профиль windows-x64: ядро осциллятора Sse2 и план БПФ AVX на любом хосте (эталон Chrome x86-64).
fn load() -> Page {
    load_profile(include_str!("../../../profile/examples/windows-x64-cft157-ref.json"))
}

fn load_profile(text: &str) -> Page {
    load_with(untra_profile::load(text).expect("пример профиля"))
}

fn load_with(profile: untra_profile::Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

/// Выполняет асинхронный сценарий; результат — `globalThis.out`.
fn run(p: &mut Page, src: &str) -> String {
    let wrapped = format!(
        "globalThis.out = 'не завершено';
         (async () => {{ {src} }})().then(v => {{ globalThis.out = String(v); }}, e => {{ globalThis.out = 'ошибка ' + e; }});"
    );
    p.evaluate(&wrapped).expect("запуск");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(20) });
    p.evaluate("String(globalThis.out)").expect("out")
}

const SHA: &str = "const sha = async a => [...new Uint8Array(await crypto.subtle.digest('SHA-256', a))]
    .map(x => x.toString(16).padStart(2, '0')).join('');";

/// Сверка с эталоном Chrome x86 на любом хосте: план БПФ таблиц волн — по архитектуре профиля (ADR 143).
#[test]
fn fpjs_audio_scenario_matches_chrome() {
    let mut p = load();
    let got = run(
        &mut p,
        &format!(
            "{SHA}
            const ctx = new OfflineAudioContext(1, 5000, 44100);
            const osc = ctx.createOscillator();
            osc.type = 'triangle';
            osc.frequency.value = 10000;
            const comp = ctx.createDynamicsCompressor();
            comp.threshold.value = -50; comp.knee.value = 40; comp.ratio.value = 12;
            comp.attack.value = 0; comp.release.value = 0.25;
            osc.connect(comp);
            comp.connect(ctx.destination);
            osc.start(0);
            const buf = await ctx.startRendering();
            const data = buf.getChannelData(0);
            let sum = 0;
            for (let i = 4500; i < 5000; i++) sum += Math.abs(data[i]);
            return [sum, comp.reduction, await sha(new Uint8Array(data.buffer.slice(0))),
                    buf.length, buf.sampleRate, buf.numberOfChannels, buf.getChannelData(0) === data].join(' ');"
        ),
    );
    assert_eq!(
        got,
        "124.04347776696522 -20.538288116455078 0d6f33df90bb7c70e12339d9c128f988eee40e58e1c53912b0df4445f927e95e \
         5000 44100 1 true"
    );
}

#[test]
fn fpjs_analyser_triangle_matches_chrome() {
    let mut p = load();
    let got = run(
        &mut p,
        &format!(
            "{SHA}
            const ctx = new OfflineAudioContext(1, 44100, 44100);
            const o = ctx.createOscillator();
            o.type = 'triangle'; o.frequency.value = 10000;
            const an = ctx.createAnalyser();
            o.connect(an); an.connect(ctx.destination); o.start(0);
            await ctx.startRendering();
            const f = new Float32Array(an.frequencyBinCount);
            an.getFloatFrequencyData(f);
            return [f[0], f[1], f[2], f[3], await sha(new Uint8Array(f.buffer))].join(' ');"
        ),
    );
    assert_eq!(
        got,
        "-158.90011596679688 -163.05738830566406 -177.36563110351562 -196.2708740234375 \
         336dfb58a791d8df21fbc4653984fa1549639fd3e9ab7c03bcc97ccc6751bff4"
    );
}

/// CreepJS (`tests/chrome/creepjs.html`): компрессор ведёт и в анализатор без выхода, и в destination;
/// числа и хеши — Chrome, `crates/audio/tests/it/analyser.rs::creepjs_audio`.
#[test]
fn creepjs_analyser_scenario_matches_chrome() {
    let mut p = load();
    let got = run(
        &mut p,
        &format!(
            "{SHA}
            const ctx = new OfflineAudioContext(1, 5000, 44100);
            const an = ctx.createAnalyser();
            const o = ctx.createOscillator();
            const k = ctx.createDynamicsCompressor();
            o.type = 'triangle'; o.frequency.value = 10000;
            k.threshold.value = -50; k.knee.value = 40; k.attack.value = 0;
            o.connect(k); k.connect(an); k.connect(ctx.destination);
            o.start(0);
            const buf = await ctx.startRendering();
            const f = new Float32Array(an.frequencyBinCount); an.getFloatFrequencyData(f);
            const t = new Float32Array(an.fftSize); an.getFloatTimeDomainData(t);
            const abs = a => a.reduce((s, x) => s + Math.abs(x), 0);
            const d = buf.getChannelData(0);
            return [abs(d.subarray(4500)), abs(f), abs(t), k.reduction,
                    await sha(new Uint8Array(d.buffer.slice(0))), await sha(new Uint8Array(f.buffer)),
                    await sha(new Uint8Array(t.buffer))].join(' ');"
        ),
    );
    assert_eq!(
        got,
        "124.04347776696522 164539.10746383667 502.59992877283 -20.538288116455078 \
         0d6f33df90bb7c70e12339d9c128f988eee40e58e1c53912b0df4445f927e95e \
         9bfe5b737cc155880fc17af45f5f0af55b4597f99eca0a7b2f0e0024e295f5b8 \
         ac91d3c7861c617a1b04cde8fbcad186d2b65157ebf5ef6eed23bde298e505a9"
    );
}

/// FingerprintJS: `oncomplete` + `startRendering()` без ожидания промиса, сумма как у промиса и эталона.
#[test]
fn fpjs_oncomplete_path_matches_chrome() {
    let mut p = load();
    let got = run(
        &mut p,
        "const ctx = new OfflineAudioContext(1, 5000, 44100);
         const before = ctx.oncomplete;
         const osc = ctx.createOscillator();
         osc.type = 'triangle'; osc.frequency.value = 10000;
         const comp = ctx.createDynamicsCompressor();
         comp.threshold.value = -50; comp.knee.value = 40; comp.ratio.value = 12;
         comp.attack.value = 0; comp.release.value = 0.25;
         osc.connect(comp); comp.connect(ctx.destination); osc.start(0);
         const log = [];
         const fromEvent = new Promise(res => {
           ctx.oncomplete = e => {
             log.push(e.type, e.constructor.name, e instanceof Event, ctx.state, e.target === ctx);
             const d = e.renderedBuffer.getChannelData(0);
             let s = 0; for (let i = 4500; i < 5000; i++) s += Math.abs(d[i]);
             res([s, e.renderedBuffer]);
           };
         });
         const promise = ctx.startRendering();
         const [sum, evBuf] = await fromEvent;
         const buf = await promise;
         return [String(before), sum, buf === evBuf, log.join(',')].join(' ');",
    );
    assert_eq!(
        got,
        "null 124.04347776696522 true complete,OfflineAudioCompletionEvent,true,closed,true"
    );
}

#[test]
fn complete_listener_and_statechange() {
    let mut p = load();
    let got = run(
        &mut p,
        "const ctx = new OfflineAudioContext(1, 256, 44100);
         const log = [];
         ctx.addEventListener('complete', e => log.push('complete:' + e.renderedBuffer.length));
         const gone = () => log.push('removed');
         ctx.addEventListener('complete', gone); ctx.removeEventListener('complete', gone);
         ctx.addEventListener('statechange', () => log.push('statechange:' + ctx.state));
         ctx.onstatechange = () => log.push('on:' + ctx.state);
         const initial = [String(ctx.oncomplete), ctx.onstatechange === null].join();
         ctx.startRendering();
         const stateNow = ctx.state;
         await new Promise(r => setTimeout(r, 10));
         const ev = new OfflineAudioCompletionEvent('complete', { renderedBuffer: ctx.createBuffer(1, 3, 44100) });
         return [initial, stateNow, log.join('|'), ev.renderedBuffer.length, ctx.dispatchEvent(new Event('x'))].join(' ');",
    );
    assert_eq!(
        got,
        "null,false running statechange:running|on:running|complete:256|statechange:closed|on:closed 3 true"
    );
}

#[test]
fn ended_event_fires_for_stopped_source() {
    let mut p = load();
    let got = run(
        &mut p,
        "const ctx = new OfflineAudioContext(1, 4096, 44100);
         const log = [];
         const a = ctx.createOscillator(), b = ctx.createOscillator(), c = ctx.createOscillator();
         const before = a.onended;
         a.onended = e => log.push('a:' + e.type + ':' + (e.target === a));
         b.addEventListener('ended', () => log.push('b'));
         c.onended = () => log.push('c');
         for (const o of [a, b, c]) o.connect(ctx.destination);
         a.start(0); a.stop(0.01);
         b.start(0); b.stop(0.02);
         c.start(0);
         await ctx.startRendering();
         await new Promise(r => setTimeout(r, 10));
         return [String(before), log.join(',')].join(' ');",
    );
    assert_eq!(got, "null a:ended:true,b");
}

#[test]
/// Тексты: Blink `exception_messages.cc:307-316` (`IndexOutsideRange`), `audio_handler.cc:213-235`,
/// `dynamics_compressor_handler.cc:141-184`; у офлайн-назначения переопределений нет.
fn channel_config_follows_blink() {
    let mut p = load();
    let got = run(
        &mut p,
        "const ctx = new OfflineAudioContext(2, 128, 44100);
         const g = ctx.createGain(), k = ctx.createDynamicsCompressor(), d = ctx.destination;
         const nodes = [ctx.createOscillator(), g, k, ctx.createAnalyser(), d];
         const out = nodes.map(n => [n.channelCount, n.channelCountMode, n.channelInterpretation].join('/'));
         g.channelCount = 1; g.channelCountMode = 'explicit'; g.channelInterpretation = 'discrete';
         out.push([g.channelCount, g.channelCountMode, g.channelInterpretation].join('/'));
         const err = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
         out.push(err(() => { g.channelCount = 0; }));
         out.push(err(() => { g.channelCount = 33; }));
         out.push(err(() => { k.channelCountMode = 'max'; }));
         out.push(err(() => { k.channelCount = 3; }));
         out.push(err(() => { k.channelCount = 0; }));
         out.push(err(() => { d.channelCount = 1; d.channelCountMode = 'max'; }) + ' ' + d.channelCount + d.channelCountMode);
                  return out.join(' ; ');",
    );
    assert_eq!(
        got,
        "2/max/speakers ; 2/max/speakers ; 2/clamped-max/speakers ; 2/max/speakers ; 2/explicit/speakers ; \
         1/explicit/discrete ; \
         NotSupportedError: Failed to set the 'channelCount' property on 'AudioNode': The channel count provided (0) is outside the range [1, 32]. ; \
         NotSupportedError: Failed to set the 'channelCount' property on 'AudioNode': The channel count provided (33) is outside the range [1, 32]. ; \
         NotSupportedError: Failed to set the 'channelCountMode' property on 'AudioNode': The provided value 'max' is not an allowed value for ChannelCountMode ; \
         NotSupportedError: Failed to set the 'channelCount' property on 'AudioNode': The channelCount provided (3) is outside the range [1, 2]. ; \
         NotSupportedError: Failed to set the 'channelCount' property on 'AudioNode': The channelCount provided (0) is outside the range [1, 2]. ; \
         ok 1max"
    );
}

#[test]
fn exception_messages_follow_blink() {
    let mut p = load();
    let got = run(
        &mut p,
        "const m = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
         return [
           m(() => new OfflineAudioContext(1, 0, 44100)),
           m(() => new OfflineAudioContext(0, 128, 44100)),
           m(() => new OfflineAudioContext(1, 128, 100)),
           m(() => new OfflineAudioContext(1, 128, 44100).createOscillator().stop(0)),
           m(() => { const o = new OfflineAudioContext(1, 128, 44100).createOscillator(); o.start(); o.start(); }),
         ].join(' | ');",
    );
    assert_eq!(
        got,
        "NotSupportedError: Failed to construct 'OfflineAudioContext': The number of frames provided (0) is less than the minimum bound (1). | \
         NotSupportedError: Failed to construct 'OfflineAudioContext': The number of channels provided (0) is outside the range [1, 32]. | \
         NotSupportedError: Failed to construct 'OfflineAudioContext': The sampleRate provided (100) is outside the range [3000, 768000]. | \
         InvalidStateError: Failed to execute 'stop' on 'AudioScheduledSourceNode': cannot call stop without calling start first. | \
         InvalidStateError: Failed to execute 'start' on 'AudioScheduledSourceNode': cannot call start more than once."
    );
}

#[test]
fn exceptions_follow_blink() {
    let mut p = load();
    let got = run(
        &mut p,
        "const name = f => { try { f(); return 'ok'; } catch (e) { return e.name; } };
         const ctx = new OfflineAudioContext(1, 128, 44100);
         const osc = ctx.createOscillator();
         const an = ctx.createAnalyser();
         const other = new OfflineAudioContext(1, 128, 44100);
         const r = [
           name(() => { an.fftSize = 16; }),
           name(() => { an.fftSize = 65536; }),
           name(() => { an.fftSize = 1000; }),
           name(() => { an.fftSize = 64; }),
           name(() => { an.smoothingTimeConstant = 2; }),
           name(() => { an.minDecibels = 0; }),
           name(() => osc.stop(0)),
           name(() => osc.start(-1)),
           name(() => osc.start(0)),
           name(() => osc.start(0)),
           name(() => osc.connect(other.destination)),
           name(() => osc.connect(ctx.destination, 5)),
           name(() => new OfflineAudioContext(0, 128, 44100)),
           name(() => new OfflineAudioContext(1, 0, 44100)),
           name(() => new OfflineAudioContext(1, 128, 100)),
           name(() => ctx.createBuffer(1, 0, 44100)),
           name(() => ctx.createBuffer(1, 10, 44100).getChannelData(1)),
           name(() => OfflineAudioContext.prototype.length),
         ];
         const p1 = ctx.startRendering();
         const again = await ctx.startRendering().then(() => 'ok', e => e.name);
         await p1;
         const after = await ctx.startRendering().then(() => 'ok', e => e.name);
         r.push(again, after, ctx.state);
         return r.join(' ');",
    );
    // fftSize 16/65536/1000, 64, smoothing 2, minDecibels >= max, stop до start, start(-1), start, повтор start,
    // чужой контекст, выход 5, конструктор 0 каналов / 0 кадров / частота 100, createBuffer(.., 0, ..),
    // getChannelData(1), прототип без `this`, startRendering во время / после рендера, state после.
    assert_eq!(
        got,
        "IndexSizeError IndexSizeError IndexSizeError ok IndexSizeError IndexSizeError InvalidStateError RangeError ok \
         InvalidStateError InvalidAccessError IndexSizeError NotSupportedError NotSupportedError NotSupportedError \
         NotSupportedError IndexSizeError TypeError InvalidStateError InvalidStateError closed"
    );
}

#[test]
fn param_defaults_and_ranges() {
    let mut p = load();
    let got = run(
        &mut p,
        "const ctx = new OfflineAudioContext(2, 256, 48000);
         const g = ctx.createGain();
         const o = ctx.createOscillator();
         const k = ctx.createDynamicsCompressor();
         const b = ctx.createBuffer(2, 8, 22050);
         g.gain.value = 0.5;
         return [ctx.sampleRate, ctx.length, ctx.currentTime, ctx.state, ctx.destination.maxChannelCount,
                 ctx.destination.numberOfInputs, ctx.destination.numberOfOutputs,
                 g.gain.value, g.gain.defaultValue, o.frequency.defaultValue, o.frequency.minValue,
                 o.frequency.maxValue, o.detune.defaultValue, o.type,
                 k.threshold.defaultValue, k.knee.defaultValue, k.ratio.defaultValue,
                 k.attack.defaultValue.toFixed(3), k.release.defaultValue, k.reduction,
                 b.length, b.sampleRate, b.numberOfChannels, b.duration.toFixed(6),
                 Object.prototype.toString.call(g), g.context === ctx].join(' ');",
    );
    assert_eq!(
        got,
        "48000 256 0 suspended 2 1 0 0.5 1 440 -24000 24000 0 sine -24 30 12 0.003 0.25 0 8 22050 2 0.000363 \
         [object GainNode] true"
    );
}

/// `OfflineAudioContext::Create(options)` (`offline_audio_context.cc:162-187`) и IDL-словарь
/// `offline_audio_context_options.idl`: тот же рендер, что у позиционной формы. Оба ядра осциллятора.
#[test]
fn options_constructor_renders_like_positional() {
    for load in [load, load_neon] {
        let mut p = load();
        let got = run(
            &mut p,
            "const render = async ctx => {
               const o = ctx.createOscillator(); o.type = 'triangle'; o.frequency.value = 1000;
               o.connect(ctx.destination); o.start(0);
               const b = await ctx.startRendering();
               return [b.numberOfChannels, b.length, b.sampleRate, [...b.getChannelData(0)].join(',')];
             };
             const a = await render(new OfflineAudioContext(1, 4410, 44100));
             const d = await render(new OfflineAudioContext({ length: 4410, sampleRate: 44100 }));
             const e = await render(new OfflineAudioContext({ numberOfChannels: 1, length: 4410, sampleRate: 44100, renderSizeHint: 'default' }));
             const two = new OfflineAudioContext({ numberOfChannels: 2, length: 128, sampleRate: 44100 });
             return [String(a[3] === d[3]), String(a[3] === e[3]), a.slice(0, 3), d.slice(0, 3),
                     two.destination.channelCount, two.length, two.sampleRate].join(' ');",
        );
        assert_eq!(got, "true true 1,4410,44100 1,4410,44100 2 128 44100");
    }
}

#[test]
fn options_constructor_errors_follow_blink() {
    let mut p = load();
    let got = run(
        &mut p,
        "const m = f => { try { f(); return 'ok'; } catch (e) { return e.name + ': ' + e.message; } };
         return [
           m(() => new OfflineAudioContext({ sampleRate: 44100 })),
           m(() => new OfflineAudioContext({ length: 128 })),
           m(() => new OfflineAudioContext({ length: 0, sampleRate: 44100 })),
           m(() => new OfflineAudioContext({ numberOfChannels: 0, length: 128, sampleRate: 44100 })),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 100 })),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 44100, renderSizeHint: 0 })),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 3000, renderSizeHint: 18001 })),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 44100, renderSizeHint: 'bogus' })),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 44100, renderSizeHint: 'hardware' })),
           m(() => new OfflineAudioContext()),
           m(() => new OfflineAudioContext(1, 128)),
           m(() => new OfflineAudioContext({ length: 128, sampleRate: 44100 }, 1)),
           String(OfflineAudioContext.length),
         ].join(' | ');",
    );
    let c = "Failed to construct 'OfflineAudioContext'";
    let o = "OfflineAudioContextOptions";
    assert_eq!(
        got,
        format!(
            "TypeError: {c}: Failed to read the 'length' property from '{o}': Required member is undefined. | \
             TypeError: {c}: Failed to read the 'sampleRate' property from '{o}': Required member is undefined. | \
             NotSupportedError: {c}: The number of frames provided (0) is less than the minimum bound (1). | \
             NotSupportedError: {c}: The number of channels provided (0) is outside the range [1, 32]. | \
             NotSupportedError: {c}: The sampleRate provided (100) is outside the range [3000, 768000]. | \
             NotSupportedError: {c}: The renderSizeHint provided (0) is outside the range [1, 264600]. | \
             NotSupportedError: {c}: The renderSizeHint provided (18001) is outside the range [1, 18000]. | \
             TypeError: {c}: Failed to read the 'renderSizeHint' property from '{o}': The provided value 'bogus' is not a valid enum value of type AudioContextRenderSizeCategory. | \
             ok | \
             TypeError: {c}: 1 argument required, but only 0 present. | \
             TypeError: {c}: Overload resolution failed. | \
             TypeError: {c}: Overload resolution failed. | 1"
        )
    );
}
