//! Байтовый поток над готовыми байтами (`Blob.prototype.stream()`). Перенос схемы Blink
//! `BodyStreamBuffer` + `BlobBytesConsumer` (Chromium 157.0.8103.78): `CreateByteStream`
//! (отметка 0), данные читаются из канала по требованию (`pull`), первый кусок приходит
//! после задержки канала, дальше — сразу; при запросе BYOB заполняется его представление.
//! Тот же источник — тело ответа `fetch()` по мере прихода из сети (Blink
//! `DataPipeBytesConsumer`): куски дописываются ([`push`]), конец ([`finish`]) или ошибка
//! ([`fail`]) приходят отдельно; `cancel` потока рвёт загрузку ([`crate::fetcher`]). Буфер —
//! канал данных: забранное потоком сообщается сети ([`Drain`]), и та читает дальше; пока поток
//! не читают, сеть стоит (противодавление, ёмкость канала — у сети). Содержимое на диске
//! ([`stream_from_content`]) читается так же, куском на запрос: до первого `pull` файл не трогают.

use super::byte;
use super::readable::{ReadableStream, stream_error};
use super::{exception, type_error};
use crate::blob::{BlobReadError, Reader};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use crate::fetcher::{BodyLink, Drain, Taken};
use untra_js::event_loop::{TaskSource, post_delayed_task, post_task};
use untra_js::{
    Args, BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsFunction, JsValue, Member, Root,
    Scope, Trace, to_js,
};

/// Задержка первого чтения канала блоба (как у `Blob.text()`).
const LATENCY: Duration = Duration::from_micros(500);

/// Наибольший кусок: ёмкость канала данных блоба.
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Канал не открыт: первый `pull` откроет.
    Idle,
    /// Открыт, данных ещё нет.
    Waiting,
    /// Данные доступны.
    Ready,
}

#[derive(Clone, Copy)]
struct Cursor {
    phase: Phase,
    /// Был `pull`, на который данные ещё не отданы.
    needs_more: bool,
    /// Поток уже закрыт источником.
    closed: bool,
}

/// Пришедшие и ещё не отданные потоку байты.
struct Feed {
    segments: VecDeque<Arc<[u8]>>,
    /// Ещё не прочитанное содержимое `Blob`.
    content: Option<Reader>,
    /// Отдано из первого сегмента.
    offset: usize,
    /// Больше данных не будет.
    complete: bool,
    /// Связь с вызовом `fetch()`, чьё тело идёт из сети.
    link: Option<Arc<BodyLink>>,
    /// Противодавление тела из сети: отданные потоку байты освобождают место в канале.
    drain: Option<Drain>,
    reading: Reading,
}

/// Когда тело из сети считается прочитанным (съёмка Chrome 157: исход ответа с `no-store`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// Байты — по выдаче потоку; поток закрывается сам, когда отдан последний.
    Taken,
    /// `no-store`: Blink читает сам `DataPipeBytesConsumer`. После конца сети он узнаёт конец канала
    /// только следующим чтением: до него поток открыт, а последние байты (их число) — за страницей.
    ByPage(usize),
    /// `no-store` после `clone()`: тело вычитывается целиком, не дожидаясь чтения веток.
    Ahead,
}

impl Feed {
    /// Готовые байты целиком.
    fn of(segments: VecDeque<Arc<[u8]>>) -> Feed {
        Feed { segments, content: None, offset: 0, complete: true, link: None, drain: None, reading: Reading::Taken }
    }

    fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Следующий кусок содержимого, когда прежние отданы.
    fn read_content(&mut self) -> Result<(), BlobReadError> {
        if !self.is_empty() {
            return Ok(());
        }
        let Some(mut content) = self.content.take() else { return Ok(()) };
        let mut piece = Vec::new();
        if content.fill(&mut piece, CHUNK)? {
            self.complete = true;
        } else {
            self.content = Some(content);
        }
        if !piece.is_empty() {
            self.segments.push_back(piece.into());
        }
        Ok(())
    }

    /// До `limit` байт из начала, со сдвигом.
    fn take(&mut self, limit: usize) -> Vec<u8> {
        let Some(front) = self.segments.front() else { return Vec::new() };
        let rest = front.get(self.offset..).unwrap_or_default();
        let n = rest.len().min(limit);
        let out = rest[..n].to_vec();
        self.offset += n;
        if self.offset >= front.len() {
            self.segments.pop_front();
            self.offset = 0;
        }
        let last = self.complete && self.is_empty();
        match self.reading {
            Reading::ByPage(_) if last => self.reading = Reading::ByPage(n),
            Reading::Ahead => {}
            _ => self.drained(n),
        }
        out
    }

