//! Холст на снимке и в кадре окна `--show` (ADR 159; Blink `HTMLCanvasPainter::PaintReplaced`,
//! `DrawingBuffer::PrepareTransferableResource`): сцена WebGL без `preserveDrawingBuffer`, нарисованная в
//! `requestAnimationFrame`, видна у самой страницы и из кадра другого источника. Ожидаемые цвета — из сцены.
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use untra_dom::{CaptureLayout, FrameShots};
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url, Watch};

use super::webgl_triangle::{angle, swiftshader_profile};

const GREY: [u8; 3] = [221, 221, 221];
const RED: [u8; 3] = [200, 0, 0];
const GREEN: [u8; 3] = [0, 160, 0];
const BLUE: [u8; 3] = [0, 0, 220];
const YELLOW: [u8; 3] = [230, 210, 0];

struct Server(HashMap<&'static str, String>);

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let body = self.0.get(request.url.path());
        reply.send(Ok(Response {
            status: if body.is_some() { 200 } else { 404 },
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            body: body.map(|b| b.clone().into_bytes()).unwrap_or_default(),
            url: request.url.clone(),
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

/// Холст 80×60 в точке 10,10 на сером: синий фон, у верхнего левого угла — квадрат 20×20 цвета `mark`
/// (красный), у нижнего правого — зелёный, нарисованный шейдером; в середине — 20×20 синего с альфой 0.5.
pub(crate) const SCENE: &str = "<!DOCTYPE html><style>body { margin: 0; background: #ddd } #c { position: absolute; left: 10px; top: 10px }</style>
<canvas id=c width=80 height=60></canvas><script>
const gl = c.getContext('webgl');
const sh = (t, src) => { const s = gl.createShader(t); gl.shaderSource(s, src); gl.compileShader(s); return s };
const p = gl.createProgram();
gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 p; void main() { gl_Position = vec4(p, 0., 1.); }'));
gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; uniform vec4 u; void main() { gl_FragColor = u; }'));
gl.linkProgram(p); gl.useProgram(p);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([.5, -1, 1, -1, .5, -1/3, 1, -1/3]), gl.STATIC_DRAW);
const at = gl.getAttribLocation(p, 'p');
gl.enableVertexAttribArray(at); gl.vertexAttribPointer(at, 2, gl.FLOAT, false, 0, 0);
const rect = (x, y, w, h, r, g, b, a) => { gl.scissor(x, y, w, h); gl.clearColor(r / 255, g / 255, b / 255, a); gl.clear(gl.COLOR_BUFFER_BIT) };
let mark = [200, 0, 0], frames = 0;
const draw = () => {
  gl.enable(gl.SCISSOR_TEST);
  rect(0, 0, 80, 60, 0, 0, 220, 1);
  rect(0, 40, 20, 20, ...mark, 1);
  rect(30, 20, 20, 20, 0, 0, 128, .5);
  gl.disable(gl.SCISSOR_TEST);
  gl.uniform4f(gl.getUniformLocation(p, 'u'), 0, 160 / 255, 0, 1);
  gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  if (++frames % 3) requestAnimationFrame(draw);
};
requestAnimationFrame(draw);
onmessage = e => { mark = e.data; requestAnimationFrame(draw) };
</script>";

/// Страница с кадром другого источника в точке 20,20: холст — со смещением 30,30.
const PARENT: &str = "<!DOCTYPE html><style>body { margin: 0; background: #ddd } #f { position: absolute; left: 20px; top: 20px; width: 110px; height: 90px; border: 0 }</style>
<iframe id=f src='https://other.test/scene'></iframe>";

struct Shown {
    p: Page,
    watch: Arc<Watch>,
    shots: FrameShots,
}

struct Picture {
    width: usize,
    rgb: Vec<[u8; 3]>,
}

impl Picture {
    fn of(r: &untra_gfx::show::Recorded) -> Picture {
        let f = r.raster().expect("растр");
        Picture { width: f.width as usize, rgb: f.bgra.as_chunks::<4>().0.iter().map(|p| [p[2], p[1], p[0]]).collect() }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        self.rgb[y * self.width + x]
    }
}

impl Shown {
    fn open(top: &str) -> Shown {
        angle();
        let docs = HashMap::from([("/", top.to_owned()), ("/scene", SCENE.to_owned())]);
        let watch = Watch::new();
        let opts = LoadOptions {
            virtual_time: true,
            loader: Some(Arc::new(Server(docs))),
            profile: Some(Arc::new(swiftshader_profile())),
            watch: Some(watch.clone()),
            ..LoadOptions::DEFAULT
        };
        let p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts).expect("загрузка");
        let mut s = Shown { p, watch, shots: FrameShots::default() };
        s.idle();
        s
    }

    fn idle(&mut self) {
        let done = self.p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(60) });
        assert_eq!(done, RunOutcome::Idle);
    }

    fn ev(&mut self, src: &str) -> String {
        self.p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
    }

    fn screenshot(&mut self) -> Picture {
        let i = self.p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        let px = |x, y| i.pixel(x, y).map(|p| [p[0], p[1], p[2]]).expect("пиксель");
        Picture { width: i.width as usize, rgb: (0..i.height).flat_map(|y| (0..i.width).map(move |x| (x, y))).map(|(x, y)| px(x, y)).collect() }
    }

    fn frame(&mut self) -> Picture {
        let c = self.p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &self.shots).expect("съём").expect("раскладка готова");
        assert!(!c.partial, "раскладка вложенного кадра не готова");
        Picture::of(&c.image)
    }

    /// Кадр, отданный зрителю на просьбы, — первый, где в точке `x`, `y` цвет `want`. Готовую работу страницы тест
    /// исполняет между просьбами, как хозяин показа: перед близкой работой кадр не снимают.
    fn asked(&mut self, x: usize, y: usize, want: [u8; 3]) -> bool {
        let start = Instant::now();
        let (mut turns, mut last) = (0, None);
        while start.elapsed() < Duration::from_secs(5) {
            turns += 1;
            if self.p.next_work().is_some_and(|due| due.is_zero()) {
                self.p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_millis(10) });
            }
            self.watch.request_frame(4000, 4000);
            self.p.serve_watch();
            if let Some(f) = self.watch.take_frame() {
                last = Some(Picture::of(&f.image).at(x, y));
                if last == Some(want) {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!("оборотов {turns}, последний цвет {last:?}, нужен {want:?}, работа через {:?}", self.p.next_work());
        false
    }
}

