#![forbid(unsafe_code)]

/// Исключение из геттера `handleEvent` обработчика-объекта сообщается и не
/// прерывает рассылку: следующие обработчики вызываются, как в Chrome.
#[test]
fn handle_event_getter_exception_does_not_stop_dispatch() {
    let mut p = untra_page::Page::load(b"<!DOCTYPE html><body>");
    let r = p.evaluate(
        "(function () { const log = []; const e = document.createElement('i'); \
         e.addEventListener('x', () => log.push(1)); \
         e.addEventListener('x', { get handleEvent() { throw new Error('g'); } }); \
         e.addEventListener('x', { handleEvent() { log.push(3); } }); \
         e.addEventListener('x', () => log.push(4)); \
         const r = e.dispatchEvent(new Event('x')); \
         return r + ':' + log.join(','); })()",
    );
    assert_eq!(r.as_deref(), Ok("true:1,3,4"));
    assert_eq!(p.evaluate("6 * 7").as_deref(), Ok("42"));
}
