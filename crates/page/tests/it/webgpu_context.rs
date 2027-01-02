//! WebGPU без устройства (ADR 162): проверки `GPUAdapter.requestDevice` в порядке Chrome (Blink
//! `gpu_adapter.cc`, `gpu_supported_limits.cc`; Dawn `Adapter.cpp`, `Limits.cpp`), `GPUCanvasContext`
//! без настройки (`gpu_canvas_context.cc`) и запасной путь страницы на WebGL.
//! Страница для сверки с Chrome — `harness/pages/s-webgpu/`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

use super::webgl_triangle::{angle_webgl2, swiftshader_profile};
use super::worker_permissions as w;

fn gpu_profile() -> Profile {
    untra_profile::load(include_str!("../../../profile/examples/windows-x64-chrome157.json")).expect("профиль с GPU")
}

fn load(url: &str, profile: Profile) -> Page {
    load_shared(url, &Arc::new(profile))
}

/// Страница с общим экземпляром профиля — как заходы одного сеанса.
fn load_shared(url: &str, profile: &Arc<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: Some(profile.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка");
    ev(&mut p, LIB);
    p
}

fn page() -> Page {
    load("https://a.test/", gpu_profile())
}

/// Страница с WebGL и адаптерами WebGPU.
fn webgl_page() -> Page {
    angle_webgl2();
    let mut profile = swiftshader_profile();
    profile.gpu.webgpu = gpu_profile().gpu.webgpu;
    let mut p = load("https://a.test/", profile);
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    p
}

/// Часы страницы — на `ms` вперёд.
fn wait(p: &mut Page, ms: u32) {
    ev(p, &format!("globalThis.waited = false; setTimeout(() => waited = true, {ms}); 0"));
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(600) });
    assert_eq!(ev(p, "waited"), "true");
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `say` — вид и текст ошибки; `dev(f)` — исход `requestDevice(f(limits))` у нового адаптера;
/// `tr` — итог или ошибка синхронного вызова; `cv` — холст 20×10.
const LIB: &str = "globalThis.say = e => (e instanceof DOMException ? e.name : e.constructor.name) + ': ' + e.message; \
    globalThis.dev = async f => { const a = await navigator.gpu.requestAdapter(); \
        return a.requestDevice(f(a.limits)).then(d => 'device', say) }; \
    globalThis.tr = f => { try { return String(f()) } catch (e) { return say(e) } }; \
    globalThis.cv = () => { const c = document.createElement('canvas'); c.width = 20; c.height = 10; return c }; 0";

const PRE: &str = "Failed to execute 'requestDevice' on 'GPUAdapter': ";

fn dev(p: &mut Page, descriptor: &str) -> String {
    let got = ev(p, &format!("dev(L => ({descriptor}))"));
    assert!(got.contains(PRE), "отказ без имени метода: {got}");
    got.replacen(PRE, "", 1)
}

/// Blink `GPUSupportedLimits::Populate`: записи запроса по порядку, первая негодная — отказ.
#[test]
fn request_device_checks_limits_in_page_order() {
    let mut p = page();
    let unknown = "OperationError: The limit \"nope\" with a non-undefined value is not recognized.";
    let over = |n: &str, v: &str| format!("OperationError: Required {n} limit ({v}) exceeds the maximum representable value for its type.");
    assert_eq!(dev(&mut p, "{requiredLimits: {nope: 1}}"), unknown);
    assert_eq!(dev(&mut p, "{requiredLimits: {maxBindGroups: 4294967295}}"), over("maxBindGroups", "4294967295"));
    assert_eq!(dev(&mut p, "{requiredLimits: {maxBindGroups: 2 ** 40}}"), over("maxBindGroups", "1099511627776"));
    assert_eq!(dev(&mut p, "{requiredLimits: {nope: 1, maxBindGroups: 4294967295}}"), unknown);
    assert_eq!(dev(&mut p, "{requiredLimits: {maxBindGroups: 4294967295, nope: 1}}"), over("maxBindGroups", "4294967295"));
    // 64-битный предел того же значения — обычный: его отвергает уже адаптер.
    assert!(dev(&mut p, "{requiredLimits: {maxBufferSize: 2 ** 52}}").contains("is greater than the supported limit"));
    // Пределы проверяются раньше возможностей.
    assert_eq!(dev(&mut p, "{requiredFeatures: ['texture-compression-astc'], requiredLimits: {nope: 1}}"), unknown);
}

