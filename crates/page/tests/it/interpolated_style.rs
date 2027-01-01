#![forbid(unsafe_code)]
//! `getComputedStyle` посреди анимации `transform` и `filter`: CSS Animations на паузе с
//! отрицательной задержкой и `Element.animate`. Пары — списки одного вида, разных видов, `none`,
//! `matrix3d()`, вырожденная матрица, огромные числа. Ожидания сняты с Chrome for Testing
//! 157.0.8103.78 (linux64); `matrix(1e-200…)` и `translateX(1e30px)` расходятся и без анимации, их здесь нет;
//! после ` / ` стояло бы значение `animate()`, если бы оно отличалось.

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

const HTML: &str = "<!doctype html><meta charset=utf-8><style id=s></style><div id=e></div>";

const SCRIPT: &str = r#"(() => {
const R = [
['translateX(10px) rotate(0deg)','translateX(110px) rotate(90deg)'],
['translateZ(-100px)','rotateX(66deg) rotateY(222deg) rotateZ(-33deg)'],
['translateX(10px) scale(2)','translateX(50px) rotate(90deg)'],
['none','translateX(50%) scale(3)'],
['rotateX(40deg) scale(2)','none'],
['none','matrix3d(1, 0.5, 0, 0.001, 0, 2, 0.3, 0, 0.2, 0, 3, 0.002, 10, 20, 30, 1.5)'],
['scale(0)','rotate(90deg)'],
['matrix(1e200, 0, 0, 1e200, 0, 0)','rotate(90deg)'],
['matrix(1e200, 1, 1, 1e200, 0, 0)','rotate(90deg)'],
['matrix3d(1e200,1,0,0,0,1e200,0,0,0,0,1e200,0,0,0,0,1)','rotate(90deg)'],
['scale(1e30)','rotate(90deg)'],
['matrix(1e200, 0, 0, 1e200, 0, 0)','matrix(1, 0, 0, 1, 0, 0)'],
['matrix(1e200, 1, 1, 1e200, 0, 0)','matrix(1, 0, 0, 1, 0, 0)'],
['matrix(1e30, 1e30, 0, 1e30, 0, 0)','matrix(1, 0, 0, 1, 0, 0)'],
['matrix3d(1e200,1,0,0,0,1e200,0,0,0,0,1e200,0,0,0,0,1)','matrix3d(1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1)'],
['matrix3d(1e30,1,0,0,0,1e30,0,0,0,0,1e30,0,0,0,0,1)','matrix3d(1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1)'],
['none','matrix(1e200, 0, 0, 1e200, 0, 0)']];
const F = [['none','blur(10px)'],['contrast(1.2) brightness(0.5)','contrast(2) brightness(1)'],['blur(4px)','none'],['blur(4px)','opacity(0)']];
const e = document.getElementById('e'), s = document.getElementById('s'), out = [];
const run = (p, [a, b]) => {
  s.textContent = `#e{width:200px;height:100px}@keyframes k{from{${p}:${a}}to{${p}:${b}}}`;
  e.style.animation = 'k 1s -0.3s linear paused both';
  const css = getComputedStyle(e)[p];
  e.style.animation = '';
  const n = e.animate([{[p]: a}, {[p]: b}], {duration: 1000});
  n.pause(); n.currentTime = 300;
  const js = getComputedStyle(e)[p];
  n.cancel();
  out.push(css + (js === css ? '' : ' / ' + js));
};
R.forEach(r => run('transform', r)); F.forEach(r => run('filter', r));
return out.join('\n');
})()"#;

const EXPECTED: &str = "\
matrix(0.891007, 0.45399, -0.45399, 0.891007, 40, 0)
matrix3d(0.714514, -0.537325, 0.448054, 0, 0.337017, 0.825568, 0.452612, 0, -0.613098, -0.172396, 0.770967, 0, 0, 0, -70, 1)
matrix(1.51471, 0.771784, -0.771784, 1.51471, 22, 0)
matrix(1.6, 0, 0, 1.6, 30, 0)
matrix3d(1.7, 0, 0, 0, 0, 1.50101, 0.798102, 0, 0, -0.469472, 0.882948, 0, 0, 0, 0, 1)
matrix3d(0.914668, 0.127966, -0.00750287, 0.000281905, 0.00905081, 1.07306, 0.0514079, -1.67844e-05, 0.0350834, -0.00615701, 1.29551, 0.000243194, 2, 4, 6, 0.996281)
matrix(0, 0, 0, 0, 0, 0)
matrix(3.40282e+38, 0, 0, 3.40282e+38, 0, 0)
matrix(3.40282e+38, 1, 1, 3.40282e+38, 0, 0)
matrix3d(3.40282e+38, 1, 0, 0, 0, 3.40282e+38, 0, 0, 0, 0, 3.40282e+38, 0, 0, 0, 0, 1)
matrix(1e+30, 0, 0, 1e+30, 0, 0)
matrix(2.38198e+38, 0, 0, 2.38198e+38, 0, 0)
matrix(2.38198e+38, 0.7, 0.28, 2.38198e+38, 0, 0)
matrix(8.44071e+29, 5.17247e+29, 3.68011e+28, 6.03072e+29, 0, 0)
matrix3d(3.40282e+38, 1, 0, 0, 0, 3.40282e+38, 0, 0, 0, 0, 3.40282e+38, 0, 0, 0, 0, 1)
matrix3d(1e+30, 1, 0, 0, 0, 1e+30, 0, 0, 0, 0, 1e+30, 0, 0, 0, 0, 1)
matrix(1.02085e+38, 0, 0, 1.02085e+38, 0, 0)
blur(3px)
contrast(1.44) brightness(0.65)
blur(2.8px)
blur(4px)";

#[test]
fn computed_style_inside_animation() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(std::sync::Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    assert_eq!(p.evaluate(SCRIPT).expect("сценарий"), EXPECTED);
}