/// Сцена с холстом в точке `o`, `o`; квадрат — цвета `mark`.
fn check(p: &Picture, o: usize, mark: [u8; 3], what: &str) {
    let got = [(0, 0), (19, 19), (20, 20), (79, 0), (61, 41), (79, 59), (0, 59)].map(|(x, y)| p.at(o + x, o + y));
    assert_eq!(got, [mark, mark, BLUE, BLUE, GREEN, GREEN, BLUE], "{what}");
    assert_eq!([p.at(o - 1, o), p.at(o + 80, o + 59), p.at(o, o + 60)], [GREY; 3], "{what}: мимо холста");
    // Альфа 0.5 (128/255), цвет премультиплицирован: 128 + 221·(1 − 128/255) ≈ 238, 221·(1 − 128/255) ≈ 110.
    let mix = p.at(o + 40, o + 30);
    assert!([110, 110, 238].iter().zip(mix).all(|(w, g)| g.abs_diff(*w) <= 1), "{what}: полупрозрачный {mix:?}");
}

#[test]
fn scene_is_seen_on_the_page_and_in_a_cross_origin_frame() {
    for (top, o, who) in [(SCENE, 10, "страница"), (PARENT, 30, "кадр другого источника")] {
        let mut s = Shown::open(top);
        check(&s.screenshot(), o, RED, &format!("{who}: снимок"));
        check(&s.frame(), o, RED, &format!("{who}: окно"));
        check(&s.screenshot(), o, RED, &format!("{who}: повторный снимок"));
        // Правка одного холста: документ прежний, картинка новая.
        assert!(s.asked(o + 5, o + 5, RED), "{who}: первый кадр зрителя");
        let send = if o == 10 { "postMessage([230, 210, 0], '*')" } else { "f.contentWindow.postMessage([230, 210, 0], '*')" };
        s.ev(send);
        s.idle();
        assert!(s.asked(o + 5, o + 5, YELLOW), "{who}: правка холста не дошла до зрителя");
        check(&s.screenshot(), o, YELLOW, &format!("{who}: снимок после правки"));
    }
}