/// Известный предел со значением `undefined` пропущен молча; неизвестный — предупреждение консоли.
#[test]
fn unknown_undefined_limit_only_warns() {
    // Образец — у другой страницы: больше двух годных запросов документ не проведёт (счёт потерь).
    let plain = dev(&mut page(), "{}");
    let mut p = page();
    assert_eq!(dev(&mut p, "{requiredLimits: {maxBindGroups: undefined}}"), plain);
    assert!(p.console_log().is_empty());
    assert_eq!(dev(&mut p, "{requiredLimits: {nope: undefined}}"), plain);
    let log = p.console_log();
    let m = log.iter().map(|m| (m.source, m.level, m.text.as_str())).collect::<Vec<_>>();
    assert_eq!(m, [(Some("rendering"), "warning", "The limit \"nope\" is not recognized.")]);
}

/// Возможность из перечисления, которой у адаптера нет, — `TypeError` раньше проверок Dawn.
#[test]
fn request_device_checks_features_before_adapter_limits() {
    let mut p = page();
    let no = "TypeError: Unsupported feature: texture-compression-astc";
    assert_eq!(ev(&mut p, "navigator.gpu.requestAdapter().then(a => a.features.has('texture-compression-astc'))"), "false");
    assert_eq!(dev(&mut p, "{requiredFeatures: ['texture-compression-astc']}"), no);
    assert_eq!(dev(&mut p, "{requiredFeatures: ['texture-compression-astc'], requiredLimits: {maxBindGroups: L.maxBindGroups + 1}}"), no);
    assert!(dev(&mut p, "{requiredFeatures: ['bogus']}").contains("'bogus' is not a valid enum value of type GPUFeatureName"));
}

/// Dawn `ValidateLimits`: первый нарушенный предел порядка `LIMITS`, а не запроса страницы.
#[test]
fn request_device_checks_limits_against_adapter_in_dawn_order() {
    let mut p = page();
    let n = |p: &mut Page, k: &str| ev(p, &format!("navigator.gpu.requestAdapter().then(a => a.limits.{k})")).parse::<u64>().expect("предел");
    let (groups, buffer, align) = (n(&mut p, "maxBindGroups"), n(&mut p, "maxBufferSize"), n(&mut p, "minUniformBufferOffsetAlignment"));
    let msg = |why: String, k: &str| format!("OperationError: {why}\n - While validating {k}\n - While validating required limits\n");
    let greater = |v: u64| format!("Required limit ({}) is greater than the supported limit ({v}).", v + 1);
    assert_eq!(dev(&mut p, "{requiredLimits: {maxBindGroups: L.maxBindGroups + 1}}"), msg(greater(groups), "maxBindGroups"));
    assert_eq!(
        dev(&mut p, "{requiredLimits: {maxBindGroups: L.maxBindGroups + 1, maxBufferSize: L.maxBufferSize + 1}}"),
        msg(greater(buffer), "maxBufferSize")
    );
    let k = "minUniformBufferOffsetAlignment";
    assert_eq!(
        dev(&mut p, &format!("{{requiredLimits: {{{k}: L.{k} / 2}}}}")),
        msg(format!("Required limit ({}) is lower than the supported limit ({align}).", align / 2), k)
    );
    assert_eq!(
        dev(&mut p, &format!("{{requiredLimits: {{{k}: L.{k} + 1}}}}")),
        msg(format!("Required limit ({}) is not a power of two.", align + 1), k)
    );
}

/// Первый годный запрос отклоняется асинхронно, после микрозадачи, и теряет связь; повтор у того же
/// адаптера отвечает тем же текстом (что сразу — [`lost_link_rejects_at_once`]).
#[test]
fn request_device_rejects_later_and_repeats() {
    let mut p = page();
    let got = ev(
        &mut p,
        "(async () => { const a = await navigator.gpu.requestAdapter(), log = []; \
            const r = a.requestDevice(), q = a.requestDevice({requiredLimits: {nope: 1}}); \
            const all = [r.catch(e => log.push('device')), q.catch(e => log.push('limit'))]; \
            Promise.resolve().then(() => log.push('micro')); log.push('sync'); await Promise.all(all); \
            const e1 = await r.catch(say), e2 = await a.requestDevice().catch(say); \
            return [log.join(), r instanceof Promise, e1 === e2, e1.split(':')[0]].join('|') })()",
    );
    assert_eq!(got, "sync,limit,micro,device|true|true|OperationError");
}

