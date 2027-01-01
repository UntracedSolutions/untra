//! Поле `input type=file` (Blink `file_input_type.cc`, Chrome 157): выбор путями (`DOM.setFileInputFiles`), события,
//! `value`, сброс и клон, `FormData`, чтение содержимого с диска, щелчок и перехват окна выбора.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use untra_page::{
    FileChooserMode, FileChooserOpening, FrameId, LoadOptions, MouseAction, MouseButton, MouseInput, Page, Remote, RemoteOptions, Reply, Request,
    ResourceLoader, Response, RunLimits, Tainting, Url, WebSocketCommand, WebSocketCommands, WebSocketEvent, WebSocketEvents, WebSocketRequest,
    set_file_chooser_mode,
};

/// Каталог файлов теста: стирается вместе со значением.
pub(super) struct Dir(pub(super) PathBuf);

impl Dir {
    pub(super) fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("untra-file-input-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("каталог теста");
        Dir(d)
    }

    pub(super) fn file(&self, name: &str, body: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().expect("каталог файла")).expect("каталог файла");
        std::fs::write(&p, body).expect("файл теста");
        let f = std::fs::File::options().write(true).open(&p).expect("файл теста");
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_123)).expect("время файла");
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LOG: &str = "<script>
    var log = [];
    for (const t of ['input', 'change', 'cancel']) document.addEventListener(t, e => log.push([t, e.target.id, e.constructor.name,
      +e.bubbles, +e.cancelable, +e.composed, +e.isTrusted, e.target.files.length].join(' ')), true);
    function take() { const s = log.join('|'); log = []; return s; }
    function info(f) { return [f.name, f.size, f.type, f.webkitRelativePath, f.lastModified, f instanceof File].join(','); }
    </script>";

/// С профилем: без него у страницы нет окна просмотра и щелчок мышью никуда не попадает.
pub(super) fn load(html: &str) -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        url: Some(Url::parse("http://127.0.0.1:1/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html><body>{LOG}{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

pub(super) fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

pub(super) fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn backend(p: &mut Page, src: &str) -> u32 {
    let ctx = p.main_context();
    match p.evaluate_remote(ctx, src, &RemoteOptions::default()).expect("выражение") {
        Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("{src}: не объект"),
    }
}

pub(super) fn set(p: &mut Page, field: &str, files: &[&Path]) {
    let b = backend(p, field);
    let paths: Vec<PathBuf> = files.iter().map(|f| f.to_path_buf()).collect();
    p.set_file_input_files(b, &paths).expect("выбор файлов");
}

#[test]
fn empty_field() {
    let mut p = load("<input type=file id=f><input id=t>");
    assert_eq!(ev(&mut p, "[f.files instanceof FileList, f.files === f.files, f.files.length, f.files.item(0), f.value === '', t.files].join()"), "true,true,0,,true,");
    assert_eq!(ev(&mut p, "Object.prototype.toString.call(f.files)"), "[object FileList]");
    let e = ev(&mut p, "try { f.value = 'x' } catch (e) { e.name }");
    assert_eq!(e, "InvalidStateError");
}

#[test]
fn chosen_files_and_events() {
    let d = Dir::new("chosen");
    let (a, b) = (d.file("note.txt", b"hello"), d.file("b.HTML", b"<b>"));
    let mut p = load("<input type=file id=f><input type=file id=m multiple>");
    ev(&mut p, "globalThis.first = f.files; 0");
    set(&mut p, "f", &[&a, &b]);
    assert_eq!(ev(&mut p, "take()"), "input f Event 1 0 1 1 1|change f Event 1 0 0 1 1");
    assert_eq!(ev(&mut p, "info(f.files[0])"), "note.txt,5,text/plain,,1700000000123,true");
    assert_eq!(ev(&mut p, "[f.value, f.files.length, f.files === first, first.length].join()"), r"C:\fakepath\note.txt,1,false,0");
    // Тот же файл — `cancel`; пустой список путей — ничего.
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "take()"), "cancel f Event 1 0 0 1 1");
    set(&mut p, "f", &[]);
    assert_eq!(ev(&mut p, "take() + f.files.length"), "1");
    set(&mut p, "m", &[&a, &b]);
    assert_eq!(ev(&mut p, "take(); [...m.files].map(f => f.name + ':' + f.type).join()"), "note.txt:text/plain,b.HTML:text/html");
    let text = backend(&mut p, "document.body");
    assert_eq!(p.set_file_input_files(text, &[a]), Err("Node is not a file input element".into()));
}

