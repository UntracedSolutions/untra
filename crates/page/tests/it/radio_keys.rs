#![forbid(unsafe_code)]
//! Радиокнопки с клавиатуры: стрелки по группе (Blink `RadioInputType::HandleKeydownEvent`) и место
//! группы в порядке Tab (`IsKeyboardFocusableSlow`). [`STEPS`] — запись Chrome 157.0.8103.78 (8 заходов
//! одинаковы): шаг, затем журнал событий, элемент в фокусе и отмеченные.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{KeyAction, KeyInput, LoadOptions, Page, RunLimits, RunOutcome};

const PAGE: &str = r#"<!DOCTYPE html><body>
<input id=s0>
<form id=f><input type=radio name=g id=a><input type=radio name=g id=b disabled><input type=radio name=g id=c><input type=radio name=g id=h style='display:none'><input type=radio name=g id=d></form>
<input id=s1>
<div dir=rtl><input type=radio name=r id=r1><input type=radio name=r id=r2><input type=radio name=r id=r3></div>
<input id=s2>
<input type=radio id=n1><input type=radio id=n2>
<input id=s3>
<input type=radio name=u id=u1><input id=mid><input type=radio name=u id=u2><input type=radio name=u id=u3>
<input id=s4>
<input type=radio name=k id=k1 checked disabled><input type=radio name=k id=k2><input type=radio name=k id=k3>
<input id=s5>
<form id=f2><input type=radio name=o id=o1><input type=radio name=o id=o2></form><input type=radio name=o id=o3 form=f2><input type=radio name=o id=o4>
<input id=s6>
<input type=radio name=z id=z1>
<input id=s7>
<script>var log = [];
for (const t of ['keydown', 'keypress', 'keyup', 'focus', 'blur', 'click', 'input', 'change'])
addEventListener(t, e => log.push((e.target.id || '?') + ':' + t + (e.isTrusted ? '' : '!') + (t == 'click' ? ',' + e.detail + ',' + e.shiftKey : '')), true);
function shown() { const on = [...document.querySelectorAll(':checked')].map(e => e.id).join(',');
return log.splice(0).join(' ') + ' | ' + (document.activeElement.id || '-') + ' | ' + on; }</script>"#;