/// Отказ создания — потеря связи с процессом GPU: её прежние адаптеры отказывают сразу (раньше
/// микрозадачи) и пределов уже не проверяют, проверки Blink остаются. Это снято с Chrome 157 (процесс
/// GPU завершён извне). Проверка предела у нового адаптера — по исходникам (связь новая), не снята.
#[test]
fn lost_link_rejects_at_once() {
    let mut p = page();
    let lost = format!("OperationError: {PRE}A valid external Instance reference no longer exists.");
    let got = ev(
        &mut p,
        "(async () => { const a = await navigator.gpu.requestAdapter(), b = await navigator.gpu.requestAdapter(), log = []; \
            const over = x => x.requestDevice({requiredLimits: {maxBindGroups: x.limits.maxBindGroups + 1}}).catch(say); \
            log.push(await a.requestDevice().catch(say)); \
            const q = over(b).then(e => log.push(e)); Promise.resolve().then(() => 0).then(() => 0).then(() => log.push('micro')); \
            log.push('sync'); await q; await 0; await 0; await 0; \
            log.push(await b.requestDevice({requiredLimits: {nope: 1}}).catch(say), await over(await navigator.gpu.requestAdapter())); \
            return log.join('|') })()",
    );
    let got: Vec<&str> = got.split('|').collect();
    assert_eq!(got[..4], [lost.as_str(), "sync", lost.as_str(), "micro"]);
    assert_eq!(got[4], format!("OperationError: {PRE}The limit \"nope\" with a non-undefined value is not recognized."));
    assert!(got[5].contains("is greater than the supported limit"), "{got:?}");
}

/// Предел выше адаптера — ещё и предупреждение консоли (Blink `GPUDevice::OnDeviceLost`); снято с
/// Chrome 157.
#[test]
fn adapter_limit_failure_warns_in_console() {
    let mut p = page();
    let groups: u64 = ev(&mut p, "navigator.gpu.requestAdapter().then(a => a.limits.maxBindGroups)").parse().expect("предел");
    dev(&mut p, "{requiredLimits: {maxBindGroups: L.maxBindGroups + 1}}");
    let want = format!(
        "Failed to create device:\nRequired limit ({}) is greater than the supported limit ({groups}).\n \
         - While validating maxBindGroups\n - While validating required limits\n",
        groups + 1
    );
    let log = p.console_log();
    let m = log.iter().map(|m| (m.source, m.level, m.text.as_str())).collect::<Vec<_>>();
    assert_eq!(m, [(Some("rendering"), "warning", want.as_str())]);
}

/// Повтор внутри документа доходит до `null`: прощается одна потеря связи за две минуты (порог и срок
/// Chrome `Are3DAPIsBlockedAtTime`, по исходникам; счёт на документ — наш). WebGL остаётся (ADR 162).
#[test]
fn repeated_losses_close_adapters() {
    let mut p = webgl_page();
    let adapter = "navigator.gpu.requestAdapter().then(String)";
    let lost = format!("OperationError: {PRE}A valid external Instance reference no longer exists.");
    assert_eq!(ev(&mut p, "dev(L => ({}))"), lost);
    // Два запроса в пути по одной связи — одна потеря.
    assert_eq!(ev(&mut p, "Promise.all([dev(L => ({})), dev(L => ({}))]).then(a => a.join('|'))"), format!("{lost}|{lost}"));
    assert!(p.console_log().is_empty());
    assert_eq!(ev(&mut p, adapter), "null");
    let log = p.console_log();
    let m = log.iter().map(|m| (m.source, m.level, m.text.as_str())).collect::<Vec<_>>();
    assert_eq!(m, [(Some("rendering"), "warning", "Failed to create WebGPU Context Provider")]);
    assert_eq!(ev(&mut p, "['webgl', 'webgl2'].map(t => cv().getContext(t).isContextLost()).join()"), "false,false");
    wait(&mut p, 121_000);
    assert_eq!(ev(&mut p, adapter), "[object GPUAdapter]");
}