#[test]
fn value_reset_clone_type() {
    let d = Dir::new("value");
    let a = d.file("a.bin", b"1234");
    let mut p = load("<form id=fm><input type=file id=f required value=x></form>");
    assert_eq!(ev(&mut p, "[f.value === '', f.validity.valueMissing, f.checkValidity()].join()"), "true,true,false");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "take(); [f.validity.valueMissing, f.checkValidity()].join()"), "false,true");
    let clone = "globalThis.c = f.cloneNode(); [c.files.length, c.files === f.files, c.files[0] === f.files[0], c.value].join()";
    assert_eq!(ev(&mut p, clone), r"1,false,false,C:\fakepath\a.bin");
    // Пустая строка чистит тот же объект, событий нет.
    assert_eq!(ev(&mut p, "globalThis.l = f.files; f.value = ''; [f.files === l, l.length, f.value === '', take()].join()"), "true,0,true,");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "take(); l = f.files; fm.reset(); [f.files === l, l.length, take()].join()"), "true,0,");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "l = f.files; f.type = 'FILE'; f.files === l"), "true");
    assert_eq!(ev(&mut p, "f.type = 'text'; const none = f.files; f.type = 'file'; [none, f.files === l, f.files.length, l.length].join()"), ",false,0,1");
}

#[test]
fn files_setter() {
    let d = Dir::new("setter");
    let a = d.file("a.txt", b"a");
    let mut p = load("<input type=file id=f><input type=file id=g>");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "take(); g.files = f.files; [g.files === f.files, g.value, take()].join()"), r"true,C:\fakepath\a.txt,");
    assert_eq!(ev(&mut p, "g.files = null; g.files.length"), "1");
    assert_eq!(ev(&mut p, "try { g.files = [] } catch (e) { e.name }"), "TypeError");
}