const STEPS: &str = r#"js a.focus() => a:focus | a | k1
ArrowDown => a:keydown a:blur c:focus c:click,0,false c:input c:change c:keyup | c | c,k1
ArrowDown => c:keydown c:blur d:focus d:click,0,false d:input d:change d:keyup | d | d,k1
ArrowDown => d:keydown d:blur a:focus a:click,0,false a:input a:change a:keyup | a | a,k1
ArrowUp => a:keydown a:blur d:focus d:click,0,false d:input d:change d:keyup | d | d,k1
ArrowLeft => d:keydown d:blur c:focus c:click,0,false c:input c:change c:keyup | c | c,k1
ArrowRight => c:keydown c:blur d:focus d:click,0,false d:input d:change d:keyup | d | d,k1
Ctrl+ArrowDown => d:keydown d:keyup | d | d,k1
Alt+ArrowDown => d:keydown d:keyup | d | d,k1
Meta+ArrowDown => d:keydown d:keyup | d | d,k1
Shift+ArrowDown => d:keydown d:blur a:focus a:click,0,true a:input a:change a:keyup | a | a,k1
js addEventListener('keydown', e => e.preventDefault(), {once: true}) =>  | a | a,k1
ArrowDown => a:keydown a:keyup | a | a,k1
js c.addEventListener('click', e => e.preventDefault(), {once: true}); a.focus(); a.click() => a:click!,0,false | a | a,k1
ArrowDown => a:keydown a:blur c:focus c:click,0,false c:keyup | c | a,k1
js r2.focus() => c:blur r2:focus | r2 | a,k1
ArrowLeft => r2:keydown r2:blur r3:focus r3:click,0,false r3:input r3:change r3:keyup | r3 | a,r3,k1
ArrowRight => r3:keydown r3:blur r2:focus r2:click,0,false r2:input r2:change r2:keyup | r2 | a,r2,k1
ArrowDown => r2:keydown r2:blur r3:focus r3:click,0,false r3:input r3:change r3:keyup | r3 | a,r3,k1
ArrowDown => r3:keydown r3:blur r1:focus r1:click,0,false r1:input r1:change r1:keyup | r1 | a,r1,k1
js n1.focus() => r1:blur n1:focus | n1 | a,r1,k1
ArrowDown => n1:keydown n1:blur n2:focus n2:click,0,false n2:input n2:change n2:keyup | n2 | a,r1,n2,k1
ArrowUp => n2:keydown n2:blur n1:focus n1:click,0,false n1:input n1:change n1:keyup | n1 | a,r1,n1,n2,k1
js s3.focus() => n1:blur s3:focus | s3 | a,r1,n1,n2,k1
Tab => s3:keydown s3:blur u1:focus u1:keyup | u1 | a,r1,n1,n2,k1
Tab => u1:keydown u1:blur mid:focus mid:keyup | mid | a,r1,n1,n2,k1
Tab => mid:keydown mid:blur s4:focus s4:keyup | s4 | a,r1,n1,n2,k1
Tab => s4:keydown s4:blur k2:focus k2:keyup | k2 | a,r1,n1,n2,k1
Shift+Tab => k2:keydown k2:blur s4:focus s4:keyup | s4 | a,r1,n1,n2,k1
Shift+Tab => s4:keydown s4:blur mid:focus mid:keyup | mid | a,r1,n1,n2,k1
Shift+Tab => mid:keydown mid:blur u1:focus u1:keyup | u1 | a,r1,n1,n2,k1
js u2.focus(); s3.focus() => u1:blur u2:focus u2:blur s3:focus | s3 | a,r1,n1,n2,k1
Tab => s3:keydown s3:blur mid:focus mid:keyup | mid | a,r1,n1,n2,k1
Tab => mid:keydown mid:blur u2:focus u2:keyup | u2 | a,r1,n1,n2,k1
Tab => u2:keydown u2:blur s4:focus s4:keyup | s4 | a,r1,n1,n2,k1
js u2.checked = true; u2.checked = false; s3.focus() => s4:blur s3:focus | s3 | a,r1,n1,n2,k1
Tab => s3:keydown s3:blur u1:focus u1:keyup | u1 | a,r1,n1,n2,k1
js const x = u3; x.focus(); x.remove(); s4.before(x); s3.focus() => u1:blur u3:focus u3:blur s3:focus | s3 | a,r1,n1,n2,k1
Tab => s3:keydown s3:blur u1:focus u1:keyup | u1 | a,r1,n1,n2,k1
js u3.focus(); u3.name = 'x'; u3.name = 'u'; s3.focus() => u1:blur u3:focus u3:blur s3:focus | s3 | a,r1,n1,n2,k1
Tab => s3:keydown s3:blur u1:focus u1:keyup | u1 | a,r1,n1,n2,k1
js u1.focus(); u2.checked = true; u2.checked = false; s4.focus() => u1:blur s4:focus | s4 | a,r1,n1,n2,k1
Shift+Tab => s4:keydown s4:blur u3:focus u3:keyup | u3 | a,r1,n1,n2,k1
js s4.focus() => u3:blur s4:focus | s4 | a,r1,n1,n2,k1
Tab => s4:keydown s4:blur k2:focus k2:keyup | k2 | a,r1,n1,n2,k1
Tab => k2:keydown k2:blur s5:focus s5:keyup | s5 | a,r1,n1,n2,k1
js o2.focus() => s5:blur o2:focus | o2 | a,r1,n1,n2,k1
ArrowDown => o2:keydown o2:blur o3:focus o3:click,0,false o3:input o3:change o3:keyup | o3 | a,r1,n1,n2,k1,o3
ArrowDown => o3:keydown o3:blur o1:focus o1:click,0,false o1:input o1:change o1:keyup | o1 | a,r1,n1,n2,k1,o1
ArrowUp => o1:keydown o1:blur o3:focus o3:click,0,false o3:input o3:change o3:keyup | o3 | a,r1,n1,n2,k1,o3
js s5.focus() => o3:blur s5:focus | s5 | a,r1,n1,n2,k1,o3
Tab => s5:keydown s5:blur o3:focus o3:keyup | o3 | a,r1,n1,n2,k1,o3
Tab => o3:keydown o3:blur o4:focus o4:keyup | o4 | a,r1,n1,n2,k1,o3
Tab => o4:keydown o4:blur s6:focus s6:keyup | s6 | a,r1,n1,n2,k1,o3
js z1.focus() => s6:blur z1:focus | z1 | a,r1,n1,n2,k1,o3
ArrowDown => z1:keydown z1:keyup | z1 | a,r1,n1,n2,k1,o3
js a.focus(); a.addEventListener('blur', () => s7.focus(), {once: true}) => z1:blur a:focus | a | a,r1,n1,n2,k1,o3
ArrowDown => a:keydown a:blur s7:focus c:click,0,false c:input c:change s7:keyup | s7 | c,r1,n1,n2,k1,o3
js o1.checked = o2.checked = o3.checked = false; o2.focus(); const x = f2; x.remove(); s5.after(x); s5.focus() => s7:blur o2:focus o2:blur s5:focus | s5 | c,r1,n1,n2,k1
Tab => s5:keydown s5:blur o2:focus o2:keyup | o2 | c,r1,n1,n2,k1
js c.checked = true; c.focus(); f.reset(); s0.focus() => o2:blur c:focus c:blur s0:focus | s0 | r1,n1,n2,k1
Tab => s0:keydown s0:blur a:focus a:keyup | a | r1,n1,n2,k1
js d.setAttribute('checked', ''); d.focus(); d.removeAttribute('checked'); s0.focus() => a:blur d:focus d:blur s0:focus | s0 | r1,n1,n2,k1
Tab => s0:keydown s0:blur a:focus a:keyup | a | r1,n1,n2,k1
js c.checked = true; d.focus(); c.tabIndex = -1; c.checked = true; s0.focus() => a:blur d:focus d:blur s0:focus | s0 | c,r1,n1,n2,k1
Tab => s0:keydown s0:blur d:focus d:keyup | d | c,r1,n1,n2,k1
js c.tabIndex = 0; f.reset(); s0.focus() => d:blur s0:focus | s0 | r1,n1,n2,k1
Tab => s0:keydown s0:blur d:focus d:keyup | d | r1,n1,n2,k1
js n1.checked = false; s2.focus() => d:blur s2:focus | s2 | r1,n2,k1
Tab => s2:keydown s2:blur n1:focus n1:keyup | n1 | r1,n2,k1
Tab => n1:keydown n1:blur n2:focus n2:keyup | n2 | r1,n2,k1
js u2.checked = true; u2.focus(); u2.checked = false; s3.focus() => n2:blur u2:focus u2:blur s3:focus | s3 | r1,n2,k1
Tab => s3:keydown s3:blur u1:focus u1:keyup | u1 | r1,n2,k1"#;

