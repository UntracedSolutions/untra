//! Сопоставление `getElementsByTagName`/`getElementsByClassName` без сборки строк
//! (`collections.rs`): регистр HTML и не-HTML, префиксы, токены `class` (DOM §4.2.6).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

#[test]
fn tag_and_class_matching() {
    let mut p = Page::load_with(
        b"<!DOCTYPE html><div class='a\tb'></div><DIV class=' b  c '></DIV><svg><foreignObject/></svg>",
        LoadOptions::DEFAULT,
    )
    .expect("загрузка");
    let got = p
        .evaluate(
            "const x = document.createElementNS('urn:x', 'p:Q'); document.body.appendChild(x);
             const t = n => document.getElementsByTagName(n).length, c = n => document.getElementsByClassName(n).length;
             [t('div'), t('DIV'), t('foreignObject'), t('foreignobject'), t('p:Q'), t('p:q'), t('Q'), t('p:'),
              c('b'), c('a b'), c('b c'), c('c a'), c(''), c('B')].join()",
        )
        .expect("сценарий");
    assert_eq!(got, "2,2,1,0,1,0,0,0,2,1,1,0,0,0");
}