#[test]
fn form_data_and_content() {
    let d = Dir::new("content");
    let (a, b) = (d.file("a.txt", "привет".as_bytes()), d.file("b.zzz", b"b"));
    let mut p = load("<form id=fm><input type=file id=f name=up multiple><input type=file name=none></form>");
    set(&mut p, "f", &[&a, &b]);
    let src = "[...new FormData(fm)].map(([n, v]) => [n, v.name, v.type, v.size].join(':')).join()";
    assert_eq!(ev(&mut p, src), "up:a.txt:text/plain:12,up:b.zzz::1,none::application/octet-stream:0");
    ev(&mut p, "f.files[0].text().then(t => globalThis.t = t); f.files[0].slice(0, 4).text().then(t => globalThis.s = t);
        const fr = new FileReader(); fr.onload = () => globalThis.r = fr.result; fr.readAsText(f.files[0]); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[t, s, r].join()"), "привет,пр,привет");
    // Файл изменился после выбора: чтение отклоняется.
    std::fs::write(&a, b"other content").expect("файл теста");
    ev(&mut p, "f.files[0].text().catch(e => globalThis.e = e.name); globalThis.ev2 = [];
        const q = new FileReader(); for (const t of ['loadstart', 'load', 'error', 'loadend']) q.addEventListener(t, () => ev2.push(t + (q.error ? ':' + q.error.name : '')));
        q.readAsText(f.files[0]); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "e + ' ' + ev2.join()"), "NotReadableError error:NotReadableError,loadend:NotReadableError");
    // Файла нет: размер 0; каталог обычному полю — тоже не читается.
    for path in [d.0.join("none.txt"), d.0.clone()] {
        set(&mut p, "f", &[&path]);
        ev(&mut p, "e = ''; f.files[0].text().catch(x => e = x.name); 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, "e"), "NotFoundError", "{path:?}");
    }
    set(&mut p, "f", &[&d.0.join("none.txt")]);
    assert_eq!(ev(&mut p, "[f.files[0].name, f.files[0].size, f.files[0].type].join()"), "none.txt,0,text/plain");
    // Размер и время не спрошены, но время изменения запомнено при выборе.
    let c = d.file("c.txt", b"one");
    set(&mut p, "f", &[&c]);
    std::fs::write(&c, b"second").expect("файл теста");
    ev(&mut p, "f.files[0].text().then(x => e = x, x => e = x.name); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "e + f.files[0].size"), "NotReadableError6");
    // Сверяется только время: при прежнем времени целиком читается нынешнее содержимое, а окна — по снятому размеру.
    let read = "e = []; const g = f.files[0]; for (const b of [g, g.slice(1, 4), new Blob(['<', g, '>'])]) b.text().then(x => e.push(x), x => e.push(x.name)); g.size";
    for (body, want) in [("changed!", "changed!,han,<chang>"), ("he", "he,NotReadableError,NotReadableError")] {
        d.file("c.txt", b"hello");
        set(&mut p, "f", &[&a]);
        set(&mut p, "f", &[&c]);
        assert_eq!(ev(&mut p, "f.files[0].size"), "5");
        d.file("c.txt", body.as_bytes());
        assert_eq!(ev(&mut p, &format!("{{ {read} }}")), "5");
        idle(&mut p);
        assert_eq!(ev(&mut p, "e.join()"), want);
    }
}

#[test]
fn directory() {
    let d = Dir::new("directory");
    d.file("dir/x.txt", b"x");
    d.file("dir/B.txt", b"b");
    d.file("dir/sub/y.txt", b"yy");
    let mut p = load("<input type=file id=f webkitdirectory>");
    let dir = d.0.join("dir");
    set(&mut p, "f", &[&dir]);
    idle(&mut p);
    assert_eq!(ev(&mut p, "take()"), "input f Event 1 0 1 1 3|change f Event 1 0 0 1 3");
    assert_eq!(ev(&mut p, "[...f.files].map(f => f.webkitRelativePath).join()"), "dir/B.txt,dir/x.txt,dir/sub/y.txt");
    // Обход каталога — выбор в окне: события и без перемены файлов.
    set(&mut p, "f", &[&dir]);
    idle(&mut p);
    assert_eq!(ev(&mut p, "take()"), "input f Event 1 0 1 1 3|change f Event 1 0 0 1 3");
}

#[test]
fn structured_clone() {
    let d = Dir::new("clone");
    let a = d.file("a.txt", b"abc");
    let mut p = load("<input type=file id=f>");
    set(&mut p, "f", &[&a]);
    let src = "globalThis.c = structuredClone(f.files); [c instanceof FileList, c === f.files, c.length, info(c[0])].join()";
    assert_eq!(ev(&mut p, src), "true,false,1,a.txt,3,text/plain,,1700000000123,true");
}

fn click(p: &mut Page) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x: 20.0, y: 20.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
    idle(p);
}

const FIELD: &str = "<style>body{margin:0}input{display:block;width:300px;height:50px}</style><input type=file id=f multiple>";

#[test]
fn chooser() {
    set_file_chooser_mode(FileChooserMode { suppress: true, cancel: false, report: true });
    let mut p = load(FIELD);
    // Без активации пользователя окно не открывается.
    ev(&mut p, "f.click()");
    assert_eq!(p.take_file_choosers(), []);
    click(&mut p);
    let b = backend(&mut p, "f");
    let opening = FileChooserOpening { frame: FrameId::MAIN, backend: b, multiple: true };
    assert_eq!(p.take_file_choosers(), [opening]);
    assert_eq!(p.take_file_choosers(), []);
    // Активация израсходована, событий нет.
    assert_eq!(ev(&mut p, "take() + navigator.userActivation.isActive"), "false");
    // Отмена сразу — `cancel`.
    set_file_chooser_mode(FileChooserMode { suppress: true, cancel: true, report: true });
    click(&mut p);
    assert_eq!(p.take_file_choosers(), [opening]);
    assert_eq!(ev(&mut p, "take()"), "cancel f Event 1 0 0 1 0");
    // Выключенное поле окна не открывает.
    ev(&mut p, "f.disabled = true; 0");
    click(&mut p);
    assert_eq!(p.take_file_choosers(), []);
    // Без перехвата окно открыто без хозяина: ни событий, ни сообщений.
    set_file_chooser_mode(FileChooserMode::default());
    ev(&mut p, "f.disabled = false; 0");
    click(&mut p);
    assert_eq!(p.take_file_choosers(), []);
    assert_eq!(ev(&mut p, "take() + navigator.userActivation.isActive"), "false");
}

#[test]
fn chooser_by_label() {
    set_file_chooser_mode(FileChooserMode { suppress: true, cancel: false, report: true });
    let mut p = load("<style>body{margin:0}label{display:block;width:300px;height:50px}</style><label>L<input type=file id=f hidden></label>");
    click(&mut p);
    let b = backend(&mut p, "f");
    assert_eq!(p.take_file_choosers(), [FileChooserOpening { frame: FrameId::MAIN, backend: b, multiple: false }]);
    set_file_chooser_mode(FileChooserMode::default());
}

#[cfg(unix)]
#[test]
fn directory_links() {
    use std::os::unix::fs::symlink;
    let d = Dir::new("links");
    d.file("dir/x.txt", b"x");
    d.file("dir/sub/y.txt", b"y");
    let secret = d.file("out/secret.txt", b"secret");
    let dir = d.0.join("dir");
    // Ссылка на файл, на каталог, вложенная и никуда не ведущая.
    symlink(&secret, dir.join("a.txt")).expect("ссылка");
    symlink(d.0.join("out"), dir.join("linked")).expect("ссылка");
    symlink(&secret, dir.join("sub/deep.txt")).expect("ссылка");
    symlink(d.0.join("none"), dir.join("broken.txt")).expect("ссылка");
    let mut p = load("<input type=file id=f webkitdirectory>");
    set(&mut p, "f", &[&dir]);
    idle(&mut p);
    assert_eq!(ev(&mut p, "take(); [...f.files].map(f => f.webkitRelativePath).join()"), "dir/x.txt,dir/sub/y.txt");
    // Сам выбранный каталог — ссылка: выбор состоялся, но файлов нет.
    let link = d.0.join("link");
    symlink(&dir, &link).expect("ссылка");
    for path in [link.clone(), PathBuf::from(format!("{}/", link.display()))] {
        set(&mut p, "f", &[&path]);
        idle(&mut p);
        assert_eq!(ev(&mut p, "take()"), "input f Event 1 0 1 1 0|change f Event 1 0 0 1 0", "{path:?}");
    }
}

/// Имя в `multipart/form-data`: явно заданное, иначе `webkitRelativePath`, иначе `name` (`form_data.cc:311`).
#[test]
fn multipart_file_name() {
    let d = Dir::new("multipart");
    d.file("dir/sub/x.txt", b"x");
    let mut p = load("<form id=fm><input type=file id=f name=up webkitdirectory></form>");
    set(&mut p, "f", &[&d.0.join("dir")]);
    idle(&mut p);
    ev(&mut p, "const file = f.files[0]; const fd = new FormData(); fd.append('a', file); fd.append('b', file, 'own.txt');
        fd.append('c', fd.get('b')); fd.append('d', new Blob(['z'])); fd.append('e', file); fd.set('e', file, '');
        fm.addEventListener('formdata', e => e.formData.append('g', file, 'event.txt'));
        const names = t => [...t.matchAll(/ name=\"(.)[^;]*; filename=\"(.*?)\"/g)].map(m => m[1] + '=' + m[2]).join();
        globalThis.out = []; for (const x of [fd, new FormData(fm)]) new Response(x).text().then(t => out.push(names(t))); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out.join('|')"), "a=dir/sub/x.txt,b=own.txt,c=dir/sub/x.txt,d=blob,e=|u=dir/sub/x.txt,g=event.txt");
    assert_eq!(ev(&mut p, "[file.name, fd.get('c').name].join()"), "x.txt,own.txt");
}

#[test]
fn value_takes_no_snapshot() {
    let d = Dir::new("value-snapshot");
    let a = d.file("a.txt", b"one");
    let mut p = load("<input type=file id=f>");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "f.value"), r"C:\fakepath\a.txt");
    // Время прежнее: размер — нынешний, значит `value` его не снял.
    d.file("a.txt", b"second");
    ev(&mut p, "f.files[0].text().then(t => globalThis.t = t, e => globalThis.t = e.name); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "t + f.files[0].size"), "second6");
}

/// Запросы страницы и команды её сокетов; сокет открывается сразу.
#[derive(Default)]
struct Net {
    requests: Mutex<Vec<String>>,
    sent: Arc<Mutex<Vec<WebSocketCommand>>>,
}

impl ResourceLoader for Net {
    fn start(&self, request: Request, reply: Reply) {
        self.requests.lock().expect("журнал").push(request.url.path().to_string());
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: vec![("Content-Type".into(), "text/html".into())],
            body: b"ok".to_vec(),
            url: request.url.clone(),
            redirects: vec![],
            tainting: Tainting::Basic,
        }));
    }

    fn websocket(&self, _: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        events.send(WebSocketEvent::Open { protocol: String::new(), extensions: String::new() });
        let sent = self.sent.clone();
        // Ручка событий живёт, пока живы команды: соединение открыто.
        Box::new(move |c| {
            let _ = &events;
            sent.lock().expect("журнал").push(c);
        })
    }
}

