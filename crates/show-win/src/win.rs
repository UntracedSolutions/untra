//! Окно Win32 на собственном потоке. Весь `unsafe` крейта — здесь.
#![allow(unsafe_code)]

use std::cell::OnceCell;
use std::io::Error;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLACK_BRUSH, BeginPaint, DIB_RGB_COLORS, EndPaint, FillRect, GetMonitorInfoW,
    GetStockObject, HALFTONE, HDC, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, PAINTSTRUCT, SRCCOPY, SetBrushOrgEx,
    SetStretchBltMode, StretchDIBits,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetCursorPos, GetMessageW, GetWindowPlacement, GetWindowRect, IDC_ARROW, IsIconic, IsZoomed, LoadCursorW,
    MINMAXINFO, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SIZE_MAXIMIZED, SIZE_MINIMIZED, SM_CXMAXTRACK,
    SM_CXMINTRACK, SM_CYMAXTRACK, SM_CYMINTRACK, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WINDOWPLACEMENT,
    WINDOWPOS, WM_APP, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETDPISCALEDSIZE, WM_GETMINMAXINFO, WM_PAINT,
    WM_SIZE, WM_SIZING, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

use crate::geom::{Rect, Shape, Wish, same_aspect, wide};

/// Единственное своё сообщение: «в `State` есть новое» (картинка, заголовок, пропорции или просьба закрыться).
const WM_UPDATE: u32 = WM_APP + 1;
const OPEN_LIMIT: Duration = Duration::from_secs(10);
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
const MAX_SIDE: u32 = 32_767;

struct Frame {
    /// Какая по счёту отдана в `present`.
    number: u64,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

#[derive(Default)]
struct State {
    frame: Option<Arc<Frame>>,
    /// Сколько картинок отдано в `present`, включая пропущенные.
    presented: u64,
    /// Номер последней нарисованной картинки и, если просили, когда нарисованы ещё не забранные.
    painted: u64,
    paints: Option<Vec<(u64, Instant)>>,
    title: Option<Vec<u16>>,
    /// Пропорции клиентской области сейчас и просьба о новых, ещё не принятая потоком окна.
    aspect: (u32, u32),
    next_aspect: Option<(u32, u32)>,
    /// Меняет только поток окна.
    wish: Wish,
    size: (u32, u32),
    dpi: u32,
    /// `WM_UPDATE` уже в очереди: зависшее окно не копит сообщения.
    posted: bool,
    close: bool,
    closed: bool,
    done: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    done: Condvar,
}

impl Shared {
    /// Под замком нет вызовов, которые входят в `wndproc` или ждут поток окна.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Конец потока окна при любом исходе, включая панику.
struct Done(Arc<Shared>);

impl Drop for Done {
    fn drop(&mut self) {
        let mut st = self.0.lock();
        (st.closed, st.done, st.size, st.frame) = (true, true, (0, 0), None);
        self.0.done.notify_all();
    }
}

thread_local! {
    static SHARED: OnceCell<Arc<Shared>> = const { OnceCell::new() };
}

/// Окно просмотра. Методы не ждут поток окна; `Drop` закрывает окно и ждёт поток не дольше двух секунд.
pub struct Window {
    shared: Arc<Shared>,
    /// `HWND` числом: указатель не `Send`, а здесь он нужен только для `PostMessageW`.
    hwnd: isize,
}

impl Window {
    /// Открывает окно, не забирая фокус. Размер — клиентская область в точках 96 DPI: умножается на DPI монитора;
    /// окно с рамкой не помещается в его рабочую область — меньше, с теми же пропорциями.
    pub fn open(title: &str, width: u32, height: u32) -> Result<Window, String> {
        let shared = Arc::new(Shared::default());
        // Без буфера: поток узнаёт, что его не дождались, и сам убирает окно.
        let (tx, rx) = sync_channel(0);
        let (theirs, title) = (shared.clone(), wide(title));
        std::thread::Builder::new()
            .name("untra-show".into())
            .spawn(move || run(theirs, &title, (width, height), &tx))
            .map_err(|e| format!("window thread: {e}"))?;
        let hwnd = rx.recv_timeout(OPEN_LIMIT).map_err(|e| format!("window thread: {e}"))??;
        Ok(Window { shared, hwnd })
    }

