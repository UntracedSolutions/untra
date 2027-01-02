//! Ручная проверка окна: градиент с бегущей полосой, 12 секунд; каждые 3 секунды новые пропорции при той же ширине.
//! Между сменами окно можно тянуть за края, разворачивать и прижимать к краю экрана: белая рамка картинки должна быть
//! видна со всех сторон. Дисплей — из окружения: `DISPLAY=:N cargo run -p untra-show-linux --example demo-linux`.

#[cfg(target_os = "linux")]
fn main() -> Result<(), String> {
    use std::time::{Duration, Instant};

    let window = untra_show_linux::Window::open("Untra — demo", 1280, 720)?;
    println!("opened, client {:?}, dpi {}", window.size(), window.dpi());
    window.time_paints();
    let edge = |v: u32, side: u32| v < 2 || v + 2 >= side;
    let start = Instant::now();
    let mut frames = 0;
    let mut painted = 0;
    let mut views = [(1280, 720), (390, 844), (1600, 500), (1280, 720)].into_iter().enumerate().peekable();
    while start.elapsed() < Duration::from_secs(12) && !window.closed() {
        if let Some((_, (w, h))) = views.next_if(|&(i, _)| start.elapsed() >= Duration::from_secs(3 * i as u64)) {
            println!("aspect {w}:{h}, client before {:?}", window.size());
            window.set_aspect(w, h);
        }
        let (w, h) = window.size();
        if w > 0 {
            let bar = start.elapsed().as_millis() as u32 % 3000 * w / 3000;
            let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
            for y in 0..h {
                for x in 0..w {
                    let px = [(x * 255 / w) as u8, (y * 255 / h) as u8, 64, 255];
                    bgra.extend_from_slice(if x.abs_diff(bar) < 4 || edge(x, w) || edge(y, h) {
                        &[255; 4]
                    } else {
                        &px
                    });
                }
            }
            window.present(w, h, bgra);
            window.set_title(&format!("Untra — demo — {w}x{h}"));
            frames += 1;
        }
        painted += window.painted().len();
        std::thread::sleep(Duration::from_millis(33));
    }
    println!("frames {frames}, painted {painted}, client {:?}, closed: {}", window.size(), window.closed());
    let start = Instant::now();
    drop(window);
    println!("closed in {:?}", start.elapsed());
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
