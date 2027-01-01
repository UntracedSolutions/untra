//! Media Source Extensions до места, где нужен разбор контейнера: `createObjectURL(MediaSource)`,
//! подключение к `video`, автомат `MediaSource` и `SourceBuffer`, порядок событий и тексты ошибок.
//! Ожидания сняты с Chrome for Testing 157.0.8103.78.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

const PRE: &str = r#"
globalThis.log = [];
globalThis.E = f => { try { const r = f(); return r === undefined ? 'ok' : String(r) } catch (e) { return e.name + '|' + e.message } };
globalThis.on = (o, n, list) => list.forEach(t => o.addEventListener(t, e =>
  log.push(n + ':' + t + (e.bubbles ? 'b' : '') + (e.cancelable ? 'c' : ''))));
globalThis.watch = (v, ms, n = 'ms') => {
  if (v) on(v, 'v', ['loadstart', 'progress', 'suspend', 'abort', 'error', 'emptied', 'durationchange', 'loadedmetadata']);
  on(ms, n, ['sourceopen', 'sourceended', 'sourceclose']);
  on(ms.sourceBuffers, 'sb', ['addsourcebuffer', 'removesourcebuffer']);
  on(ms.activeSourceBuffers, 'act', ['addsourcebuffer', 'removesourcebuffer']);
};
globalThis.st = v => [v.networkState, v.readyState, v.error ? v.error.code + ' ' + v.error.message : '', v.duration].join();
globalThis.ranges = r => '[' + Array.from({ length: r.length }, (_, i) => r.start(i) + '-' + r.end(i)) + ']';
globalThis.v = document.createElement('video');
globalThis.ms = new MediaSource();
watch(v, ms);
globalThis.url = URL.createObjectURL(ms);
0"#;

const EARLY: &str = "4 PipelineStatus::DEMUXER_ERROR_COULD_NOT_OPEN: MediaSource endOfStream before demuxer initialization \
completes (before HAVE_METADATA) is treated as an error. This may also occur as consequence of other MediaSource errors \
before HAVE_METADATA.";

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Страница с источником `ms`, видео `v` и адресом `url`; ещё не подключены.
fn fresh() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    assert_eq!(ev(&mut p, PRE), "0");
    p
}

/// То же, источник открыт, журнал пуст.
fn opened() -> Page {
    let mut p = fresh();
    ev(&mut p, "v.src = url; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + ' ' + ms.readyState"), "v:loadstartc,ms:sourceopen open");
    ev(&mut p, "log.length = 0; 0");
    p
}

#[test]
fn object_url_overloads() {
    let mut p = fresh();
    assert_eq!(ev(&mut p, r"/^blob:http:\/\/127\.0\.0\.1:1\/[0-9a-f-]{36}$/.test(url)"), "true");
    assert_eq!(ev(&mut p, "URL.createObjectURL.length"), "1");
    assert_eq!(ev(&mut p, "/^blob:/.test(URL.createObjectURL(new Blob(['a'])))"), "true");
    assert_eq!(
        ev(&mut p, "E(() => URL.createObjectURL())"),
        "TypeError|Failed to execute 'createObjectURL' on 'URL': 1 argument required, but only 0 present."
    );
    for arg in ["null", "undefined", "{}", "'x'"] {
        assert_eq!(
            ev(&mut p, &format!("E(() => URL.createObjectURL({arg}))")),
            "TypeError|Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.",
            "{arg}"
        );
    }
}

#[test]
fn attach_opens_source() {
    let mut p = fresh();
    assert_eq!(ev(&mut p, "v.src = url; st(v) + ' ' + ms.readyState"), "3,0,,NaN closed");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "v:loadstartc,ms:sourceopen");
    assert_eq!(ev(&mut p, "[st(v), ms.readyState, ms.duration, v.currentSrc === url].join()"), "2,0,,NaN,open,NaN,true");
    // Подключённый источник и отозванный подключением адрес.
    ev(&mut p, "globalThis.w = document.createElement('video'); w.src = URL.createObjectURL(ms);
        globalThis.z = document.createElement('video'); z.src = url; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "st(w)"), "3,0,4 MEDIA_ELEMENT_ERROR: Unable to attach MediaSource,NaN");
    assert_eq!(ev(&mut p, "st(z)"), "3,0,4 MEDIA_ELEMENT_ERROR: Format error,NaN");
    assert_eq!(ev(&mut p, "ms.readyState + st(v)"), "open2,0,,NaN");
}