    /// Новая картинка: BGRA сверху вниз без отступов между строками. Неверные размеры или длина — пропуск.
    pub fn present(&self, width: u32, height: u32, bgra: Vec<u8>) {
        let sides = 1..=MAX_SIDE;
        let len = u64::from(width) * u64::from(height) * 4;
        if sides.contains(&width) && sides.contains(&height) && bgra.len() as u64 == len {
            self.update(|st| {
                st.presented += 1;
                st.frame = Some(Arc::new(Frame { number: st.presented, width, height, bgra }));
            });
        } else {
            self.shared.lock().presented += 1;
        }
    }

    /// С этого вызова окно запоминает, когда нарисовало каждую картинку: их забирает [`Window::painted`].
    pub fn time_paints(&self) {
        self.shared.lock().paints = Some(Vec::new());
    }

    /// Нарисованное с прошлого вызова: какая по счёту картинка из отданных в `present` и когда кончилась её первая
    /// отрисовка. Номера только растут; пропущенный — картинку сменила следующая. Без `time_paints` — пусто.
    pub fn painted(&self) -> Vec<(u64, Instant)> {
        self.shared.lock().paints.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub fn set_title(&self, title: &str) {
        let title = wide(title);
        self.update(|st| st.title = Some(title));
    }

    /// Клиентская область принимает пропорции `width:height` при ширине, которую задал `open` или пользователь; не
    /// помещается в рабочую область — меньше, но сама ширина запоминается.
    /// Свёрнутое окно примет их при восстановлении. Те же пропорции или нулевая сторона — ничего.
    pub fn set_aspect(&self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.update(|st| st.next_aspect = Some((width, height)));
        }
    }

    /// Клиентская область в физических пикселях; свёрнутое или закрытое окно — `(0, 0)`.
    pub fn size(&self) -> (u32, u32) {
        self.shared.lock().size
    }

    /// Точек на дюйм у монитора, где сейчас окно: 96 — масштаб 100 %. У закрытого окна — последнее значение.
    pub fn dpi(&self) -> u32 {
        self.shared.lock().dpi
    }

