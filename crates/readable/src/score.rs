//! Шаг 3 — оценка плотности текста в духе Mozilla Readability.js `_grabArticle` без весов по
//! классам и id (ADR 127). Числа взяты по памяти о Readability.js и подобраны на фикстурах
//! крейта; с исходником не сверены (в `refs/` его нет).

use crate::facts::{Facts, NONE, Tag, is_block};

/// Наименьшая длина абзаца.
const MIN_PARAGRAPH: u64 = 25;
/// Сколько уровней предков получают оценку абзаца.
const ANCESTORS: usize = 5;
/// Сколько лучших кандидатов смотрим в поиске общего предка.
const TOP: usize = 5;
/// Доля оценки лучшего, с которой кандидат считается сравнимым.
const ALT_SHARE: f64 = 0.75;
/// Сколько сравнимых кандидатов должно лежать под общим предком.
const ALT_MIN: usize = 3;

/// Начальный вес кандидата по тегу.
fn weight(t: Tag) -> f64 {
    match t {
        Tag::Div => 5.0,
        Tag::Pre | Tag::Td | Tag::Blockquote => 3.0,
        Tag::Address | Tag::List | Tag::Item | Tag::Form => -3.0,
        Tag::H | Tag::Th => -5.0,
        _ => 0.0,
    }
}

/// Узел, в который можно подняться: не корень, не `html`/`body`, не документ.
fn climbable<I>(f: &Facts<I>, i: usize) -> bool {
    i != NONE && i != 0 && !matches!(f.tag[i], Tag::Html | Tag::Body | Tag::Doc | Tag::Text)
}

/// Корни выбора по оценке или `None`, если оценивать нечего.
pub(crate) fn pick<I: Copy + Eq + std::hash::Hash>(f: &Facts<I>) -> Option<Vec<usize>> {
    let n = f.ids.len();
    // Абзац по тегу: p pre td blockquote; div/section без блочных детей. Берётся самый
    // внутренний (нет абзаца-потомка) — текст не считается дважды.
    let usable = |i: usize| f.is_el(i) && !f.gone[i] && !f.tmpl[i];
    let mut para = vec![false; n];
    for (i, p) in para.iter_mut().enumerate() {
        *p = usable(i)
            && match f.tag[i] {
                Tag::P | Tag::Pre | Tag::Td | Tag::Blockquote => true,
                Tag::Div | Tag::Section => {
                    !f.children(i).any(|j| !f.gone[j] && is_block(f.tag[j]))
                }
                _ => false,
            };
    }
    let mut below = vec![false; n];
    for i in (1..n).rev() {
        if para[i] || below[i] {
            below[f.parent[i]] = true;
        }
    }

    // Раздача оценок предкам: родитель — s, дед — s/2, далее s/(3·уровень), уровень с нуля.
    let mut score = vec![0.0f64; n];
    let mut cand = vec![false; n];
    for i in 0..n {
        if !para[i] || below[i] || f.len[i] < MIN_PARAGRAPH {
            continue;
        }
        let s = 1.0 + f.commas[i] as f64 + (f.len[i] / 100).min(3) as f64;
        let mut a = f.parent[i];
        for level in 0..ANCESTORS {
            if a == NONE || a == 0 || matches!(f.tag[a], Tag::Html | Tag::Doc) {
                break;
            }
            if !cand[a] {
                cand[a] = true;
                score[a] = weight(f.tag[a]);
            }
            score[a] += s / match level {
                0 => 1.0,
                1 => 2.0,
                l => 3.0 * l as f64,
            };
            a = f.parent[a];
        }
    }

    // Итог — с поправкой на плотность ссылок; лучшие по убыванию, при равенстве — раньше.
    let mut top: Vec<usize> = Vec::with_capacity(TOP + 1);
    for i in 0..n {
        if !cand[i] {
            continue;
        }
        if f.len[i] > 0 {
            score[i] *= 1.0 - f.links[i] as f64 / f.len[i] as f64;
        }
        let at = top.iter().position(|&o| score[i] > score[o]).unwrap_or(top.len());
        if at < TOP {
            top.insert(at, i);
            top.truncate(TOP);
        }
    }
    let mut best = *top.first()?;
    if score[best] <= 0.0 || !climbable(f, best) {
        return None;
    }

    // Общий предок нескольких сравнимых кандидатов (лента, разбитая статья).
    let alts: Vec<usize> =
        top[1..].iter().copied().filter(|&a| score[a] >= ALT_SHARE * score[best]).collect();
    if alts.len() >= ALT_MIN {
        let mut p = f.parent[best];
        while climbable(f, p) {
            if alts.iter().filter(|&&a| f.above(p, a)).count() >= ALT_MIN {
                best = p;
                if !cand[p] {
                    cand[p] = true;
                    score[p] = weight(f.tag[p]);
                }
                break;
            }
            p = f.parent[p];
        }
    }

    // Подъём по оценке: родитель не слабее трети — идём выше, сильнее текущего — берём.
    let threshold = score[best] / 3.0;
    let mut last = score[best];
    let mut p = f.parent[best];
    while climbable(f, p) {
        if cand[p] {
            if score[p] < threshold {
                break;
            }
            if score[p] > last {
                best = p;
                break;
            }
            last = score[p];
        }
        p = f.parent[p];
    }

    // Единственный ребёнок-элемент — берём родителя.
    let mut p = f.parent[best];
    while climbable(f, p) && f.children(p).filter(|&j| f.is_el(j) && !f.gone[j]).count() == 1 {
        best = p;
        p = f.parent[p];
    }

    // Братья: сильные кандидаты и длинные абзацы без ссылок.
    let p = f.parent[best];
    if p == NONE {
        return Some(vec![best]);
    }
    let sib = (score[best] * 0.2).max(10.0);
    let roots = f
        .children(p)
        .filter(|&j| {
            j == best
                || (usable(j)
                    && ((cand[j] && score[j] >= sib)
                        || (f.tag[j] == Tag::P
                            && f.len[j] > 80
                            && (f.links[j] as f64) < 0.25 * f.len[j] as f64)))
        })
        .collect();
    Some(roots)
}