#[test]
fn revoked_url_fails() {
    let mut p = fresh();
    ev(&mut p, "URL.revokeObjectURL(url); v.src = url; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "v:loadstartc,v:errorc");
    assert_eq!(ev(&mut p, "st(v) + ' ' + ms.readyState"), "3,0,4 MEDIA_ELEMENT_ERROR: Format error,NaN closed");
}

#[test]
fn load_closes_source() {
    let mut p = opened();
    ev(&mut p, "globalThis.b = ms.addSourceBuffer('audio/mpeg'); 0");
    assert_eq!(ev(&mut p, "v.removeAttribute('src'); ms.readyState"), "open");
    assert_eq!(ev(&mut p, "v.load(); [ms.readyState, ms.sourceBuffers.length].join()"), "closed,0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join()"),
        "sb:addsourcebuffer,v:abortc,act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose,v:emptiedc"
    );
    assert_eq!(
        ev(&mut p, "E(() => b.buffered)"),
        "InvalidStateError|Failed to read the 'buffered' property from 'SourceBuffer': This SourceBuffer has been removed from the parent media source."
    );
    assert_eq!(ev(&mut p, "b.mode"), "sequence");
    // Закрытый источник подключается снова.
    ev(&mut p, "log.length = 0; v.src = URL.createObjectURL(ms); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + ' ' + ms.readyState"), "v:loadstartc,ms:sourceopen open");
}

#[test]
fn duration_and_seekable() {
    let mut p = opened();
    assert_eq!(ev(&mut p, "ms.duration = 10; [v.duration, ranges(v.seekable)].join()"), "10,[0-10]");
    assert_eq!(ev(&mut p, "ms.duration = 10; ms.duration = 0; ranges(v.seekable)"), "[0-0]");
    assert_eq!(ev(&mut p, "ms.duration = Infinity; ranges(v.seekable)"), "[]");
    assert_eq!(ev(&mut p, "ms.setLiveSeekableRange(1, 5); ranges(v.seekable)"), "[1-5]");
    assert_eq!(ev(&mut p, "ms.clearLiveSeekableRange(); ranges(v.seekable)"), "[]");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "v:durationchangec,v:durationchangec,v:durationchangec");
    for (src, want) in [
        ("ms.setLiveSeekableRange(-1, 5)", "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The start value provided (-1) is outside the range [0, 5]."),
        ("ms.setLiveSeekableRange(5, 1)", "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The start value provided (5) is outside the range [0, 1]."),
        ("{ ms.duration = NaN }", "Failed to set the 'duration' property on 'MediaSource': The duration is not a number."),
        ("{ ms.duration = -1 }", "Failed to set the 'duration' property on 'MediaSource': The duration provided (-1) is less than the minimum bound (0)."),
    ] {
        assert_eq!(ev(&mut p, &format!("E(() => {src})")), format!("TypeError|{want}"));
    }
}

#[test]
fn end_of_stream_before_metadata() {
    for (arg, events) in [
        ("", "ms:sourceended,v:durationchangec,v:errorc,act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose"),
        ("'network'", "ms:sourceended,v:errorc,act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose"),
    ] {
        let mut p = opened();
        assert_eq!(ev(&mut p, &format!("ms.endOfStream({arg}); ms.readyState + v.networkState")), "ended2");
        idle(&mut p);
        assert_eq!(ev(&mut p, "log.join()"), events);
        assert_eq!(ev(&mut p, "ms.readyState + ' ' + st(v)"), format!("closed 3,0,{EARLY},NaN"));
    }
}

