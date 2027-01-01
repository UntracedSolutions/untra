//! Ручная проверка окна: градиент с бегущей полосой, 12 секунд; каждые 3 секунды новые пропорции при той же ширине.
//! Между сменами окно можно тянуть за края, разворачивать и прижимать к краю экрана: белая рамка картинки должна быть
//! видна со всех сторон. `cargo run -p untra-show-win --example demo` (Windows).

#[cfg(windows)]
fn main() -> Result<(), String> {
    use std::time::{Duration, Instant};

    let window = untra_show_win::Window::open("Untra — demo", 1280, 720)?;
    println!("opened, client {:?}, dpi {}", window.size(), window.dpi());
    let edge = |v: u32, side: u32| v < 2 || v + 2 >= side;
    let start = Instant::now();
    let mut frames = 0;
    let mut views = [(1280, 720), (390, 844), (1600, 500), (1280, 720)].into_iter().enumerate().peekable();
    while start.elapsed() < Duration::from_secs(12) && !window.closed() {
        if let Some((_, (w, h))) = views.next_if(|&(i, _)| start.elapsed() >= Duration::from_secs(3 * i as u64)) {
            println!("aspect {w}:{h}, client before {:?}", window.size());
            window.set_aspect(w, h);
            window.set_aspect(0, h); // нулевая сторона — ничего
        }
        let (w, h) = window.size();
        let bar = start.elapsed().as_millis() as u32 % 3000 * w / 3000;
        let mut bgra = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            for x in 0..w {
                let px = [(x * 255 / w) as u8, (y * 255 / h) as u8, 64, 255];
                bgra.extend_from_slice(if x.abs_diff(bar) < 4 || edge(x, w) || edge(y, h) { &[255; 4] } else { &px });
            }
        }
        window.present(w, h, bgra);
        window.set_title(&format!("Untra — demo — {w}x{h}"));
        frames += 1;
        std::thread::sleep(Duration::from_millis(33));
    }
    // Неверная длина — пропуск, не паника.
    window.present(10, 10, vec![0; 3]);
    println!("frames {frames}, client {:?}, closed by user: {}", window.size(), window.closed());
    let start = Instant::now();
    drop(window);
    println!("closed in {:?}", start.elapsed());
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