/// Чтение после показа отдаёт странице очищенный буфер, а на экране остаётся показанный кадр — до
/// следующего рисования; потерянный контекст не рисуется, смена размера очищает холст.
#[test]
fn reading_keeps_the_presented_frame() {
    let mut s = Shown::open(SCENE);
    let read = "(() => { const px = new Uint8Array(4); gl.readPixels(5, 55, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px); return px.join() })()";
    let blank = "(() => { const b = document.createElement('canvas'); b.width = 80; b.height = 60; return c.toDataURL() === b.toDataURL() })()";
    assert_eq!(s.ev(blank), "true", "буфер после показа очищен");
    check(&s.screenshot(), 10, RED, "после toDataURL");
    check(&s.frame(), 10, RED, "после toDataURL, окно");
    assert_eq!(s.ev(read), "0,0,0,0");
    check(&s.screenshot(), 10, RED, "после readPixels");
    // `HTMLCanvasElement::Reset`: прежний размер WebGL-холст не трогает, другой — очищает.
    s.ev("c.width = 80");
    s.idle();
    check(&s.screenshot(), 10, RED, "тот же размер");
    s.ev("c.width = 81; c.width = 80");
    s.idle();
    assert_eq!(s.screenshot().at(15, 15), GREY, "смена размера");
    s.ev("postMessage([230, 210, 0], '*')");
    s.idle();
    check(&s.screenshot(), 10, YELLOW, "новое рисование");
    s.ev("gl.getExtension('WEBGL_lose_context').loseContext()");
    s.idle();
    assert_eq!(s.screenshot().at(15, 15), GREY, "потерянный контекст");
}

/// Холсты 2D и `bitmaprenderer` рисуются так же: с размером бокса, прозрачностью и правкой без раскладки.
#[test]
fn canvas_2d_and_bitmap_are_drawn() {
    let top = "<!DOCTYPE html><style>body { margin: 0; background: #ddd } canvas { position: absolute; left: 10px; top: 10px }</style>
        <canvas id=c width=40 height=30 style='width: 80px; height: 60px'></canvas><canvas id=b width=20 height=20 style='left: 110px'></canvas><canvas id=e style='left: 150px'></canvas><script>
        const g = c.getContext('2d'); g.fillStyle = 'rgb(200 0 0)'; g.fillRect(0, 0, 20, 15);
        const o = document.createElement('canvas'); o.width = o.height = 20; const x = o.getContext('2d');
        x.fillStyle = 'rgb(0 160 0)'; x.fillRect(0, 0, 20, 20);
        createImageBitmap(o).then(i => b.getContext('bitmaprenderer').transferFromImageBitmap(i));</script>";
    let mut s = Shown::open(top);
    let want = [RED, GREY, GREEN, GREY];
    let points = |p: &Picture| [p.at(20, 20), p.at(70, 50), p.at(120, 20), p.at(160, 20)];
    assert_eq!(points(&s.screenshot()), want, "снимок");
    assert_eq!(points(&s.frame()), want, "окно");
    assert!(s.asked(20, 20, RED));
    s.ev("g.fillStyle = 'rgb(0 0 220)'; g.fillRect(0, 0, 40, 30)");
    s.idle();
    assert!(s.asked(70, 50, BLUE), "правка 2D не дошла до зрителя");
    s.ev("g.reset()");
    s.idle();
    assert!(s.asked(70, 50, GREY), "сброс 2D не дошёл до зрителя");
}