/// Счёт потерь — свой у каждого документа: повторные заходы одного сеанса, на тот же хост и на
/// разные, всегда получают адаптер, сколько бы потерь ни было раньше.
#[test]
fn repeated_visits_always_get_adapter() {
    let session = Arc::new(gpu_profile());
    let adapter = "navigator.gpu.requestAdapter().then(String)";
    for host in ["a", "a", "a", "a", "a", "a", "b", "c", "d", "e", "f", "a"] {
        let mut p = load_shared(&format!("https://{host}.test/"), &session);
        assert_eq!(ev(&mut p, adapter), "[object GPUAdapter]", "{host}");
        for _ in 0..2 {
            assert!(dev(&mut p, "{}").starts_with("OperationError: "), "{host}");
        }
        assert!(p.console_log().is_empty(), "{host}");
        assert_eq!(ev(&mut p, adapter), "null", "{host}");
    }
}

/// Кадр и родитель не делят счёт, в обе стороны; новый кадр начинает с нуля. Воркер не проверен:
/// `WorkerNavigator.gpu` вне среза (долг SPEC `untra-dom`).
#[test]
fn frames_count_losses_separately() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.add = () => document.body.appendChild(document.createElement('iframe')).contentWindow; \
            globalThis.ask = w => w.navigator.gpu.requestAdapter().then(String); \
            globalThis.lose = async w => { for (let i = 0; i < 2; i++) \
                await (await w.navigator.gpu.requestAdapter()).requestDevice().catch(() => 0) }; 0",
    );
    let got = ev(
        &mut p,
        "(async () => { const log = [], f = add(); await lose(f); log.push(await ask(f), await ask(window)); \
            await lose(window); log.push(await ask(window), await ask(add())); return log.join() })()",
    );
    assert_eq!(got, "null,[object GPUAdapter],null,[object GPUAdapter]");
}

/// Кадр снят с живым адаптером и ожидающим `requestDevice`: обещание не завершается, страница работает
/// дальше.
#[test]
fn frame_removed_with_pending_request() {
    let mut p = page();
    let got = ev(
        &mut p,
        "(async () => { globalThis.settled = []; globalThis.kept = []; \
            for (let i = 0; i < 2; i++) { const f = document.createElement('iframe'); document.body.append(f); \
                const a = await f.contentWindow.navigator.gpu.requestAdapter(); kept.push(a); \
                a.requestDevice().then(() => settled.push('device'), () => settled.push('error')); f.remove() } \
            return kept.map(String).join() })()",
    );
    assert_eq!(got, "[object GPUAdapter],[object GPUAdapter]");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
    assert_eq!(ev(&mut p, "settled.length + ',' + kept.every(a => a.limits.maxBindGroups > 0)"), "0,true");
    assert!(dev(&mut p, "{}").starts_with("OperationError: "));
    assert!(p.console_log().is_empty());
}

/// Холст держит один контекст: тот же тип — тот же объект, другой — `null`, в обе стороны. Контроль —
/// свободный холст: тот же тип на нём создаётся, значит `null` у занятого — от занятости.
#[test]
fn canvas_has_single_context() {
    let mut p = webgl_page();
    let gpu = "[object GPUCanvasContext]";
    // `webgl`/`webgl2` у `OffscreenCanvas` пока нет и на свободном холсте (долг SPEC `untra-dom`), холст
    // остаётся свободным. Появятся — ожидание станет тем же, что у элемента.
    for (make, free, back) in [
        ("cv()", "true,true,true,true", "null,null,null,null".to_string()),
        ("new OffscreenCanvas(20, 10)", "true,true,false,false", format!("null,null,{gpu},{gpu}")),
    ] {
        let src = format!(
            "(() => {{ const c = {make}, g = c.getContext('webgpu'), types = ['2d', 'bitmaprenderer', 'webgl', 'webgl2']; \
                const head = [g instanceof GPUCanvasContext, g === c.getContext('webgpu', {{alpha: false}}), g.canvas === c]; \
                const taken = types.map(t => c.getContext(t)), spare = types.map(() => {make}); \
                const free = types.map((t, i) => spare[i].getContext(t) !== null), back = spare.map(d => d.getContext('webgpu')); \
                return [String(g), head, taken.map(String), free, back.map(String)].map(x => String(x)).join('|') }})()"
        );
        assert_eq!(ev(&mut p, &src), format!("{gpu}|true,true,true|null,null,null,null|{free}|{back}"), "{make}");
    }
    assert_eq!(ev(&mut p, "String(cv().getContext('WebGPU'))"), "null");
}