fn load_net(html: &str) -> (Page, Arc<Net>) {
    let net = Arc::new(Net::default());
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        url: Some(Url::parse("http://127.0.0.1:1/dir/page.html").expect("URL теста")),
        loader: Some(net.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html><body>{LOG}{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    (p, net)
}

const UNREAD: &str = "<form id=fm method=post enctype=multipart/form-data action=/form target=fr><input type=file id=f name=up></form><iframe name=fr></iframe>";

/// Файл исчез после выбора: тело с ним — ошибка сети, на сервер не уходит ничего.
#[test]
fn unread_file_in_body() {
    let d = Dir::new("unread");
    let a = d.file("a.txt", b"hello");
    let (mut p, net) = load_net(UNREAD);
    set(&mut p, "f", &[&a]);
    std::fs::remove_file(&a).expect("файл теста");
    ev(&mut p, "globalThis.out = {}; const file = f.files[0], fd = new FormData(fm), post = body => ({method: 'POST', body});
        const put = (k, q) => q.then(v => out[k] = 'ok', e => out[k] = e.name + ': ' + e.message);
        put('fetch', fetch('/fetch', post(file))); put('fetchForm', fetch('/fetch', post(fd)));
        put('fetchRequest', fetch(new Request('/fetch', post(file))));
        const r = new Response(file); globalThis.type = r.headers.get('content-type');
        put('clone', r.clone().text()); put('text', r.text()); put('form', new Response(fd).arrayBuffer());
        put('request', new Request('/fetch', post(file)).blob());
        put('body', new Response(file).body.getReader().read());
        out.beacon = String(navigator.sendBeacon('/beacon', file)); fm.submit(); 0");
    idle(&mut p);
    let failed = "TypeError: Failed to fetch";
    for k in ["fetch", "fetchForm", "fetchRequest", "clone", "text", "form", "request"] {
        assert_eq!(ev(&mut p, &format!("out.{k}")), failed, "{k}");
    }
    assert_eq!(ev(&mut p, "[out.body, out.beacon, type].join()"), "TypeError: network error,false,text/plain");
    // Только значок самой страницы.
    assert_eq!(*net.requests.lock().expect("журнал"), ["/favicon.ico"]);
}

/// Размер тела в квоте keepalive (64 КиБ) и в `loadstart` выгрузки (Blink `EncodedFormData::SizeInBytes`):
/// файл с диска целиком — -1, срез и файл из памяти — своим размером.
#[test]
fn disk_file_body_size() {
    let d = Dir::new("body-size");
    let (a, b) = (d.file("a.txt", b"hello"), d.file("b.txt", &[b'x'; 100_000]));
    let (mut p, net) = load_net("<input type=file multiple id=f>");
    set(&mut p, "f", &[&a, &b]);
    ev(&mut p, "globalThis.out = {}; globalThis.total = {}; const [a, b] = f.files, form = v => { const d = new FormData; d.append('f', v); return d; };
        const mem = n => new File(['x'.repeat(n)], 'm.txt', {type: 'text/plain'});
        globalThis.bodies = {small: a, big: b, formSmall: form(a), formBig: form(b), slice: a.slice(0, 3), bigSlice: b.slice(0, 80000),
            mem: mem(5), memBig: mem(100000), formMemBig: form(mem(100000)), copy: new Blob([a])};
        for (const k in bodies) { const x = new XMLHttpRequest; x.open('POST', '/xhr');
            x.upload.onloadstart = e => total[k] = e.total; x.send(bodies[k]); x.abort(); } 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "['small', 'big', 'slice', 'bigSlice', 'mem', 'memBig', 'copy'].map(k => total[k]).join()"),
        "4294967295,4294967295,3,80000,5,100000,5");
    // Обёртка `multipart` без содержимого файла, минус один.
    assert_eq!(ev(&mut p, "[total.formSmall === total.formBig, total.formSmall < 300, total.formMemBig > 100000].join()"), "true,true,true");
    for (send, path) in [("k => navigator.sendBeacon('/beacon', bodies[k])", "/beacon"),
        ("k => fetch('/keep', {method: 'POST', body: bodies[k], keepalive: true}).then(() => true, () => false)", "/keep"),
        ("k => fetch(new Request('/copy', {method: 'POST', body: bodies[k], keepalive: true}).clone()).then(() => true, () => false)", "/copy")]
    {
        // По одному: квота общая на документ.
        ev(&mut p, &format!("globalThis.res = []; (async () => {{ const send = {send};
            for (const k in bodies) {{ if (await send(k)) res.push(k); await new Promise(r => setTimeout(r, 50)); }} }})(); 0"));
        idle(&mut p);
        assert_eq!(ev(&mut p, "res.join()"), "formSmall,formBig,slice,mem,copy", "{path}");
        assert_eq!(net.requests.lock().expect("журнал").iter().filter(|u| *u == path).count(), 5, "{path}");
    }
}

/// Blink `DidFailLoadingBlob`: `error`, `close` 1006; сообщения после `Blob` не уходят.
#[test]
fn unread_file_in_websocket() {
    let d = Dir::new("socket");
    let a = d.file("a.txt", b"hello");
    let (mut p, net) = load_net(UNREAD);
    set(&mut p, "f", &[&a]);
    ev(&mut p, "const ws = new WebSocket('ws://127.0.0.1:1/ws'); globalThis.out = [];
        for (const t of ['open', 'error', 'close']) ws.addEventListener(t, e => out.push(t + (t == 'close' ? e.code + ':' + e.wasClean : ''))); 0");
    idle(&mut p);
    ev(&mut p, "ws.send(f.files[0]); 0");
    idle(&mut p);
    std::fs::remove_file(&a).expect("файл теста");
    assert_eq!(ev(&mut p, "ws.send('before'); ws.send(f.files[0]); ws.send('after'); ws.bufferedAmount + ':' + ws.readyState"), "21:1");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out.join() + ' ' + ws.readyState"), "open,error,close1006:false 3");
    let want = [WebSocketCommand::Binary(b"hello".to_vec()), WebSocketCommand::Text("before".into())];
    assert_eq!(*net.sent.lock().expect("журнал"), want);
}

/// Размер файла в ключе IndexedDB — из снимка, содержимое для него не читается.
#[test]
fn idb_key_from_file_size() {
    let d = Dir::new("idb-size");
    let a = d.file("a.txt", b"hello");
    let mut p = load("<input type=file id=f>");
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "f.files[0].size"), "5");
    std::fs::remove_file(&a).expect("файл теста");
    ev(&mut p, "const open = indexedDB.open('size', 1); open.onupgradeneeded = () => {
        const r = open.result.createObjectStore('s', {keyPath: 'size'}).put(f.files[0]);
        r.onsuccess = () => globalThis.key = r.result; }; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "key"), "5");
}

