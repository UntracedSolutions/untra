use crate::bounds::{KEY_HOLD_FAST_MS, KEY_HOLD_MS, KEY_INTERVAL_FAST_MS, KEY_INTERVAL_MS};
use crate::keymap::{KeyStroke, left_hand, neighbors, stroke_for};
use crate::persona::{Mode, Persona, Platform};
use crate::rng::Rng;
use crate::schedule::{MOD_CTRL, RawEvent, RawKind, Schedule};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TypingOptions {
    pub mode: Mode,
    /// Опечатки с исправлением — только по явной просьбе; итоговый текст не меняется.
    pub typos: bool,
}

struct Item {
    stroke: KeyStroke,
    /// Дополнительная пауза перед нажатием (осознание ошибки), мс.
    extra_ms: f64,
    /// Интервал задан явно (стирание), множитель к медиане.
    erasing: bool,
}

fn expand(persona: &Persona, rng: &mut Rng, text: &str, opts: TypingOptions) -> Vec<Item> {
    let chars: Vec<char> = text.chars().collect();
    let mut items = Vec::new();
    let item = |c: char| Item {
        stroke: stroke_for(c),
        extra_ms: 0.0,
        erasing: false,
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let nb = neighbors(c.to_ascii_lowercase());
        if opts.typos && opts.mode == Mode::Human && !nb.is_empty() && rng.chance(persona.typo_rate)
        {
            let mut w = nb[rng.below(nb.len())];
            if c.is_ascii_uppercase() {
                w = w.to_ascii_uppercase();
            }
            items.push(item(w));
            // Ошибка замечена сразу или через 1–2 знака.
            let extra = if rng.chance(0.5) { 0 } else { 1 + rng.below(2) };
            let extra = extra.min(chars.len() - i - 1);
            for &d in &chars[i + 1..=i + extra] {
                items.push(item(d));
            }
            for n in 0..=(extra) {
                items.push(Item {
                    stroke: KeyStroke {
                        key: "Backspace".into(),
                        code: "Backspace",
                        shift: false,
                    },
                    extra_ms: if n == 0 { rng.range(120.0, 320.0) } else { 0.0 },
                    erasing: true,
                });
            }
            for &d in &chars[i..=i + extra] {
                items.push(item(d));
            }
            i += extra + 1;
        } else {
            items.push(item(c));
            i += 1;
        }
    }
    items
}

fn interval_ms(
    persona: &Persona,
    rng: &mut Rng,
    prev: Option<&KeyStroke>,
    cur: &Item,
    mode: Mode,
) -> f64 {
    if mode == Mode::Fast {
        return rng.lognormal(16.0, 0.3, KEY_INTERVAL_FAST_MS.0, KEY_INTERVAL_FAST_MS.1);
    }
    let mut m = 1.0;
    if let Some(p) = prev {
        if cur.erasing {
            m = 0.9;
        } else if p.code.is_empty() || cur.stroke.code.is_empty() {
            m = 1.3;
        } else if p.code == cur.stroke.code {
            m = 1.15;
        } else if left_hand(p.code) != left_hand(cur.stroke.code) {
            m = 0.85;
        }
        if p.code == "Space" {
            m *= 1.1;
        }
    }
    if cur.stroke.shift {
        m *= 1.2;
    }
    if !cur
        .stroke
        .key
        .chars()
        .next()
        .is_some_and(char::is_alphabetic)
        || cur.stroke.key.len() > 1
    {
        m *= 1.15;
    }
    let mut v = rng.lognormal(persona.key_interval_median_ms * m, 0.28, 0.0, f64::MAX);
    if let Some(p) = prev {
        // Границы слов и предложений, редкие паузы на раздумье.
        if p.code == "Space" && rng.chance(0.25) {
            v += rng.lognormal(persona.key_interval_median_ms * 2.0, 0.5, 0.0, 1200.0);
        }
        if matches!(p.key.as_str(), "." | "!" | "?" | "Enter") && rng.chance(0.5) {
            v += rng.lognormal(persona.key_interval_median_ms * 3.0, 0.5, 0.0, 1200.0);
        }
    }
    if rng.chance(0.015) {
        v += rng.range(300.0, 900.0);
    }
    v.clamp(KEY_INTERVAL_MS.0, KEY_INTERVAL_MS.1)
}