fn press(p: &mut Page, chord: &str) {
    let mut parts: Vec<&str> = chord.split('+').collect();
    let key = parts.pop().expect("клавиша");
    let modifiers = parts.iter().map(|m| match *m {
        "Alt" => untra_dom::MOD_ALT,
        "Ctrl" => untra_dom::MOD_CTRL,
        "Meta" => untra_dom::MOD_META,
        "Shift" => untra_dom::MOD_SHIFT,
        m => panic!("модификатор {m}"),
    });
    let modifiers = modifiers.sum();
    let key_code = match key {
        "Tab" => 9,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        k => panic!("клавиша {k}"),
    };
    for action in [KeyAction::RawKeyDown, KeyAction::KeyUp] {
        p.dispatch_key(&KeyInput {
            action,
            key: key.into(),
            code: key.into(),
            key_code,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers,
            commands: Vec::new(),
        });
    }
}

#[test]
fn keys_match_chrome() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let mut got = Vec::new();
    for line in STEPS.lines() {
        // Последняя « => »: в самом шаге бывает стрелочная функция.
        let (step, _) = line.rsplit_once(" => ").expect("шаг и ожидание");
        match step.strip_prefix("js ") {
            Some(src) => {
                p.evaluate(&format!("{{{src}}}")).unwrap_or_else(|e| panic!("{step}: {e}"));
            }
            None => press(&mut p, step),
        }
        let shown = p.evaluate("shown()").unwrap_or_else(|e| panic!("{step}: {e}"));
        got.push(format!("{step} => {shown}"));
    }
    let diff: Vec<String> = STEPS
        .lines()
        .zip(&got)
        .filter(|(want, got)| want != got)
        .map(|(want, got)| format!("надо  {want}\nвышло {got}"))
        .collect();
    assert!(diff.is_empty(), "{}", diff.join("\n"));
}