    fn drained(&self, n: usize) {
        if let Some(drain) = &self.drain {
            drain.bytes(n);
        }
    }

    /// Последние байты, о которых сеть ещё не знает.
    fn owed(&mut self) -> usize {
        match &mut self.reading {
            Reading::ByPage(owed) => std::mem::take(owed),
            _ => 0,
        }
    }

    /// Страница отказалась от тела: загрузке, ждущей его чтения, это исход.
    fn dropped(&self, taken: Taken<'_>) {
        if let Some(drain) = self.drain.as_ref().filter(|_| self.reading != Reading::Taken) {
            drain.tell(taken);
        }
    }

    fn front_len(&self) -> usize {
        self.segments.front().map_or(0, |f| f.len() - self.offset)
    }
}

/// Состояние источника; живёт в потоке.
#[derive(Trace)]
pub(crate) struct BytesSource {
    #[no_trace]
    feed: GcCell<Feed>,
    #[no_trace]
    cursor: GcCell<Cursor>,
    stream: Member<ReadableStream>,
}

fn source_of<'s>(cx: &mut Scope<'s, '_>, data: JsValue<'s>) -> Option<Gc<'s, BytesSource>> {
    data.downcast::<ReadableStream>(cx)?.bytes_source.get(cx)
}

/// «ProcessData»: отдаёт следующий кусок (или закрывает поток).
fn process<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>) {
    let Some(stream) = source.stream.get(cx) else {
        return;
    };
    let Some(controller) = stream.byte_controller.get(cx) else {
        return;
    };
    let cursor = source.cursor.get(cx);
    if cursor.closed || !cursor.needs_more || cursor.phase != Phase::Ready {
        return;
    }
    if source.feed.with(cx, Feed::read_content).is_err() {
        // Blink `BodyStreamBuffer::GetError`.
        let e = type_error(cx, "network error");
        fail(cx, source, e);
        return;
    }
    let (empty, complete) = source.feed.with(cx, |f| (f.is_empty(), f.complete));
    if empty {
        // Данных нет: конец известен — закрыть, иначе ждать прихода (`needs_more` остаётся).
        if complete {
            close_stream(cx, source, controller);
        }
        return;
    }
    source.cursor.with(cx, |c| c.needs_more = false);
    let request = byte::get_byob_request(cx, controller).and_then(|r| byte::request_view(cx, r));
    let mut allocated = true;
    let result = match request {
        Some(view) => {
            let limit = view.byte_length(cx).min(source.feed.with(cx, |f| f.front_len()));
            let bytes = source.feed.with(cx, |f| f.take(limit.min(CHUNK)));
            view.write(cx, &bytes);
            byte::respond(cx, controller, bytes.len())
        }
        None => {
            let bytes = source.feed.with(cx, |f| f.take(CHUNK));
            match JsBuffer::new(cx, BufferKind::Uint8, bytes) {
                Some(chunk) => byte::enqueue(cx, controller, chunk),
                None => {
                    allocated = false;
                    Err(Error::Range("Array buffer allocation failed".into()))
                }
            }
        }
    };
    match result {
        Ok(()) => {}
        // Не удалось выделить буфер: Blink `RaiseOOMError` (`body_stream_buffer.cc`) —
        // поток в ошибку.
        Err(e @ Error::Range(_)) if !allocated => {
            let e = exception(cx, e);
            byte::error(cx, controller, e);
            return;
        }
        // Исключение из `enqueue`/`respond`: как Blink (`try_catch.HasCaught()`) — тихий
        // выход, поток не переводится в ошибку.
        Err(_) => return,
    }
    if source.feed.with(cx, |f| f.is_empty() && f.complete && !matches!(f.reading, Reading::ByPage(_))) {
        // Канал опустел и завершение известно: `DataPipeBytesConsumer::Notify` закрывает
        // потребителя и зовёт `OnStateChange` -> `Close` без нового `pull`.
        let source = Root::new(source);
        post_task(cx, TaskSource::Networking, move |cx| {
            let source = source.get(cx);
            let c = source.cursor.get(cx);
            if c.closed || !source.feed.with(cx, |f| f.is_empty() && f.complete) {
                return Ok(());
            }
            if let Some(controller) = source.stream.get(cx).and_then(|s| s.byte_controller.get(cx)) {
                close_stream(cx, source, controller);
            }
            Ok(())
        });
    }
}