/// Контекст от GPU не зависит: класс без GPU отдаёт его так же.
#[test]
fn context_exists_without_adapter() {
    let nogpu = untra_profile::load(include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json")).expect("профиль");
    let mut p = load("https://a.test/", nogpu);
    assert_eq!(ev(&mut p, "navigator.gpu.requestAdapter().then(a => a + ',' + cv().getContext('webgpu'))"), "null,[object GPUCanvasContext]");
}

/// Ненастроенный контекст: `configure` требует `GPUDevice`, кадра и настроек нет.
#[test]
fn unconfigured_context_methods() {
    let mut p = page();
    ev(&mut p, "globalThis.g = cv().getContext('webgpu'); 0");
    assert_eq!(ev(&mut p, "String(g.getConfiguration()) + g.unconfigure()"), "nullundefined");
    assert_eq!(
        ev(&mut p, "tr(() => g.getCurrentTexture())"),
        "InvalidStateError: Failed to execute 'getCurrentTexture' on 'GPUCanvasContext': context is not configured"
    );
    let pre = "TypeError: Failed to execute 'configure' on 'GPUCanvasContext': ";
    assert_eq!(ev(&mut p, "tr(() => g.configure())"), format!("{pre}1 argument required, but only 0 present."));
    let not_dict = "The provided value is not of type 'GPUCanvasConfiguration'.";
    for (arg, why) in [
        ("null", not_dict),
        ("5", not_dict),
        (
            "{alphaMode: 'nope'}",
            "Failed to read the 'alphaMode' property from 'GPUCanvasConfiguration': The provided value 'nope' is not a valid enum value of type GPUCanvasAlphaMode.",
        ),
        ("{format: 'nope'}", "Failed to read the 'device' property from 'GPUCanvasConfiguration': Required member is undefined."),
        ("{}", "Failed to read the 'device' property from 'GPUCanvasConfiguration': Required member is undefined."),
        ("{device: {}, format: 'bgra8unorm'}", "Failed to read the 'device' property from 'GPUCanvasConfiguration': Failed to convert value to 'GPUDevice'."),
    ] {
        assert_eq!(ev(&mut p, &format!("tr(() => g.configure({arg}))")), format!("{pre}{why}"), "{arg}");
    }
}

/// Кадра у ненастроенного контекста нет: `convertToBlob` отклоняется. Снято с Chrome 157.
#[test]
fn unconfigured_offscreen_has_no_blob() {
    let mut p = page();
    assert_eq!(
        ev(&mut p, "(() => { const c = new OffscreenCanvas(20, 10); c.getContext('webgpu'); return c.convertToBlob().then(String, say) })()"),
        "NotReadableError: Failed to execute 'convertToBlob' on 'OffscreenCanvas': Readback of the source image has failed."
    );
}

/// Пиксели ненастроенного холста прозрачны; кадр `transferToImageBitmap` — размера холста.
#[test]
fn unconfigured_canvas_is_transparent() {
    let mut p = page();
    assert_eq!(ev(&mut p, "(() => { const c = cv(); c.getContext('webgpu'); return c.toDataURL() === cv().toDataURL() })()"), "true");
    let px = "const d = cv().getContext('2d'); d.fillStyle = '#123456'; d.fillRect(0, 0, 20, 10); d.drawImage(c, 0, 0); \
        return d.getImageData(3, 3, 1, 1).data.join()";
    assert_eq!(ev(&mut p, &format!("(() => {{ const c = cv(); c.getContext('webgpu'); {px} }})()")), "18,52,86,255");
    assert_eq!(
        ev(&mut p, "(() => { const c = new OffscreenCanvas(20, 10); c.getContext('webgpu'); const b = c.transferToImageBitmap(); return [b.width, b.height].join() })()"),
        "20,10"
    );
    assert_eq!(
        ev(&mut p, "tr(() => { const c = new OffscreenCanvas(0, 10); c.getContext('webgpu'); c.transferToImageBitmap() })"),
        "UnknownError: Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': ImageBitmap construction failed"
    );
}

const SHAPE: &str = "(() => { const d = Object.getOwnPropertyDescriptor(globalThis, 'GPUCanvasContext'), P = GPUCanvasContext.prototype; \
    const m = Object.getOwnPropertyDescriptor(P, 'configure'), c = Object.getOwnPropertyDescriptor(P, 'canvas'); \
    return [d.writable, d.enumerable, d.configurable, m.writable, m.enumerable, m.configurable, m.value.length, String(m.value), \
        typeof c.get, typeof c.set, P[Symbol.toStringTag], GPUAdapter.prototype.requestDevice.length, String(GPUAdapter.prototype.requestDevice)].join() })()";
const SHAPE_IS: &str = "true,false,true,true,true,true,1,function configure() { [native code] },function,undefined,GPUCanvasContext,\
    0,function requestDevice() { [native code] }";

#[test]
fn interface_shape_in_window() {
    let mut p = page();
    assert_eq!(ev(&mut p, SHAPE), SHAPE_IS);
    assert!(ev(&mut p, "(() => { try { new GPUCanvasContext() } catch (e) { return say(e) } })()").ends_with("Illegal constructor"));
}

#[test]
fn interface_shape_in_worker() {
    let mut p = w::load(w::A, &Default::default());
    w::worker(&mut p, "w");
    assert_eq!(w::ask(&mut p, "w", SHAPE), SHAPE_IS);
}

/// Контекст `OffscreenCanvas` в воркере. Адаптер там не проверяется: `WorkerNavigator.gpu` вне среза
/// (долг SPEC `untra-dom`).
#[test]
fn offscreen_context_in_worker() {
    let mut p = w::load(w::A, &Default::default());
    w::worker(&mut p, "w");
    let js = "(() => { const c = new OffscreenCanvas(4, 4), g = c.getContext('webgpu'); \
        return [g instanceof GPUCanvasContext, g.canvas === c, c.getContext('webgpu') === g, c.getContext('2d'), g.getConfiguration()].map(String).join() })()";
    assert_eq!(w::ask(&mut p, "w", js), "true,true,true,null,null");
}

/// `[SecureContext]`: на `http:` интерфейсов и `navigator.gpu` нет.
#[test]
fn hidden_in_insecure_context() {
    let mut p = load("http://a.test/", gpu_profile());
    let got = ev(&mut p, "[isSecureContext, 'gpu' in navigator, typeof GPUCanvasContext, typeof GPUAdapter, typeof GPUDevice].join()");
    assert_eq!(got, "false,false,undefined,undefined,undefined");
    // Сам контекст не закрыт: Chrome 157 отдаёт его и здесь.
    assert_eq!(ev(&mut p, "[cv().getContext('webgpu'), new OffscreenCanvas(4, 4).getContext('webgpu')].join()"), "[object GPUCanvasContext],[object GPUCanvasContext]");
}

/// Страница, пробующая WebGPU, затем WebGL: после отказа устройства рисует WebGL — на новом холсте и
/// на том же, если `getContext('webgpu')` ещё не вызывался.
#[test]
fn page_falls_back_to_webgl() {
    let mut p = webgl_page();
    let got = ev(
        &mut p,
        "(async () => { const log = [], c = cv(); \
            try { const a = await navigator.gpu.requestAdapter(); log.push(a instanceof GPUAdapter); await a.requestDevice(); log.push('device') } \
            catch (e) { log.push(e.name); const g = c.getContext('webgl2'); log.push(g instanceof WebGL2RenderingContext); \
                g.clearColor(1, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT); const x = new Uint8Array(4); \
                g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, x); log.push(x.join('/'), c.getContext('webgpu')) } \
            return log.map(String).join() })()",
    );
    assert_eq!(got, "true,OperationError,true,255/0/0/255,null");
}