    pub fn closed(&self) -> bool {
        self.shared.lock().closed
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        let mut st = self.shared.lock();
        if st.closed {
            return;
        }
        change(&mut st);
        if !st.posted {
            // SAFETY: PostMessageW не ждёт получателя и не читает память; `closed` под тем же замком ложно, значит
            // WM_DESTROY ещё не обработан и `hwnd` — наше окно, а не чужое с тем же номером.
            st.posted = unsafe { PostMessageW(self.hwnd as HWND, WM_UPDATE, 0, 0) } != 0;
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.update(|st| st.close = true);
        let _ = self.shared.done.wait_timeout_while(self.shared.lock(), CLOSE_LIMIT, |st| !st.done);
    }
}

fn run(shared: Arc<Shared>, title: &[u16], want: (u32, u32), tx: &SyncSender<Result<isize, String>>) {
    let _done = Done(shared.clone());
    // До создания окна: WM_GETMINMAXINFO приходит уже из CreateWindowExW.
    shared.lock().aspect = want;
    SHARED.with(|s| s.set(shared).ok());
    let hwnd = match create(title, want) {
        Ok(hwnd) => hwnd,
        Err(e) => return drop(tx.send(Err(e))),
    };
    if tx.send(Ok(hwnd as isize)).is_ok() {
        let mut msg = MSG::default();
        // SAFETY: `msg` жив весь цикл; hwnd = NULL — все сообщения этого потока. 0 — WM_QUIT, -1 — ошибка.
        while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
            // SAFETY: `msg` заполнен GetMessageW.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    // SAFETY: окно создано этим потоком; уже уничтоженное — просто отказ вызова.
    unsafe { DestroyWindow(hwnd) };
}

fn create(title: &[u16], want: (u32, u32)) -> Result<HWND, String> {
    let class = wide("UntraShowWindow");
    // SAFETY: меняет осведомлённость только текущего потока, режим процесса прежний.
    check("SetThreadDpiAwarenessContext", unsafe {
        !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null()
    })?;
    // SAFETY: NULL — модуль exe; он живёт до конца процесса.
    let instance = unsafe { GetModuleHandleW(null()) };
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance: instance,
        // SAFETY: системный курсор по номеру ресурса; NULL при отказе допустим.
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        lpszClassName: class.as_ptr(),
        ..Default::default()
    };
    // SAFETY: `wc` и имя класса живы на время вызова; `wndproc` живёт до конца процесса (модуль не выгружается).
    let known = unsafe { RegisterClassExW(&wc) } != 0
        || Error::last_os_error().raw_os_error() == Some(ERROR_CLASS_ALREADY_EXISTS as i32);
    check("RegisterClassExW", known)?;

    // Монитор, на котором сейчас работает пользователь; при отказе GetCursorPos — основной.
    let mut at = POINT::default();
    let (mut dpi, mut dpi_y) = (96, 96);
    // SAFETY: все указатели — на живые локальные переменные; DEFAULTTOPRIMARY не даёт NULL.
    let monitor = unsafe {
        GetCursorPos(&mut at);
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        monitor
    };
    let (shape, _) = shape(want, dpi, monitor)?;
    let at = shape.initial(want, dpi);
    SHARED.with(|s| {
        if let Some(mut st) = s.get().map(|s| s.lock()) {
            (st.wish.client, st.wish.shown, st.dpi) = (shape.wanted(want, dpi), at.size(), dpi);
        }
    });
    let (x, y, (w, h)) = (at.left, at.top, side(at.size()));
    // SAFETY: строки оканчиваются нулём и живы на время вызова; класс зарегистрирован, параметр создания не нужен.
    let hwnd = unsafe {
        let (parent, menu) = (null_mut(), null_mut());
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            w,
            h,
            parent,
            menu,
            instance,
            null(),
        )
    };
    check("CreateWindowExW", !hwnd.is_null())?;
    let flags = SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
    // SAFETY: окно своё, только что создано. Первый ShowWindow процесса может взять режим из STARTUPINFO (клиент MCP
    // запускает нас скрыто), поэтому показ повторяет SetWindowPos: на него STARTUPINFO не действует.
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, flags);
    }
    // SAFETY: окно своё; 0 — отказ, тогда остаётся DPI монитора.
    let own = unsafe { GetDpiForWindow(hwnd) };
    let (size, dpi) = (client(hwnd), if own == 0 { dpi } else { own });
    SHARED.with(|s| {
        if let Some(mut st) = s.get().map(|s| s.lock()) {
            (st.size, st.dpi) = (size, dpi);
        }
    });
    Ok(hwnd)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let handled = catch_unwind(AssertUnwindSafe(|| handle(hwnd, msg, wp, lp))).unwrap_or_else(|payload| {
        // Сброс содержимого паники сам может запаниковать — уже за catch_unwind.
        std::mem::forget(payload);
        // SAFETY: без указателей; цикл сообщений завершится, и поток уберёт окно.
        unsafe { PostQuitMessage(1) };
        None
    });
    // SAFETY: параметры переданы системой и отдаются ей же без изменений.
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

/// `None` — обработка по умолчанию. Ввод пользователя сюда не входит: он достаётся DefWindowProcW и дальше не идёт.
fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let shared = SHARED.try_with(|s| s.get().cloned()).ok().flatten()?;
    match msg {
        WM_UPDATE => {
            let (title, turned, close) = {
                let mut st = shared.lock();
                st.posted = false;
                let turned = st.next_aspect.take().filter(|&next| !same_aspect(next, st.aspect));
                st.aspect = turned.unwrap_or(st.aspect);
                (st.title.take(), turned, st.close)
            };
            // SAFETY: окно своё, вызов из его потока; строка оканчивается нулём и жива на время вызова.
            unsafe {
                if close {
                    DestroyWindow(hwnd);
                    return Some(0);
                }
                if let Some(title) = title {
                    SetWindowTextW(hwnd, title.as_ptr());
                }
            }
            if turned.is_some() {
                turn(hwnd, &shared);
            }
            // SAFETY: окно своё; NULL — вся клиентская область.
            unsafe { InvalidateRect(hwnd, null(), 0) };
        }
        WM_PAINT => {
            let (frame, timed) = {
                let st = shared.lock();
                (st.frame.clone(), st.paints.is_some())
            };
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: `ps` жив до EndPaint; пара вызовов внутри WM_PAINT своего окна. Без BeginPaint WM_PAINT приходил
            // бы бесконечно, поэтому при отказе окно закрывается.
            let done = unsafe {
                let dc = BeginPaint(hwnd, &mut ps);
                if dc.is_null() {
                    DestroyWindow(hwnd);
                } else {
                    paint(dc, client(hwnd), frame.as_deref());
                    EndPaint(hwnd, &ps);
                }
                !dc.is_null()
            };
            if let Some(f) = frame.filter(|_| timed && done) {
                let now = Instant::now();
                let mut st = shared.lock();
                // Та же картинка ещё раз (окно тянут, открыли из-под другого) — не в счёт.
                if f.number > st.painted {
                    st.painted = f.number;
                    if let Some(paints) = &mut st.paints {
                        paints.push((f.number, now));
                    }
                }
            }
        }
        WM_ERASEBKGND => return Some(1),
        WM_SIZE => {
            let side = |shift: u32| (lp >> shift) as u32 & 0xffff;
            let folded = wp == SIZE_MINIMIZED as usize || wp == SIZE_MAXIMIZED as usize;
            let back = if folded { normal_size(hwnd) } else { None };
            let mut st = shared.lock();
            st.size = if wp == SIZE_MINIMIZED as usize { (0, 0) } else { (side(0), side(16)) };
            st.wish.folded = folded;
            if folded {
                st.wish.back = back;
            }
        }
        WM_SIZING => {
            let (shape, _) = shape_at(hwnd, &shared, None)?;
            // SAFETY: по контракту WM_SIZING `lp` указывает на RECT, живой и доступный для записи на время сообщения.
            let rc = unsafe { (lp as *mut RECT).as_mut() }?;
            *rc = to_win(shape.drag(wp as u32, from_win(rc)));
            return Some(1);
        }
        WM_GETMINMAXINFO => {
            let (shape, monitor) = shape_at(hwnd, &shared, None)?;
            // SAFETY: по контракту WM_GETMINMAXINFO `lp` указывает на MINMAXINFO, живой и доступный для записи на
            // время сообщения.
            let info = unsafe { (lp as *mut MINMAXINFO).as_mut() }?;
            let point = |(x, y)| POINT { x, y };
            let max = shape.maximized();
            // Место — от угла монитора. Если монитор больше основного, система прибавит к размеру их разницу:
            // это поправит WM_WINDOWPOSCHANGING.
            info.ptMaxPosition = point((max.left - monitor.left, max.top - monitor.top));
            info.ptMaxSize = point(side(max.size()));
            info.ptMinTrackSize = point(side(shape.min_size()));
        }
        WM_WINDOWPOSCHANGING => {
            // SAFETY: по контракту WM_WINDOWPOSCHANGING `lp` указывает на WINDOWPOS, живой на время сообщения.
            let mut pos = unsafe { (lp as *const WINDOWPOS).as_ref() }.copied()?;
            // SAFETY: окно своё; вызовы только читают его состояние.
            let (iconic, zoomed) = unsafe { (IsIconic(hwnd) != 0, IsZoomed(hwnd) != 0) };
            if iconic || pos.flags & SWP_NOSIZE != 0 {
                return None;
            }
            let fixed = pos.flags & SWP_NOMOVE != 0;
            let now = window_rect(hwnd);
            let (x, y) = if fixed { (now.left, now.top) } else { (pos.x, pos.y) };
            let asked = Rect::new(x, y, (pos.cx.max(0) as u32, pos.cy.max(0) as u32));
            let (shape, _) = shape_at(hwnd, &shared, Some(asked))?;
            let to = if zoomed {
                pos.flags &= !SWP_NOMOVE;
                shape.maximized()
            } else {
                shared.lock().wish.settle(&shape, asked, now.size())
            };
            // При SWP_NOMOVE система на x и y не смотрит: левый верхний угол остаётся.
            (pos.x, pos.y, (pos.cx, pos.cy)) = (to.left, to.top, side(to.size()));
            // SAFETY: тот же WINDOWPOS (не NULL — проверено выше), менять его в этом сообщении разрешено.
            unsafe { (lp as *mut WINDOWPOS).write(pos) };
        }
        WM_GETDPISCALEDSIZE => {
            let (client, aspect) = {
                let st = shared.lock();
                (st.size, st.aspect)
            };
            // SAFETY: окно своё; вызов только читает его состояние.
            if client.0 == 0 || client.1 == 0 || unsafe { IsZoomed(hwnd) } != 0 {
                return None;
            }
            let (to, from) = (wp as u32, window_dpi(hwnd));
            let (shape, _) = shape(aspect, to, nearest(hwnd, None)).ok()?;
            // SAFETY: по контракту WM_GETDPISCALEDSIZE `lp` указывает на SIZE, живой и доступный для записи на время
            // сообщения.
            let size = unsafe { (lp as *mut SIZE).as_mut() }?;
            (size.cx, size.cy) = side(shape.rescale(client, to, from));
            return Some(1);
        }
        WM_DPICHANGED => {
            {
                let mut st = shared.lock();
                let (to, from) = (wp as u32 & 0xffff, st.dpi);
                st.wish.rescale(to, from);
                st.dpi = to;
            }
            // SAFETY: по контракту WM_DPICHANGED `lp` указывает на RECT, живой на время сообщения; NULL отсеян.
            let Some(rc) = (unsafe { (lp as *const RECT).as_ref() }) else {
                return Some(0);
            };
            place(hwnd, &shared, from_win(rc));
        }
        WM_DESTROY => {
            let mut st = shared.lock();
            (st.closed, st.size, st.frame) = (true, (0, 0), None);
            // SAFETY: без указателей; завершает цикл сообщений этого потока.
            unsafe { PostQuitMessage(0) };
        }
        _ => return None,
    }
    Some(0)
}