/// Посимвольный набор. Первое событие — в момент 0 (или чуть позже, если ему предшествует
/// Shift, который всегда отдельное событие до символа и после него). Интервалы и удержания
/// зависят от пары знаков; нажатия могут перекрываться; Shift — отдельной клавишей другой руки.
pub fn plan_typing(persona: &Persona, rng: &mut Rng, text: &str, opts: TypingOptions) -> Schedule {
    let items = expand(persona, rng, text, opts);
    let mut times: Vec<(f64, f64)> = Vec::with_capacity(items.len());
    let mut t = 0.0;
    let mut prev: Option<&KeyStroke> = None;
    for it in &items {
        if prev.is_some() {
            let iv = interval_ms(persona, rng, prev, it, opts.mode) + it.extra_ms;
            t += match opts.mode {
                Mode::Human => iv.clamp(KEY_INTERVAL_MS.0, KEY_INTERVAL_MS.1),
                Mode::Fast => iv,
            };
            // Одну и ту же клавишу нельзя нажать, пока она не отпущена.
            let code = it.stroke.code;
            let same = (0..times.len())
                .rev()
                .find(|&j| !code.is_empty() && items[j].stroke.code == code);
            if let Some(j) = same {
                let up: f64 = times[j].1;
                // Пауза между отпусканием и повторным нажатием — не константа.
                let gap = match opts.mode {
                    Mode::Human => rng.lognormal(60.0, 0.4, 30.0, 150.0),
                    Mode::Fast => rng.range(8.0, 30.0),
                };
                t = t.max(up + gap);
            }
        }
        let hold = match opts.mode {
            Mode::Human => rng.lognormal(
                persona.key_hold_median_ms,
                0.25,
                KEY_HOLD_MS.0,
                KEY_HOLD_MS.1,
            ),
            Mode::Fast => rng.range(KEY_HOLD_FAST_MS.0, KEY_HOLD_FAST_MS.1),
        };
        times.push((t, t + hold));
        prev = Some(&it.stroke);
    }

    let mut out = Schedule::default();
    let mut shift_down: Option<(f64, &'static str)> = None; // (момент нажатия, код)
    let mut shift_last_up = 0.0;
    let mut shift_released_at = f64::NEG_INFINITY;
    for (n, it) in items.iter().enumerate() {
        let (down, up) = times[n];
        let s = &it.stroke;
        if s.shift && shift_down.is_none() {
            // Не раньше отпускания предыдущей клавиши (с выборкой), если для этого есть место.
            let room = |t: f64| t < down - 3.0;
            let prev_t = if n > 0 {
                let up_prev = times[n - 1].1 + rng.range(2.0, 10.0);
                if room(up_prev) {
                    up_prev - 1.0
                } else {
                    times[n - 1].0
                }
            } else {
                f64::NEG_INFINITY
            }
            .max(shift_released_at);
            let lead = match opts.mode {
                Mode::Human => rng.lognormal(45.0, 0.3, 20.0, 90.0),
                Mode::Fast => rng.range(4.0, 10.0),
            };
            let at = (down - lead).max(prev_t + 1.0).min(down - 1.0);
            let code = if left_hand(s.code) {
                "ShiftRight"
            } else {
                "ShiftLeft"
            };
            out.push(at, RawKind::key_down("Shift".into(), code.into()));
            shift_down = Some((at, code));
        }
        out.push(down, RawKind::key_down(s.key.clone(), s.code.into()));
        out.push(up, RawKind::key_up(s.key.clone(), s.code.into()));
        if s.shift {
            shift_last_up = up;
        }
        // Дольше задержки автоповтора Shift не держат: между далёкими заглавными отпускают и
        // нажимают заново (в Chrome удержание дало бы повтор `keydown`).
        let next_shift = items.get(n + 1).is_some_and(|x| x.stroke.shift)
            && shift_down.is_none_or(|(sd, _)| {
                times
                    .get(n + 1)
                    .is_none_or(|nt| nt.0 - sd <= SHIFT_HOLD_MAX_MS)
            });
        if let Some((sd, code)) = shift_down
            && !next_shift
            && s.shift
        {
            {
                let lag = rng.range(10.0, 50.0);
                let mut su = (shift_last_up + lag).max(down + 1.0).max(sd + 1.0);
                if let Some(nt) = times.get(n + 1) {
                    su = su.min(nt.0 - 1.0).max(down + 0.5);
                }
                out.push(su, RawKind::key_up("Shift".into(), code.into()));
                shift_released_at = su;
                shift_down = None;
            }
        }
    }
    out.sort();
    fix_keyup_keys(&mut out, &items);
    out.resolve_keys();
    let min = out.events.first().map_or(0.0, |e| e.t_ms);
    if min != 0.0 {
        for e in &mut out.events {
            e.t_ms -= min;
        }
    }
    out
}

/// Дольше этого (мс) Shift без повтора не держат.
const SHIFT_HOLD_MAX_MS: f64 = 300.0;

/// `key` у `keyup` определяется модификаторами в момент отпускания: если Shift уже отпущен (или
/// ещё не нажат) относительно регистра символа, берётся вариант той же клавиши без/с Shift.
fn fix_keyup_keys(out: &mut Schedule, items: &[Item]) {
    let mut shift = false;
    for e in &mut out.events {
        match &mut e.kind {
            RawKind::KeyDown { key, .. } if key == "Shift" => shift = true,
            RawKind::KeyUp { key, .. } if key == "Shift" => shift = false,
            RawKind::KeyUp { key, code, .. } if !code.is_empty() => {
                let Some(it) = items
                    .iter()
                    .find(|i| i.stroke.code == code.as_str() && i.stroke.key == *key)
                else {
                    continue;
                };
                if it.stroke.shift != shift {
                    let alt = (32u8..127)
                        .map(|b| stroke_for(char::from(b)))
                        .find(|st| st.code == code.as_str() && st.shift == shift);
                    if let Some(st) = alt {
                        *key = st.key;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Текст, который получится из событий расписания в пустом поле ввода на Windows.
pub fn typed_text(events: &[RawEvent]) -> String {
    typed_text_on(events, Platform::Windows)
}

/// То же для платформы: команды (Ctrl, Meta, Alt) текста не вводят, Ctrl+Backspace стирает слово,
/// AltGr (Ctrl+Alt)+символ на Windows вводит текст.
pub fn typed_text_on(events: &[RawEvent], platform: Platform) -> String {
    let mut s = String::new();
    for e in events {
        if let RawKind::KeyDown { key, modifiers, .. } = &e.kind {
            let command = crate::chain::is_command(*modifiers, platform);
            if key == "Backspace" {
                if modifiers & MOD_CTRL != 0 {
                    let t = s.trim_end().len();
                    s.truncate(t);
                    let cut = s.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                    s.truncate(cut);
                } else {
                    s.pop();
                }
                continue;
            }
            if command {
                continue;
            }
            match key.as_str() {
                "Enter" => s.push('\n'),
                "Tab" => s.push('\t'),
                "Shift" => {}
                k if k.chars().count() == 1 => s.push_str(k),
                _ => {}
            }
        }
    }
    s
}