/// Сразу после `endOfStream()` неизвестная длительность остаётся неизвестной.
#[test]
fn end_of_stream_keeps_duration() {
    let mut p = opened();
    assert_eq!(ev(&mut p, "ms.endOfStream(); [ms.duration, v.duration, v.seekable.length].join()"), "NaN,NaN,0");
    drop(p);
    // Заданную длительность не сбрасывает и отказ загрузки — только новый выбор ресурса.
    for arg in ["", "'network'"] {
        let mut p = opened();
        ev(&mut p, "ms.duration = 10; 0");
        idle(&mut p);
        ev(&mut p, &format!("log.length = 0; ms.endOfStream({arg}); 0"));
        idle(&mut p);
        assert_eq!(
            ev(&mut p, "log.join()"),
            "ms:sourceended,v:errorc,act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose"
        );
        assert_eq!(ev(&mut p, "[st(v), ms.duration, v.seekable.length].join()"), format!("3,0,{EARLY},10,NaN,0"));
        assert_eq!(ev(&mut p, "v.load(); v.duration"), "NaN");
    }
}

/// Операция буфера открывает законченный источник снова.
#[test]
fn ended_source_reopens() {
    for op in ["b.mode = 'sequence'", "b.timestampOffset = 1", "b.appendBuffer(new Uint8Array(0))", "b.remove(0, 1)", "b.changeType('audio/mpeg')"] {
        let mut p = opened();
        ev(&mut p, "globalThis.b = ms.addSourceBuffer('video/webm; codecs=\"vp8\"'); ms.duration = 10; 0");
        idle(&mut p);
        assert_eq!(
            ev(&mut p, &format!("log.length = 0; ms.endOfStream(); const was = ms.readyState; {op}; was + ' ' + ms.readyState")),
            "ended open",
            "{op}"
        );
        idle(&mut p);
        assert_eq!(
            ev(&mut p, "log.join() + ' ' + ms.readyState"),
            "ms:sourceended,ms:sourceopen,v:errorc,act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose closed",
            "{op}"
        );
    }
}