/// XHR с исчезнувшим файлом (Blink `CreateRequest`, `DidFail`): ход начат, затем `error`; синхронный — `NetworkError`.
#[test]
fn unread_file_in_xhr() {
    let d = Dir::new("xhr");
    let a = d.file("a.txt", b"hello");
    let (mut p, net) = load_net(UNREAD);
    set(&mut p, "f", &[&a]);
    assert_eq!(ev(&mut p, "f.files[0].size"), "5");
    std::fs::remove_file(&a).expect("файл теста");
    ev(&mut p, "globalThis.out = {}; const all = ['loadstart', 'progress', 'load', 'error', 'abort', 'timeout', 'loadend'];
        function post(k, body) { const x = new XMLHttpRequest(), l = out[k] = []; x.open('POST', '/xhr');
            x.onreadystatechange = () => l.push('rs' + x.readyState);
            for (const t of all) { x.addEventListener(t, () => l.push(t)); x.upload.addEventListener(t, e => l.push('up-' + t + e.total)); }
            x.send(body); l.push('sent'); return x; }
        post('file', f.files[0]); post('form', new FormData(fm)); post('abort', f.files[0]).abort();
        const s = new XMLHttpRequest(); s.open('POST', '/xhr', false);
        try { s.send(f.files[0]); out.sync = 'ok'; } catch (e) { out.sync = e.name + ':' + e.message + ',' + s.readyState + s.status; } 0");
    idle(&mut p);
    // Файл с диска целиком входит в размер тела как -1 (Blink `EncodedFormData::SizeInBytes`).
    let failed = "loadstart,up-loadstart4294967295,sent,rs4,up-error0,up-loadend0,error,loadend";
    assert_eq!(ev(&mut p, "out.file.join()"), failed);
    ev(&mut p, "const w = new FormData; w.append('up', new File([], 'a.txt', {type: 'text/plain'})); new Response(w).text().then(t => out.wrap = t.length); 0");
    idle(&mut p);
    // Обёртка `multipart` с пустым файлом, минус один.
    let wrap: u32 = ev(&mut p, "out.wrap").parse().expect("длина обёртки");
    assert_eq!(ev(&mut p, "out.form.join()"), failed.replace("4294967295", &(wrap - 1).to_string()));
    assert_eq!(ev(&mut p, "out.abort.join()"), "loadstart,up-loadstart4294967295,sent,rs4,up-abort0,up-loadend0,abort,loadend");
    let sync = "NetworkError:Failed to execute 'send' on 'XMLHttpRequest': Failed to load 'http://127.0.0.1:1/xhr'.,40";
    assert_eq!(ev(&mut p, "out.sync"), sync);
    // Только значок самой страницы.
    assert_eq!(*net.requests.lock().expect("журнал"), ["/favicon.ico"]);
}

/// `blob:` URL файла читает его при обращении: новое содержимое с прежним временем видно, изменённый и исчезнувший файл — ошибка сети.
#[test]
fn object_url_reads_file_on_fetch() {
    let d = Dir::new("object-url");
    let a = d.file("a.txt", b"one");
    let mut p = load("<input type=file id=f>");
    set(&mut p, "f", &[&a]);
    ev(&mut p, "const url = URL.createObjectURL(f.files[0]), range = {headers: {Range: 'bytes=1-2'}};
        async function get(init) { try { const r = await fetch(url, init); return [r.status, r.headers.get('content-type'),
            r.headers.get('content-length'), r.headers.get('content-range'), await r.text()].join(); } catch (e) { return e.name + ': ' + e.message; } }
        function xhr() { return new Promise(done => { const x = new XMLHttpRequest(); x.open('GET', url);
            x.onload = () => done(x.responseText); x.onerror = () => done('error'); x.send(); }); }
        async function run() { globalThis.out = [await get(), await get(range), await xhr()].join('|'); } 0");
    d.file("a.txt", b"second");
    ev(&mut p, "run(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "out"), "200,text/plain,6,,second|206,text/plain,2,bytes 1-2/6,ec|second");
    for gone in [false, true] {
        if gone {
            std::fs::remove_file(&a).expect("файл теста");
        } else {
            std::fs::write(&a, b"third").expect("файл теста");
        }
        ev(&mut p, "run(); 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, "out"), "TypeError: Failed to fetch|TypeError: Failed to fetch|error", "{gone}");
    }
}

/// Канал, выбранный напрямую, — пустой файл; вставший на место выбранного файла — не читается. Поток страницы
/// не висит (съёмка Chrome 157).
#[cfg(unix)]
#[test]
fn fifo_reads_empty() {
    let d = Dir::new("fifo");
    let (pipe, a) = (d.0.join("pipe"), d.file("a.txt", b"hello"));
    let make = |p: &Path| assert!(std::process::Command::new("mkfifo").arg(p).status().expect("mkfifo").success());
    make(&pipe);
    let mut p = load("<input type=file id=f multiple>");
    set(&mut p, "f", &[&pipe, &a]);
    std::fs::remove_file(&a).expect("файл теста");
    make(&a);
    ev(&mut p, "globalThis.r = []; [...f.files].forEach((x, i) => x.text().then(t => r[i] = 'ok' + t, e => r[i] = e.name)); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[...r, f.files[0].size].join()"), "ok,NotReadableError,0");
}

/// Время изменения запоминается при выборе: файл с другим временем не читается ни одним путём, замена
/// с прежним временем — в том числе ссылкой — читается (съёмка Chrome 157).
#[test]
fn file_changed_after_choice() {
    // Собраны до замены: срез, копии, смеси частей, копии копий и их срезы.
    const EARLY: &str = "{ const g = f.files[0], mix = new Blob(['<', g, new Uint8Array([33])]), copy = new Blob([g]);
        globalThis.early = {slice: g.slice(1, 3), copy, file: new File([g], 'n'), mix, copy2: new Blob([copy]), copyMix: new File(['[', mix, ']'], 'm'),
            copySlice: copy.slice(1, 3), ofSlice: new Blob([g.slice(1, 3)]), mixFile: mix.slice(1, 3), mixCross: mix.slice(0, 3), mixText: mix.slice(0, 1),
            sc: structuredClone(g), scMix: structuredClone(mix)}; } 0";
    const READ: &str = "globalThis.out = {}; { const g = f.files[0], fd = new FormData; fd.append('x', g);
        const put = (k, q) => q.then(t => out[k] = t, e => out[k] = e.name);
        for (const k in early) put(k, early[k].text());
        put('text', g.text()); put('lateSlice', g.slice(1, 3).text()); put('lateCopy', new Blob([g]).text()); put('lateMix', new Blob(['<', g, '>']).text());
        put('lateSc', structuredClone(g).text());
        put('clone', f.cloneNode().files[0].text()); put('response', new Response(g).text()); put('form', new Response(fd).text().then(() => 'ok')); } 0";
    const SHOW: &str = "[...Object.keys(early), 'text', 'lateSlice', 'lateCopy', 'lateMix', 'lateSc', 'clone', 'response', 'form'].map(k => out[k]).join()";
    let ok = "RI,ORIG,ORIG,<ORIG!,ORIG,[<ORIG!],RI,RI,OR,<OR,<,ORIG,<ORIG!,ORIG,RI,ORIG,<ORIG>,ORIG,ORIG,ORIG,ok";
    let no = "NotReadableError";
    let failed = format!("{},<,{},TypeError,TypeError", [no; 10].join(","), [no; 8].join(","));
    let failed = failed.as_str();
    let d = Dir::new("changed");
    let a = d.file("a.txt", b"orig");
    let mut p = load("<input type=file id=f>");
    let mut read = |change: &dyn Fn()| {
        set(&mut p, "f", &[&a]);
        ev(&mut p, EARLY);
        change();
        ev(&mut p, READ);
        idle(&mut p);
        ev(&mut p, SHOW)
    };
    let same = || drop(d.file("a.txt", b"ORIG"));
    assert_eq!(read(&same), ok);
    assert_eq!(read(&|| std::fs::write(&a, b"ORIG").expect("файл теста")), failed);
    #[cfg(unix)]
    for (changed, want) in [(false, ok), (true, failed)] {
        std::fs::remove_file(&a).expect("файл теста");
        same();
        let to = d.file("to.txt", b"ORIG");
        if changed {
            std::fs::write(&to, b"ORIG").expect("файл теста");
        }
        let relink = || {
            std::fs::remove_file(&a).expect("файл теста");
            std::os::unix::fs::symlink(&to, &a).expect("ссылка теста");
        };
        assert_eq!(read(&relink), want, "{changed}");
    }
}

/// Отказ из-за непрочитанного файла приходит позже `setTimeout(0)` и `MessageChannel`: `abort()` из них
/// успевает раньше (съёмка Chrome 157).
#[test]
fn unread_file_abort() {
    let d = Dir::new("unread-abort");
    let a = d.file("a.txt", b"hello");
    let (mut p, _net) = load_net(UNREAD);
    set(&mut p, "f", &[&a]);
    std::fs::remove_file(&a).expect("файл теста");
    ev(&mut p, "globalThis.out = {}; globalThis.order = []; const g = f.files[0];
        const later = {now: c => c(), micro: c => queueMicrotask(c), t0: c => setTimeout(c, 0), none: () => {},
            msg: c => { const m = new MessageChannel; m.port1.onmessage = c; m.port2.postMessage(0); }};
        for (const k in later) {
            const c = new AbortController; fetch('/f', {method: 'POST', body: g, signal: c.signal}).catch(e => out[k] = e.name); later[k](() => c.abort());
            const x = new XMLHttpRequest, l = out['x' + k] = []; x.open('POST', '/x'); for (const t of ['error', 'abort']) x.addEventListener(t, () => l.push(t));
            x.send(g); later[k](() => x.abort()); }
        fetch('/f', {method: 'POST', body: g}).catch(() => order.push('reject'));
        for (const k of ['msg', 't0', 'micro']) later[k](() => order.push(k)); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "['now', 'micro', 't0', 'msg', 'none'].map(k => out[k] + '/' + out['x' + k]).join()"),
        "AbortError/abort,AbortError/abort,AbortError/abort,AbortError/abort,TypeError/error");
    assert_eq!(ev(&mut p, "order[0] + order.length + order.at(-1)"), "micro4reject");
}
