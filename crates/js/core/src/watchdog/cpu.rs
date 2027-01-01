//! Процессорное время потока, которое читает другой поток.

/// Часы процессорного времени потока, создавшего их. Показания имеют смысл, пока поток жив:
/// номер завершённого потока система отдаёт новому.
pub(super) struct Clock(Option<sys::Clock>);

impl Clock {
    /// Часы текущего потока.
    pub(super) fn current() -> Self {
        Self(sys::Clock::current())
    }

    /// Часы без замера.
    #[cfg(test)]
    pub(super) fn absent() -> Self {
        Self(None)
    }

    /// Наносекунды процессорного времени потока (пользовательское и системное); `None` —
    /// замера нет: система не поддержана или отказала.
    pub(super) fn read(&self) -> Option<u64> {
        self.0.as_ref()?.read()
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::{c_int, c_long, c_ulong};

    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: c_long,
    }

    // SAFETY: сигнатуры из <pthread.h> и <time.h> 64-битных систем; libc — зависимость `std`.
    unsafe extern "C" {
        fn pthread_self() -> c_ulong;
        fn pthread_getcpuclockid(thread: c_ulong, clock: *mut c_int) -> c_int;
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }

    /// Номер часов: вычислен из номера потока, ресурса не держит.
    pub(super) struct Clock(c_int);

    impl Clock {
        pub(super) fn current() -> Option<Self> {
            let mut clock = 0;
            // SAFETY: поток текущий, указатель — на живую локальную переменную.
            (unsafe { pthread_getcpuclockid(pthread_self(), &mut clock) } == 0).then_some(Self(clock))
        }

        pub(super) fn read(&self) -> Option<u64> {
            let mut time = Timespec { sec: 0, nsec: 0 };
            // SAFETY: указатель — на живую локальную переменную; часов завершённого потока
            // нет — ошибка, а не обращение к его памяти.
            if unsafe { clock_gettime(self.0, &mut time) } != 0 {
                return None;
            }
            let (sec, nsec) = (u64::try_from(time.sec).ok()?, u64::try_from(time.nsec).ok()?);
            sec.checked_mul(1_000_000_000)?.checked_add(nsec)
        }
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use std::ffi::{c_int, c_uint, c_void};

    /// `thread_basic_info` из <mach/thread_info.h>.
    #[repr(C)]
    #[derive(Default)]
    struct BasicInfo {
        user_sec: c_int,
        user_usec: c_int,
        system_sec: c_int,
        system_usec: c_int,
        cpu_usage: c_int,
        policy: c_int,
        run_state: c_int,
        flags: c_int,
        suspend_count: c_int,
        sleep_time: c_int,
    }

    const THREAD_BASIC_INFO: c_int = 3;
    /// Размер [`BasicInfo`] в `natural_t`.
    const BASIC_INFO_COUNT: c_uint = (size_of::<BasicInfo>() / size_of::<c_uint>()) as c_uint;

    // SAFETY: сигнатуры из <pthread.h> и <mach/thread_act.h>; libSystem — зависимость `std`.
    unsafe extern "C" {
        fn pthread_self() -> *mut c_void;
        fn pthread_mach_thread_np(thread: *mut c_void) -> c_uint;
        fn thread_info(thread: c_uint, flavor: c_int, info: *mut BasicInfo, count: *mut c_uint) -> c_int;
    }

    /// Порт потока; ссылкой владеет сам поток.
    pub(super) struct Clock(c_uint);

    impl Clock {
        pub(super) fn current() -> Option<Self> {
            // SAFETY: поток текущий.
            let port = unsafe { pthread_mach_thread_np(pthread_self()) };
            (port != 0).then_some(Self(port))
        }

        pub(super) fn read(&self) -> Option<u64> {
            let mut info = BasicInfo::default();
            let mut count = BASIC_INFO_COUNT;
            // SAFETY: `info` и `count` — живые локальные переменные, размер передан.
            if unsafe { thread_info(self.0, THREAD_BASIC_INFO, &mut info, &mut count) } != 0 {
                return None;
            }
            let sec = u64::try_from(info.user_sec).ok()? + u64::try_from(info.system_sec).ok()?;
            let usec = u64::try_from(info.user_usec).ok()? + u64::try_from(info.system_usec).ok()?;
            Some(sec * 1_000_000_000 + usec * 1_000)
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        /// Шаги по 100 нс.
        fn steps(&self) -> u64 {
            u64::from(self.high) << 32 | u64::from(self.low)
        }
    }

    const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;

    // SAFETY: сигнатуры из processthreadsapi.h и handleapi.h; kernel32 есть в каждом процессе.
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetCurrentThread() -> *mut c_void;
        fn DuplicateHandle(
            source_process: *mut c_void,
            source: *mut c_void,
            target_process: *mut c_void,
            target: *mut *mut c_void,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
        fn GetThreadTimes(
            thread: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    /// Свой описатель потока: псевдоописатель `GetCurrentThread` значит читающий поток.
    pub(super) struct Clock(OwnedHandle);

    impl Clock {
        pub(super) fn current() -> Option<Self> {
            let mut handle = std::ptr::null_mut();
            // SAFETY: псевдоописатели действуют всегда, `handle` — живая локальная переменная.
            let ok = unsafe {
                let process = GetCurrentProcess();
                DuplicateHandle(process, GetCurrentThread(), process, &mut handle, THREAD_QUERY_LIMITED_INFORMATION, 0, 0)
            };
            // SAFETY: при успехе описатель новый и принадлежит только этому значению.
            (ok != 0).then(|| Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
        }

        pub(super) fn read(&self) -> Option<u64> {
            let [mut creation, mut exit, mut kernel, mut user] = [const { FileTime { low: 0, high: 0 } }; 4];
            // SAFETY: описатель открыт до уничтожения `self`, указатели — на живые переменные.
            let ok = unsafe { GetThreadTimes(self.0.as_raw_handle(), &mut creation, &mut exit, &mut kernel, &mut user) };
            (ok != 0).then(|| (kernel.steps() + user.steps()).saturating_mul(100))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod sys {
    /// Замера нет.
    pub(super) enum Clock {}

    impl Clock {
        pub(super) fn current() -> Option<Self> {
            None
        }

        pub(super) fn read(&self) -> Option<u64> {
            match *self {}
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::Clock;
    use std::thread;
    use std::time::{Duration, Instant};

    /// Часы идут, пока их поток занят, и стоят, пока он ждёт, кто бы их ни читал.
    #[test]
    fn counts_the_work_of_its_own_thread() {
        let clock = Clock::current();
        let read = || clock.read().expect("the system measures threads");
        let (start, t) = (read(), Instant::now());
        // Больше шага часов Windows (15,6 мс).
        while read() - start < 40_000_000 {
            assert!(t.elapsed() < Duration::from_secs(60), "the clock stands still");
            std::hint::spin_loop();
        }
        let (before, after, reader) = thread::scope(|s| {
            s.spawn(|| {
                let own = Clock::current();
                let before = read();
                while own.read().unwrap() < 100_000_000 {
                    std::hint::spin_loop();
                }
                (before, read(), own.read().unwrap())
            })
            .join()
            .unwrap()
        });
        assert!(before - start >= 40_000_000);
        // Запас — на вход в ожидание и выход из него.
        assert!(after - before < 50_000_000 && reader >= 100_000_000, "{before} {after} {reader}");
    }
}