/// Blink `ReadableStream::CloseStream`: закрытие контроллера и ответ 0 на ждущий BYOB-запрос.
fn close_stream<'s>(
    cx: &mut Scope<'s, '_>,
    source: Gc<'s, BytesSource>,
    controller: Gc<'s, byte::ReadableByteStreamController>,
) {
    source.cursor.with(cx, |c| c.closed = true);
    settle(cx, source);
    let result = byte::close(cx, controller).and_then(|()| {
        if byte::has_pending_pull_intos(cx, controller) { byte::respond(cx, controller, 0) } else { Ok(()) }
    });
    if let Err(e) = result {
        let e = exception(cx, e);
        byte::error(cx, controller, e);
    }
}

fn pull<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(source) = source_of(cx, a.data()) {
        let phase = source.cursor.get(cx).phase;
        source.cursor.with(cx, |c| c.needs_more = true);
        match phase {
            Phase::Idle => {
                source.cursor.with(cx, |c| c.phase = Phase::Waiting);
                let stream = Root::new(source);
                post_delayed_task(cx, TaskSource::Networking, LATENCY, move |cx| {
                    let source = stream.get(cx);
                    source.cursor.with(cx, |c| c.phase = Phase::Ready);
                    process(cx, source);
                    Ok(())
                });
            }
            Phase::Waiting => {}
            Phase::Ready => process(cx, source),
        }
    }
    Ok(JsValue::undefined(cx))
}

fn cancel<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    if let Some(source) = source_of(cx, a.data()) {
        source.cursor.with(cx, |c| {
            c.needs_more = false;
            c.closed = true;
        });
        let link = source.feed.with(cx, |f| {
            f.segments.clear();
            f.content = None;
            f.offset = 0;
            f.complete = true;
            // Сеть могла кончиться, и рвать `body_cancelled` уже нечего.
            f.dropped(Taken::Cancelled);
            f.link.take().and_then(|l| l.finish())
        });
        // Blink `BodyStreamBuffer::Cancel` -> `BytesConsumer::Cancel`: загрузка рвётся.
        if let Some(id) = link {
            crate::fetcher::body_cancelled(id);
        }
    }
    Ok(JsValue::undefined(cx))
}

/// Поток закрыт или в ошибке: вызов `fetch()` завершён.
fn settle<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>) {
    let link = source.feed.with(cx, |f| {
        let owed = f.owed();
        f.drained(owed);
        f.link.take().and_then(|l| l.finish())
    });
    if let Some(id) = link {
        crate::fetcher::body_consumed(id);
    }
}

/// Пришёл кусок тела из сети.
pub(crate) fn push<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>, bytes: Vec<u8>) {
    if bytes.is_empty() || source.cursor.get(cx).closed {
        return;
    }
    source.feed.with(cx, |f| {
        if f.reading == Reading::Ahead {
            f.drained(bytes.len());
        }
        f.segments.push_back(bytes.into());
    });
    process(cx, source);
}

/// Поток раздвоен (`clone()`): тело `no-store` дальше вычитывается целиком — пришедшее уже прочитано.
pub(super) fn read_ahead<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>) {
    source.feed.with(cx, |f| {
        if !matches!(f.reading, Reading::ByPage(_)) {
            return;
        }
        let kept = f.segments.iter().map(|s| s.len()).sum::<usize>() - f.offset;
        let owed = f.owed();
        f.reading = Reading::Ahead;
        f.drained(owed + kept);
    });
}

/// Тело пришло целиком: пустой канал закрывает поток сразу (Blink
/// `DataPipeBytesConsumer::SignalComplete` -> `OnStateChange`), иначе — по выдаче остатка.
pub(crate) fn finish<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>) {
    if source.cursor.get(cx).closed {
        return;
    }
    let empty = source.feed.with(cx, |f| {
        f.complete = true;
        f.is_empty()
    });
    if !empty {
        return;
    }
    if let Some(controller) = source.stream.get(cx).and_then(|s| s.byte_controller.get(cx)) {
        close_stream(cx, source, controller);
    }
}