/// Окно принимает новые `State::aspect`. Свёрнутое — при восстановлении, в WM_WINDOWPOSCHANGING.
fn turn(hwnd: HWND, shared: &Shared) {
    // SAFETY: окно своё; вызовы только читают его состояние.
    let (iconic, zoomed) = unsafe { (IsIconic(hwnd) != 0, IsZoomed(hwnd) != 0) };
    let (now, normal) = (window_rect(hwnd), normal_size(hwnd));
    let wish = {
        let mut st = shared.lock();
        // У прилипшего окна размер для возврата — не нынешний.
        st.wish.back = normal.filter(|&size| iconic || zoomed || size != now.size());
        st.wish.client
    };
    if iconic {
        return;
    }
    if let Some((shape, _)) = shape_at(hwnd, shared, None) {
        place(hwnd, shared, if zoomed { shape.maximized() } else { shape.wished(wish, now) });
    }
}

/// Своё изменение места: желаемую ширину не меняет. Вызывать без замка состояния: внутри приходят
/// WM_WINDOWPOSCHANGING и WM_SIZE.
fn place(hwnd: HWND, shared: &Shared, to: Rect) {
    let (w, h) = side(to.size());
    shared.lock().wish.own = Some(to);
    // SAFETY: окно своё, вызов из его потока.
    unsafe { SetWindowPos(hwnd, null_mut(), to.left, to.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
    shared.lock().wish.own = None;
}

/// Размер обычного окна, к которому система вернёт свёрнутое, развёрнутое или прилипшее.
fn normal_size(hwnd: HWND) -> Option<(u32, u32)> {
    let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    // SAFETY: окно своё, `placement` — живая локальная переменная с заполненной длиной.
    let known = unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0;
    known.then(|| from_win(&placement.rcNormalPosition).size())
}

/// Правила размера для окна на его мониторе или на том, куда оно встаёт (`at`), и прямоугольник этого монитора.
fn shape_at(hwnd: HWND, shared: &Shared, at: Option<Rect>) -> Option<(Shape, Rect)> {
    let aspect = shared.lock().aspect;
    shape(aspect, window_dpi(hwnd), nearest(hwnd, at)).ok()
}

fn shape(aspect: (u32, u32), dpi: u32, monitor: HMONITOR) -> Result<(Shape, Rect), String> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` — живая локальная переменная, `cbSize` заполнен; негодный монитор — отказ вызова.
    check("GetMonitorInfoW", unsafe { GetMonitorInfoW(monitor, &mut info) } != 0)?;
    let mut rc = RECT::default();
    // SAFETY: `rc` — живая локальная переменная.
    check("AdjustWindowRectExForDpi", unsafe {
        AdjustWindowRectExForDpi(&mut rc, WS_OVERLAPPEDWINDOW, 0, 0, dpi) != 0
    })?;
    // SAFETY: без указателей; неизвестная величина — 0.
    let metric = |index| unsafe { GetSystemMetricsForDpi(index, dpi) }.max(0) as u32;
    let min = (metric(SM_CXMINTRACK), metric(SM_CYMINTRACK));
    let max = (metric(SM_CXMAXTRACK), metric(SM_CYMAXTRACK));
    let shape = Shape::new(aspect, from_win(&rc).size(), from_win(&info.rcWork), min, max);
    Ok((shape, from_win(&info.rcMonitor)))
}

fn nearest(hwnd: HWND, at: Option<Rect>) -> HMONITOR {
    // SAFETY: прямоугольник жив на время вызова, окно своё; DEFAULTTONEAREST не даёт NULL.
    unsafe {
        match at {
            Some(at) => MonitorFromRect(&to_win(at), MONITOR_DEFAULTTONEAREST),
            None => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        }
    }
}

fn window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: окно своё; 0 — отказ.
    match unsafe { GetDpiForWindow(hwnd) } {
        0 => 96,
        dpi => dpi,
    }
}

fn window_rect(hwnd: HWND) -> Rect {
    let mut rc = RECT::default();
    // SAFETY: `rc` — живая локальная переменная; при отказе остаётся нулевой.
    unsafe { GetWindowRect(hwnd, &mut rc) };
    from_win(&rc)
}

/// Картинка на всю клиентскую область. До первой картинки — чёрный фон, иначе в окне был бы мусор.
fn paint(dc: HDC, client: (u32, u32), frame: Option<&Frame>) {
    let (w, h) = side(client);
    let Some(f) = frame else {
        // SAFETY: `dc` действителен до EndPaint; стандартную кисть освобождать не нужно.
        unsafe { FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, GetStockObject(BLACK_BRUSH)) };
        return;
    };
    let (fw, fh) = (f.width as i32, f.height as i32);
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: fw,
        biHeight: -fh, // минус — строки сверху вниз
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    // SAFETY: `dc` действителен до EndPaint; `bgra` — ровно fw*fh*4 байт (проверено в `present`), кадр держит Arc.
    // Ноль строк — не обязательно отказ (окно целиком закрыто), следующий WM_PAINT нарисует заново.
    unsafe {
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        StretchDIBits(dc, 0, 0, w, h, 0, 0, fw, fh, f.bgra.as_ptr().cast(), &info, DIB_RGB_COLORS, SRCCOPY);
    }
}

fn client(hwnd: HWND) -> (u32, u32) {
    let mut rc = RECT::default();
    // SAFETY: `rc` — живая локальная переменная; при отказе остаётся нулевой.
    unsafe { GetClientRect(hwnd, &mut rc) };
    from_win(&rc).size()
}

fn from_win(rc: &RECT) -> Rect {
    Rect { left: rc.left, top: rc.top, right: rc.right, bottom: rc.bottom }
}

fn to_win(rc: Rect) -> RECT {
    RECT { left: rc.left, top: rc.top, right: rc.right, bottom: rc.bottom }
}

fn side((w, h): (u32, u32)) -> (i32, i32) {
    let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    (side(w), side(h))
}

fn check(what: &str, ok: bool) -> Result<(), String> {
    if ok { Ok(()) } else { Err(format!("{what}: {}", Error::last_os_error())) }
}