/// Загрузка прервана до `sourceopen`: источник не открывался, и занятым он остаётся.
#[test]
fn load_before_open_keeps_source_taken() {
    let mut p = fresh();
    ev(&mut p, "v.addEventListener('loadstart', () => { log.push(ms.readyState); v.removeAttribute('src'); v.load() }, { once: true });
        v.src = url; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + ' ' + ms.readyState"), "v:loadstartc,closed,v:abortc,v:emptiedc closed");
    ev(&mut p, "globalThis.w = document.createElement('video'); w.src = URL.createObjectURL(ms); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "st(w) + ' ' + ms.readyState"), "3,0,4 MEDIA_ELEMENT_ERROR: Unable to attach MediaSource,NaN closed");
}

#[test]
fn change_type_updates_mode() {
    let mut p = opened();
    ev(&mut p, "globalThis.b = ms.addSourceBuffer('video/webm; codecs=\"vp8\"'); on(b, 'b', ['updatestart', 'update', 'updateend']); 0");
    assert_eq!(ev(&mut p, "b.changeType('video/mp4; codecs=\"avc1.42E01E\"'); b.mode"), "segments");
    assert_eq!(ev(&mut p, "b.changeType('audio/mpeg'); b.mode + E(() => { b.mode = 'segments' }).split('|')[0]"), "sequenceTypeError");
    assert_eq!(ev(&mut p, "b.changeType('video/webm; codecs=\"vp8\"'); b.mode"), "sequence");
    assert_eq!(ev(&mut p, "b.mode = 'segments'; [b.mode, b.updating].join()"), "segments,false");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "sb:addsourcebuffer");
}

/// Регистр типа: разборщик MPEG-2 TS сравнивает его как есть, остальные проходят через `canPlayType`.
#[test]
fn type_case() {
    let mut p = opened();
    assert_eq!(
        ev(&mut p, "['video/mp2t', 'VIDEO/MP2T', 'video/MP2T; codecs=\"avc1.42E01E\"', 'AUDIO/MPEG'].map(t => MediaSource.isTypeSupported(t)).join()"),
        "true,false,false,true"
    );
    assert_eq!(
        ev(&mut p, "E(() => ms.addSourceBuffer('VIDEO/MP2T'))"),
        "NotSupportedError|Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('VIDEO/MP2T') is unsupported."
    );
}

/// Кадр удалён: источник закрыт. Свои события уничтоженного окна не приходят; у источника из
/// живого окна `sourceclose` есть; видео снаружи состояния не меняет.
#[test]
fn frame_removal_closes_source() {
    const FRAME: &str = "globalThis.f = document.createElement('iframe'); document.body.append(f); globalThis.fw = f.contentWindow;";
    let state = "[fm.readyState, fm.sourceBuffers.length, fm.duration, fv.duration, fv.networkState, fv.seekable.length].join()";
    // (окно источника, окно видео, до удаления, сразу после, события)
    for (source, video, after, events) in [
        ("fw", "fw", "closed,0,NaN,10,0,0", ""),
        ("window", "fw", "closed,0,NaN,10,0,0", "act:removesourcebuffer,sb:removesourcebuffer,ms:sourceclose"),
        ("fw", "window", "closed,0,NaN,10,2,0", ""),
    ] {
        let mut p = fresh();
        ev(&mut p, &format!("{FRAME} globalThis.fm = new {source}.MediaSource(); globalThis.fv = {video}.document.createElement('video');
            on(fm, 'ms', ['sourceopen', 'sourceended', 'sourceclose']); on(fm.sourceBuffers, 'sb', ['addsourcebuffer', 'removesourcebuffer']);
            on(fm.activeSourceBuffers, 'act', ['addsourcebuffer', 'removesourcebuffer']);
            fv.src = {source}.URL.createObjectURL(fm); 0"));
        idle(&mut p);
        ev(&mut p, "fm.addSourceBuffer('audio/mpeg'); fm.duration = 10; 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, &format!("log.length = 0; {state}")), "open,1,10,10,2,1", "{source} {video}");
        assert_eq!(ev(&mut p, &format!("f.remove(); {state}")), after, "{source} {video}");
        idle(&mut p);
        assert_eq!(ev(&mut p, &format!("log.join() + ' ' + {state}")), format!("{events} {after}"), "{source} {video}");
    }
}

#[test]
fn source_buffer_checks() {
    let mut p = fresh();
    let add = "Failed to execute 'addSourceBuffer' on 'MediaSource': ";
    assert_eq!(ev(&mut p, "E(() => ms.addSourceBuffer(''))"), format!("TypeError|{add}The type provided is empty"));
    for ty in ["x/y", "video/webm", "video/mp4"] {
        assert_eq!(
            ev(&mut p, &format!("E(() => ms.addSourceBuffer('{ty}'))")),
            format!("NotSupportedError|{add}The type provided ('{ty}') is unsupported.")
        );
    }
    assert_eq!(
        ev(&mut p, "E(() => ms.addSourceBuffer('audio/mpeg'))"),
        format!("InvalidStateError|{add}The MediaSource's readyState is not 'open'.")
    );
}

#[test]
fn source_buffer_attributes() {
    let mut p = opened();
    ev(&mut p, "globalThis.b = ms.addSourceBuffer('video/webm; codecs=\"vp8,opus\"'); 0");
    assert_eq!(
        ev(&mut p, "[ms.sourceBuffers.length, ms.sourceBuffers[0] === b, ms.sourceBuffers[1], ms.activeSourceBuffers.length,
            b.mode, b.updating, b.timestampOffset, b.appendWindowStart, b.appendWindowEnd, ranges(b.buffered), b, ms.sourceBuffers].join()"),
        "1,true,,0,segments,false,0,0,Infinity,[],[object SourceBuffer],[object SourceBufferList]"
    );
    assert_eq!(
        ev(&mut p, "const a = ms.addSourceBuffer('audio/mpeg'); a.mode + E(() => { a.mode = 'segments' })"),
        "sequenceTypeError|Failed to set the 'mode' property on 'SourceBuffer': The mode value provided (segments) is invalid for a byte stream format that uses generated timestamps."
    );
    for (src, want) in [
        ("{ b.appendWindowStart = -1 }", "Failed to set the 'appendWindowStart' property on 'SourceBuffer': The value provided (-1) is outside the range (0, Infinity]."),
        ("{ b.appendWindowStart = 2; b.appendWindowEnd = 1 }", "Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value provided (1) is less than the minimum bound (2)."),
        ("{ b.appendWindowEnd = 2 }", "Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value provided (2) is less than or equal to the minimum bound (2)."),
        ("{ b.appendWindowEnd = NaN }", "Failed to set the 'appendWindowEnd' property on 'SourceBuffer': The value provided is not a number."),
        ("b.remove(0, 1)", "Failed to execute 'remove' on 'SourceBuffer': The start provided (0) is outside the range (0, 0)."),
        ("{ ms.duration = 10; b.remove(1, 1) }", "Failed to execute 'remove' on 'SourceBuffer': The end value provided (1) must be greater than the start value provided (1)."),
        ("b.remove(1, NaN)", "Failed to execute 'remove' on 'SourceBuffer': The end value provided (NaN) must be greater than the start value provided (1)."),
        ("b.changeType('')", "Failed to execute 'changeType' on 'SourceBuffer': The type provided is empty"),
        ("b.appendBuffer(null)", "Failed to execute 'appendBuffer' on 'SourceBuffer': Overload resolution failed."),
    ] {
        assert_eq!(ev(&mut p, &format!("E(() => {src})")), format!("TypeError|{want}"));
    }
    assert_eq!(
        ev(&mut p, "ms.removeSourceBuffer(b); E(() => ms.removeSourceBuffer(b))"),
        "NotFoundError|Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource."
    );
}

#[test]
fn append_remove_abort_events() {
    let mut p = opened();
    ev(&mut p, "globalThis.b = ms.addSourceBuffer('audio/mpeg'); on(b, 'b', ['updatestart', 'update', 'updateend', 'error', 'abort']);
        ms.duration = 10; 0");
    idle(&mut p);
    ev(&mut p, "log.length = 0; 0");
    assert_eq!(ev(&mut p, "b.appendBuffer(new ArrayBuffer(0)); b.updating"), "true");
    let busy = "This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.";
    assert_eq!(
        ev(&mut p, "E(() => b.appendBuffer(new Uint8Array(1)))"),
        format!("InvalidStateError|Failed to execute 'appendBuffer' on 'SourceBuffer': {busy}")
    );
    assert_eq!(
        ev(&mut p, "E(() => ms.endOfStream())"),
        "InvalidStateError|Failed to execute 'endOfStream' on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers."
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + b.updating"), "b:updatestart,b:update,b:updateendfalse");

    ev(&mut p, "log.length = 0; b.appendBuffer(new Uint8Array(1)); b.abort(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + b.updating"), "b:updatestart,b:abort,b:updateendfalse");

    ev(&mut p, "log.length = 0; b.remove(0, 5); 0");
    assert_eq!(
        ev(&mut p, "E(() => b.abort())"),
        "InvalidStateError|Failed to execute 'abort' on 'SourceBuffer': Aborting asynchronous remove() operation is disallowed."
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "b:updatestart,b:update,b:updateend");
}

#[test]
fn time_ranges() {
    let mut p = fresh();
    assert_eq!(ev(&mut p, "[v.buffered, v.buffered.length, v.played.length, v.seekable.length, v.buffered === v.buffered].join()"),
        "[object TimeRanges],0,0,0,false");
    assert_eq!(
        ev(&mut p, "E(() => v.buffered.start(0))"),
        "IndexSizeError|Failed to execute 'start' on 'TimeRanges': The index provided (0) is greater than or equal to the maximum bound (0)."
    );
    assert_eq!(
        ev(&mut p, "E(() => v.buffered.end(3))"),
        "IndexSizeError|Failed to execute 'end' on 'TimeRanges': The index provided (3) is greater than the maximum bound (0)."
    );
}