/// Загрузка сорвана (ошибка сети, сигнал): поток в ошибку `reason`, если ещё не закрыт.
/// `false` — поток уже закрыт или в ошибке.
pub(crate) fn fail<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, BytesSource>, reason: JsValue<'s>) -> bool {
    if source.cursor.get(cx).closed {
        return false;
    }
    source.cursor.with(cx, |c| c.closed = true);
    let link = source.feed.with(cx, |f| {
        f.segments.clear();
        f.content = None;
        f.complete = true;
        f.dropped(Taken::Aborted);
        f.link.take().and_then(|l| l.finish())
    });
    if let Some(id) = link {
        crate::fetcher::body_dropped(id);
    }
    if let Some(controller) = source.stream.get(cx).and_then(|s| s.byte_controller.get(cx)) {
        byte::error(cx, controller, reason);
    }
    true
}

/// Байтовый поток в состоянии ошибки `reason` (содержимое не прочиталось).
pub(crate) fn failed_stream<'s>(cx: &mut Scope<'s, '_>, reason: JsValue<'s>) -> Gc<'s, ReadableStream> {
    let feed = Feed { complete: false, ..Feed::of(VecDeque::new()) };
    let (stream, source) = create(cx, feed, Phase::Ready);
    fail(cx, source, reason);
    stream
}

/// Байтовый поток, отдающий `bytes`.
pub(crate) fn stream_from_bytes<'s>(
    cx: &mut Scope<'s, '_>,
    bytes: Arc<[u8]>,
) -> Gc<'s, ReadableStream> {
    let segments = if bytes.is_empty() { VecDeque::new() } else { VecDeque::from([bytes]) };
    create(cx, Feed::of(segments), Phase::Idle).0
}

/// Байтовый поток, читающий содержимое `Blob` с диска по мере запросов; не прочиталось — ошибка
/// «network error».
pub(crate) fn stream_from_content<'s>(cx: &mut Scope<'s, '_>, content: Reader) -> Gc<'s, ReadableStream> {
    let feed = Feed { content: Some(content), complete: false, ..Feed::of(VecDeque::new()) };
    create(cx, feed, Phase::Idle).0
}

/// Байтовый поток тела ответа `fetch()` со связью с вызовом `link`: `head` — байты, пришедшие с
/// заголовками, остальное — [`push`], конец — [`finish`] или [`fail`]; отданное потоку — в `drain`.
pub(crate) fn stream_from_network<'s>(
    cx: &mut Scope<'s, '_>,
    head: Arc<[u8]>,
    link: Arc<BodyLink>,
    drain: Drain,
) -> (Gc<'s, ReadableStream>, Gc<'s, BytesSource>) {
    let mut segments = VecDeque::new();
    if !head.is_empty() {
        segments.push_back(head);
    }
    let reading = if drain.no_store { Reading::ByPage(0) } else { Reading::Taken };
    let feed = Feed { complete: false, link: Some(link), drain: Some(drain), reading, ..Feed::of(segments) };
    create(cx, feed, Phase::Ready)
}

fn create<'s>(cx: &mut Scope<'s, '_>, feed: Feed, phase: Phase) -> (Gc<'s, ReadableStream>, Gc<'s, BytesSource>) {
    let source = Gc::new(
        cx,
        BytesSource {
            feed: GcCell::new(feed),
            cursor: GcCell::new(Cursor { phase, needs_more: false, closed: false }),
            stream: Member::empty(),
        },
    );
    let stream = byte::create_native_byte_stream(cx, |cx, stream| {
        source.stream.set(cx, Some(stream));
        stream.bytes_source.set(cx, Some(source));
        let data: JsValue<'s> = to_js(cx, stream).into();
        let pull_fn = JsFunction::native_with_data(cx, pull, "", 0, data).ok_or(Error::Thrown)?;
        let cancel_fn = JsFunction::native_with_data(cx, cancel, "", 1, data).ok_or(Error::Thrown)?;
        Ok((pull_fn, cancel_fn))
    });
    match stream {
        Ok(stream) => (stream, source),
        // Построение алгоритмов не удалось: поток в состоянии ошибки, без паники.
        Err(e) => {
            let stream = ReadableStream::create(cx);
            let e = exception(cx, e);
            stream_error(cx, stream, e);
            source.cursor.with(cx, |c| c.closed = true);
            settle(cx, source);
            (stream, source)
        }
    }
}
