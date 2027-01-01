//! Базовые линии строки, общей у сетки и её подсеток по строкам: рамки элементов сняты с Chrome
//! 157.0.8103.78 (Linux) до и после смены собственных размеров изображений. Первая раскладка,
//! перераскладка сохранённого дерева и раскладка с нуля отвечают одинаково.

use super::ruby::Mono;
use super::*;
use untra_layout::{ScrollState, ScrollbarHint, layout_with_hint, relayout_natural};

/// Страница — строки «номер родителя, пробел, содержимое»: `display: …` — блок с этим стилем,
/// `img <высота> <стиль>` — изображение 80 × высота (после смены — 150×60), иначе текст (шрифт —
/// квадраты Ahem). У первой строки родитель — `body`. Рамки — `x,y,ширина,высота` от угла `body`.
const PAGES: &[(&str, &[&str], [&str; 2])] = &[
    ("сдвиг группы", &[
        "0 display: grid; grid-template-columns: 150px 50px 100px; align-items: baseline",
        "0 display: grid; grid-template: subgrid / subgrid; grid-column: 1 / 3; align-items: baseline",
        "1 display: block; height: 60px",
        "1 display: block; height: 20px",
        "0 display: block; height: 90px",
    ], [
        "0,0,784,90 0,0,200,90 0,30,150,60 150,70,50,20 200,0,100,90",
        "0,0,784,90 0,0,200,90 0,30,150,60 150,70,50,20 200,0,100,90",
    ]),
    ("группа ниже соседа", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "1 img 50 display: block; width: 100%",
        "1 display: block; height: 20px",
        "0 display: block; height: 55px",
    ], [
        "0,0,784,62.5 0,0,200,62.5 0,0,100,62.5 100,42.5,100,20 200,7.5,100,55",
        "0,0,784,55 0,0,200,55 0,15,100,40 100,35,100,20 200,0,100,55",
    ]),
    ("по одному элементу", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "1 display: block; height: 20px",
        "0 display: block; height: 55px; margin-top: 7px",
    ], [
        "0,0,784,62 0,0,200,62 0,42,200,20 200,7,100,55",
        "0,0,784,62 0,0,200,62 0,42,200,20 200,7,100,55",
    ]),
    ("две подсетки", &[
        "0 display: grid; grid-template-columns: 200px 100px",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "1 display: block; height: 20px; margin-bottom: 13px",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "3 display: block; height: 70px",
    ], [
        "0,0,784,83 0,0,200,83 0,50,200,20 200,0,100,83 200,0,100,70",
        "0,0,784,83 0,0,200,83 0,50,200,20 200,0,100,83 200,0,100,70",
    ]),
    ("края и промежутки", &[
        "0 display: grid; grid-template-columns: 200px 100px; row-gap: 10px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 3; row-gap: 21px; margin: 3px 0 5px; border: 2px solid; padding: 11px 4px 6px; align-items: baseline",
        "1 display: block; height: 20px",
        "1 display: block; height: 30px; margin-top: 4px",
        "1 display: block; height: 10px",
        "0 display: block; height: 50px",
        "0 display: block; height: 15px",
        "0 display: block; height: 40px",
    ], [
        "0,0,784,173.5 0,3,200,165.5 6,30,188,20 6,75,188,30 6,150.5,188,10 200,0,100,50 200,90,100,15 200,120.5,100,40",
        "0,0,784,173.5 0,3,200,165.5 6,30,188,20 6,75,188,30 6,150.5,188,10 200,0,100,50 200,90,100,15 200,120.5,100,40",
    ]),
    ("вложенная в строках", &[
        "0 display: grid; grid-template-columns: 200px 100px; row-gap: 8px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 2; grid-template-columns: 1fr 1fr; padding-top: 6px; align-items: baseline",
        "1 display: grid; grid-template-rows: subgrid; grid-row: span 2; padding-top: 9px; row-gap: 2px; align-items: baseline",
        "2 img 50 display: block; width: 100%",
        "2 display: block; height: 12px",
        "1 display: block; height: 25px",
        "1 display: block; height: 33px",
        "0 display: block; height: 80px",
        "0 display: block; height: 45px",
    ], [
        "0,0,784,133 0,0,200,133 0,6,100,127 0,17.5,100,62.5 0,121,100,12 100,55,100,25 100,100,100,33 200,0,100,80 200,88,100,45",
        "0,0,784,133 0,0,200,133 0,6,100,127 0,40,100,40 0,121,100,12 100,55,100,25 100,100,100,33 200,0,100,80 200,88,100,45",
    ]),
    ("постоянные строки", &[
        "0 display: grid; grid-template: 80px 70px / 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 2; align-items: baseline",
        "1 display: block; height: 20px",
        "1 display: block; height: 30px",
        "0 display: block; height: 60px",
        "0 display: block; height: 10px",
    ], [
        "0,0,784,150 0,0,200,150 0,40,200,20 0,80,200,30 200,0,100,60 200,100,100,10",
        "0,0,784,150 0,0,200,150 0,40,200,20 0,80,200,30 200,0,100,60 200,100,100,10",
    ]),
    ("постоянные строки, вложенная", &[
        "0 display: grid; grid-template: 80px 70px / 200px 100px",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 2",
        "1 display: grid; grid-template-rows: subgrid; grid-row: span 2; padding-top: 5px",
        "2 display: block; height: 20px; align-self: baseline",
        "2 display: block; height: 30px",
        "0 display: block; height: 60px; align-self: baseline",
        "0 display: block; height: 10px",
    ], [
        "0,0,784,150 0,0,200,150 0,0,200,150 0,40,200,20 0,80,200,30 200,0,100,60 200,80,100,10",
        "0,0,784,150 0,0,200,150 0,0,200,150 0,40,200,20 0,80,200,30 200,0,100,60 200,80,100,10",
    ]),
    ("сосед без базовой линии", &[
        "0 display: grid; grid-template-columns: 200px 100px",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "1 display: block; height: 20px",
        "1 display: block; height: 35px",
        "0 display: block; height: 90px",
    ], [
        "0,0,784,90 0,0,200,90 0,15,100,20 100,0,100,35 200,0,100,90",
        "0,0,784,90 0,0,200,90 0,15,100,20 100,0,100,35 200,0,100,90",
    ]),
    ("элемент на две строки", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; grid-row: span 2; align-items: baseline",
        "1 display: block; height: 70px; grid-row: span 2",
        "1 display: block; height: 20px",
        "1 display: block; height: 35px",
        "0 display: block; height: 40px",
        "0 display: block; height: 60px",
    ], [
        "0,0,784,130 0,0,200,130 0,0,100,70 100,50,100,20 100,95,100,35 200,30,100,40 200,70,100,60",
        "0,0,784,130 0,0,200,130 0,0,100,70 100,50,100,20 100,95,100,35 200,30,100,40 200,70,100,60",
    ]),
    ("проценты строк", &[
        "0 display: grid; grid-template: 50% auto / 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 2; align-items: baseline",
        "1 display: block; height: 20px",
        "1 display: block; height: 30px",
        "0 display: block; height: 60px",
        "0 display: block; height: 44px",
    ], [
        "0,0,784,104 0,0,200,104 0,40,200,20 0,66,200,30 200,0,100,60 200,52,100,44",
        "0,0,784,104 0,0,200,104 0,40,200,20 0,66,200,30 200,0,100,60 200,52,100,44",
    ]),
    ("линия самой сетки", &[
        "0 display: grid; grid-template-columns: 200px 200px; align-items: baseline",
        "0 display: grid; grid-template-columns: 100px 100px; align-items: baseline",
        "1 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "2 display: block; height: 20px",
        "1 display: block; height: 50px",
        "0 display: block; height: 75px",
    ], [
        "0,0,784,75 0,25,200,50 0,25,100,50 0,55,100,20 100,25,100,50 200,0,200,75",
        "0,0,784,75 0,25,200,50 0,25,100,50 0,55,100,20 100,25,100,50 200,0,200,75",
    ]),
    ("подсетка строк в подсетке колонок", &[
        "0 display: grid; grid-template-columns: 100px 100px 100px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3; align-items: baseline",
        "1 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "2 img 50 display: block; width: 100%",
        "1 display: block; height: 80px",
        "0 display: block; height: 110px",
    ], [
        "0,0,784,110 0,30,200,80 0,30,100,80 0,47.5,100,62.5 100,30,100,80 200,0,100,110",
        "0,0,784,110 0,30,200,80 0,30,100,80 0,70,100,40 100,30,100,80 200,0,100,110",
    ]),
    ("текст", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; font-size: 10px; align-items: baseline",
        "1 display: block",
        "2 aa",
        "0 display: block; font-size: 40px",
        "4 a",
    ], [
        "0,0,784,40 0,0,200,40 0,24,200,10 200,0,100,40",
        "0,0,784,40 0,0,200,40 0,24,200,10 200,0,100,40",
    ]),
    ("поле автоматическое", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "1 display: block; height: 20px; margin-top: auto",
        "1 display: block; height: 15px",
        "0 display: block; height: 60px",
    ], [
        "0,0,784,60 0,0,200,60 0,40,100,20 100,45,100,15 200,0,100,60",
        "0,0,784,60 0,0,200,60 0,40,100,20 100,45,100,15 200,0,100,60",
    ]),
    ("сдвиг в своих колонках подсетки", &[
        "0 display: inline-grid; grid-template-columns: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "1 display: block; height: 20px",
        "2 display: block; padding-top: 50%; min-width: 40px",
        "3 aa",
        "1 display: block",
        "5 aa",
        "0 display: block; width: 100px",
        "7 aa",
    ], [
        "0,0,180,38.5 0,0,90,38.5 0,0,45,20 0,0,45,38.5 45,22.5,45,16 90,0,100,38.5",
        "0,0,180,38.5 0,0,90,38.5 0,0,45,20 0,0,45,38.5 45,22.5,45,16 90,0,100,38.5",
    ]),
    ("вложенная через колонки", &[
        "0 display: inline-grid; grid-template-columns: 50% 50%",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3",
        "1 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "2 display: block; height: 20px",
        "3 display: block; padding-top: 50%; min-width: 40px",
        "4 aa",
        "2 display: block",
        "6 aa",
        "0 display: block; width: 100px; grid-column: 2",
        "8 aa",
    ], [
        "0,0,180,54.5 0,0,180,38.5 0,0,90,38.5 0,0,45,20 0,0,45,38.5 45,22.5,45,16 90,38.5,100,16",
        "0,0,180,54.5 0,0,180,38.5 0,0,90,38.5 0,0,45,20 0,0,45,38.5 45,22.5,45,16 90,38.5,100,16",
    ]),
    ("вложенная в строках", &[
        "0 display: inline-grid; grid-template-columns: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 100%; padding-top: 3px",
        "1 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "2 display: block; height: 20px",
        "3 display: block; padding-top: 50%; min-width: 40px",
        "4 aa",
        "2 display: block",
        "6 aa",
        "0 display: block; width: 100px",
        "8 aa",
    ], [
        "0,0,180,41.5 0,0,90,41.5 0,3,90,38.5 0,3,45,20 0,3,45,38.5 45,25.5,45,16 90,0,100,41.5",
        "0,0,180,41.5 0,0,90,41.5 0,3,90,38.5 0,3,45,20 0,3,45,38.5 45,25.5,45,16 90,0,100,41.5",
    ]),
    ("процент в подсетке, лишний элемент", &[
        "0 display: inline-grid; grid-template-rows: 40px auto",
        "0 display: block; height: 100px",
        "0 display: inline-grid; grid-template-rows: subgrid; align-items: baseline; width: 200px; grid-row: span 2",
        "2 display: block; grid-area: span 2 / span 2",
        "3 aa aaa a",
        "2 display: block; height: 100%",
        "5 aa",
        "2 display: block; margin-top: 20px; height: 90px; grid-area: span 2 / span 2",
        "7 aa",
    ], [
        "0,0,200,150 0,0,200,100 0,40,200,110 0,40,200,16 0,60,68,110 0,60,200,90",
        "0,0,200,150 0,0,200,100 0,40,200,110 0,40,200,16 0,60,68,110 0,60,200,90",
    ]),
    ("процент в неявных строках подсетки", &[
        "0 display: inline-grid; grid-template-rows: 40px auto",
        "0 display: block; height: 100px",
        "0 display: inline-grid; grid-template-rows: subgrid; align-items: baseline; width: 200px; grid-row: span 2",
        "2 display: block; height: 30px; grid-area: 1 / 1 / 3 / 3",
        "2 display: block; height: 100%; grid-area: 3 / 1",
        "4 aa",
        "2 display: block; margin-top: 20px; height: 90px; grid-area: 4 / 1",
        "6 aa",
    ], [
        "0,0,200,150 0,0,200,100 0,40,200,110 0,40,200,30 0,60,116,110 0,60,116,90",
        "0,0,200,150 0,0,200,100 0,40,200,110 0,40,200,30 0,60,116,110 0,60,116,90",
    ]),
    ("процент в подсетке строк", &[
        "0 display: grid; grid-template-rows: 40px auto",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline; width: 200px; grid-row: 1 / 3",
        "1 display: block; height: 30px; grid-area: 1 / 1",
        "1 display: block; grid-area: 2 / 1; height: 100%",
        "3 aa",
        "1 display: block; margin-top: 20px; height: 90px; grid-area: 2 / 2",
        "5 aa",
    ], [
        "0,0,784,150 0,0,200,150 0,0,100,30 0,60,100,110 100,60,100,90",
        "0,0,784,150 0,0,200,150 0,0,100,30 0,60,100,110 100,60,100,90",
    ]),
    ("обычная процент", &[
        "0 display: grid; grid-template-rows: auto; align-items: baseline; width: 200px",
        "0 display: block; height: 100%",
        "1 aa",
        "0 display: block; margin-top: 20px; height: 90px; grid-column: 2; grid-row: 1",
        "3 aa",
    ], [
        "0,0,200,110 0,20,100,110 100,20,100,90",
        "0,0,200,110 0,20,100,110 100,20,100,90",
    ]),
    ("обычная процент старше", &[
        "0 display: grid; grid-template-rows: auto; align-items: baseline; width: 200px",
        "0 display: block; height: 100%; padding-top: 30px",
        "1 aa",
        "0 display: block; height: 90px; grid-column: 2; grid-row: 1",
        "3 aa",
    ], [
        "0,0,200,120 0,0,100,150 100,30,100,90",
        "0,0,200,120 0,0,100,150 100,30,100,90",
    ]),
    ("подсетка процент старше", &[
        "0 display: grid; grid-template-rows: 40px auto",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline; width: 200px; grid-row: 1 / 3",
        "1 display: block; grid-area: 2 / 1; height: 100%; padding-top: 30px",
        "2 aa",
        "1 display: block; height: 90px; grid-area: 2 / 2",
        "4 aa",
    ], [
        "0,0,784,160 0,0,200,160 0,40,100,150 100,70,100,90",
        "0,0,784,160 0,0,200,160 0,40,100,150 100,70,100,90",
    ]),
    ("сосед в родителе", &[
        "0 display: grid; grid-template-rows: auto; align-items: baseline; width: 200px",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline; grid-row: 1; grid-column: 1",
        "1 display: block; height: 100%",
        "2 aa",
        "0 display: block; margin-top: 20px; height: 90px; grid-column: 2; grid-row: 1",
        "4 aa",
    ], [
        "0,0,200,110 0,0,100,110 0,20,100,110 100,20,100,90",
        "0,0,200,110 0,0,100,110 0,20,100,110 100,20,100,90",
    ]),
    ("высота stretch ниже линии", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px 60px",
        "0 display: block; height: 20px",
        "0 display: block; height: stretch",
        "0 display: block; height: 80px; align-self: start",
    ], [
        "0,0,784,80 0,0,60,20 60,0,60,80 120,0,60,80",
        "0,0,784,80 0,0,60,20 60,0,60,80 120,0,60,80",
    ]),
    ("процент ниже линии", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px 60px",
        "0 display: block; height: 20px",
        "0 display: block; height: 100%",
        "0 display: block; height: 80px; align-self: start",
    ], [
        "0,0,784,80 0,0,60,20 60,0,60,80 120,0,60,80",
        "0,0,784,80 0,0,60,20 60,0,60,80 120,0,60,80",
    ]),
    ("один в строке", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px",
        "0 display: block; height: stretch",
        "0 display: block; height: 80px; align-self: start",
    ], [
        "0,0,784,80 0,0,60,80 60,0,60,80",
        "0,0,784,80 0,0,60,80 60,0,60,80",
    ]),
    ("один, внутренний процент", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px",
        "0 display: flex; flex-direction: column; justify-content: flex-end; height: stretch",
        "1 display: block; height: 10px",
        "0 display: block; height: 80px; align-self: start",
    ], [
        "0,0,784,80 0,0,60,80 0,70,60,10 60,0,60,80",
        "0,0,784,80 0,0,60,80 0,70,60,10 60,0,60,80",
    ]),
    ("stretch, текст выше", &[
        "0 display: inline-grid; align-items: baseline; grid-template-columns: 30% auto; grid-template-rows: 100px",
        "0 display: block; height: stretch; width: 40px",
        "1 aa",
        "0 display: block; padding-top: 30px; width: 40px",
        "3 aa",
    ], [
        "0,0,80,100 0,30,40,100 24,0,40,46",
        "0,0,80,100 0,30,40,100 24,0,40,46",
    ]),
    ("stretch без повтора", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px; grid-template-rows: 100px",
        "0 display: block; height: stretch",
        "1 aa",
        "0 display: block; padding-top: 30px",
        "3 aa",
    ], [
        "0,0,784,100 0,30,60,100 60,0,60,46",
        "0,0,784,100 0,30,60,100 60,0,60,46",
    ]),
    ("без своей линии в подсетке строк", &[
        "0 display: grid; align-items: baseline; grid-template-columns: 60px 60px 60px",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "1 display: block; height: stretch",
        "0 display: block; height: 20px",
        "0 display: block; height: 80px; align-self: start",
    ], [
        "0,0,784,80 0,0,60,80 0,-60,60,80 60,0,60,20 120,0,60,80",
        "0,0,784,80 0,0,60,80 0,-60,60,80 60,0,60,20 120,0,60,80",
    ]),
    ("область подсетки", &[
        "0 display: grid; height: 200px; grid-template-rows: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 200px 200px; align-items: baseline; padding: 10px",
        "1 display: block; height: 30px",
        "1 img 120 display: block; height: 100%",
    ], [
        "0,0,784,200 0,0,784,100 10,60,200,30 210,10,53.328125,80",
        "0,0,784,200 0,0,784,100 10,60,200,30 210,10,200,80",
    ]),
    ("область подсетки на две строки", &[
        "0 display: grid; height: 200px; grid-template-rows: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-row: span 2; grid-template-columns: 200px 200px; align-items: baseline; padding: 10px 0 25px; row-gap: 8px",
        "1 display: block; height: 30px",
        "1 img 120 display: block; height: 100%",
        "1 display: block; height: 20px",
        "1 img 50 display: block; height: 50%",
    ], [
        "0,0,784,200 0,0,784,200 0,66,200,30 200,10,57.328125,86 0,119.5,200,20 200,104,56.796875,35.5",
        "0,0,784,200 0,0,784,200 0,66,200,30 200,10,215,86 0,119.5,200,20 200,104,88.75,35.5",
    ]),
    ("область вложенной подсетки", &[
        "0 display: grid; height: 200px; grid-template-rows: 120px 80px; grid-template-columns: 300px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; padding-top: 10px; align-items: baseline",
        "1 display: grid; grid-template-rows: subgrid; grid-template-columns: 100px 100px; padding: 5px 0 15px; align-items: baseline",
        "2 display: block; height: 30px",
        "2 img 120 display: block; height: 100%",
        "0 display: block; height: 40px",
    ], [
        "0,0,784,200 0,0,300,120 0,10,300,110 0,75,100,30 100,15,60,90 300,65,100,40",
        "0,0,784,200 0,0,300,120 0,10,300,110 0,75,100,30 100,15,225,90 300,65,100,40",
    ]),
    ("область в строках по содержимому", &[
        "0 display: grid; grid-template-rows: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 200px 200px; align-items: baseline; padding: 10px",
        "1 display: block; height: 30px",
        "1 img 120 display: block; height: 100%",
    ], [
        "0,0,784,140 0,0,784,70 10,30,200,30 210,10,33.328125,50",
        "0,0,784,80 0,0,784,40 10,10,200,30 210,20,50,20",
    ]),
    ("поле процентами в области подсетки", &[
        "0 display: grid; height: 200px; grid-template-rows: 50% 50%",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 200px 200px; align-items: baseline; padding: 60px 0",
        "1 display: block; height: 30px",
        "1 img 120 display: block; height: 100%",
    ], [
        "0,0,784,200 0,0,784,120 0,60,200,30 200,90,0,0",
        "0,0,784,200 0,0,784,120 0,60,200,30 200,90,0,0",
    ]),
    ("порядок элементов с отступом процентами", &[
        "0 display: grid; grid-template-columns: auto auto; align-items: baseline",
        "0 display: grid; grid-template-columns: min-content 1fr",
        "1 display: block; padding-top: 50%",
        "1 display: block; height: 90px; grid-row: 1",
        "0 img 120 display: block",
    ], [
        "0,0,784,206 0,30,352,176 0,30,352,176 0,30,0,90 352,0,80,120",
        "0,0,784,158.5 0,0,317,158.5 0,0,317,158.5 0,0,0,90 317,30,150,60",
    ]),
];

/// Рамки элементов страницы: первая раскладка, перераскладка после смены размеров, раскладка с нуля
fn measured(page: &[&'static str]) -> [String; 3] {
    let (mut t, body) = doc();
    let mut ids: Vec<Option<u32>> = Vec::new();
    let mut images = Vec::new();
    for (i, line) in page.iter().enumerate() {
        let (parent, what) = line.split_once(' ').unwrap();
        let at = if i == 0 { body } else { ids[parent.parse::<usize>().unwrap()].unwrap() };
        ids.push(if let Some(img) = what.strip_prefix("img ") {
            let (height, css) = img.split_once(' ').unwrap();
            let e = t.el(at, "img", css);
            t.natural.insert(e, NaturalSize::fixed(80.0, height.parse().unwrap()));
            images.push(e);
            Some(e)
        } else if what.starts_with("display") {
            Some(t.el(at, "div", what))
        } else {
            t.add_text(at, what);
            None
        });
    }
    let frames = |l: &Layout| {
        let rects = ids.iter().flatten().map(|&e| {
            let r = l.client_rects(&ScrollState::default(), e)[0];
            let (x, y) = (r.offset.left.to_f32() - 8.0, r.offset.top.to_f32() - 8.0);
            format!("{x},{y},{},{}", r.size.width.to_f32(), r.size.height.to_f32())
        });
        rects.collect::<Vec<_>>().join(" ")
    };
    let mut styles = Styles::new(vec![], Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 });
    let view = Viewport { width: px(800.0), height: px(600.0) };
    let hint = ScrollbarHint::default();
    let mut l = layout_with_hint(&t, &mut styles, view, &Mono, &hint);
    let first = frames(&l);
    for &e in &images {
        t.natural.insert(e, NaturalSize::fixed(150.0, 60.0));
    }
    let kept = relayout_natural(&mut l, &t, &mut styles, view, &Mono, &images).expect("сохранённое дерево");
    [first, frames(&kept), frames(&layout_with_hint(&t, &mut styles, view, &Mono, &hint))]
}

#[test]
fn shared_row_baselines_match_chrome() {
    let mut bad = Vec::new();
    for (name, page, want) in PAGES {
        let [first, kept, fresh] = measured(page);
        for (step, got, want) in [("первая", first, want[0]), ("частичная", kept, want[1]), ("с нуля", fresh, want[1])] {
            if got != want {
                bad.push(format!("{name}, {step}:\n  {got}\n  {want}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Раскладка ради базовой линии хранится в кэше отдельно от итоговой (`Cache::provisional_entries`
/// в taffy): после смены содержимого и стиля вложенных сеток она не отдаёт прежнее.
#[test]
fn baseline_layouts_follow_edits() {
    let view = Viewport { width: px(800.0), height: px(600.0) };
    let hint = ScrollbarHint::default();
    let new_styles = || Styles::new(vec![], Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 });
    let mut bad = Vec::new();
    for level in ["grid-template-columns: subgrid", "grid-template: subgrid / subgrid", "grid-template-columns: auto 1fr"] {
        let (mut t, body) = doc();
        let mut at = t.el(body, "div", "display: grid; grid-template: auto auto / auto 1fr; align-items: baseline");
        let mut images = Vec::new();
        for height in [30.0, 50.0, 70.0] {
            let image = t.el(at, "img", "display: block; grid-area: 1 / 1");
            t.natural.insert(image, NaturalSize::fixed(40.0, height));
            images.push(image);
            at = t.el(at, "div", &format!("display: grid; grid-area: 1 / 1 / span 2 / span 2; align-items: baseline; {level}"));
        }
        let image = t.el(at, "img", "display: block");
        t.natural.insert(image, NaturalSize::fixed(40.0, 20.0));
        images.push(image);
        let frames = |t: &Tree, l: &Layout| {
            (0..t.nodes.len() as u32).map(|e| format!("{:?}", l.client_rects(&ScrollState::default(), e))).collect::<Vec<_>>()
        };
        let mut styles = new_styles();
        let mut prev = layout_with_hint(&t, &mut styles, view, &Mono, &hint);
        // Размеры возвращаются к прежним: ключ кэша совпадает с тем, что был до правок.
        let sizes = [(3, 90.0, 60.0), (3, 40.0, 20.0), (0, 40.0, 110.0), (2, 25.0, 5.0), (0, 40.0, 30.0), (2, 40.0, 70.0)];
        for (step, &(i, w, h)) in sizes.iter().enumerate() {
            let before = frames(&t, &prev);
            t.natural.insert(images[i], NaturalSize::fixed(w, h));
            prev = relayout_natural(&mut prev, &t, &mut styles, view, &Mono, &[images[i]]).expect("сохранённое дерево");
            let (got, want) = (frames(&t, &prev), frames(&t, &layout_with_hint(&t, &mut styles, view, &Mono, &hint)));
            assert_ne!(want, before, "{level}, шаг {step}: правка ничего не меняет");
            if got != want {
                bad.push(format!("{level}, содержимое, шаг {step}:\n  {got:?}\n  {want:?}"));
            }
        }
        // Стиль вложенного изображения: то же, что у страницы, где он такой с начала.
        let before = frames(&t, &prev);
        t.nodes[images[3] as usize].style = block("display: block; margin-top: 145px");
        styles = new_styles();
        let want = frames(&t, &layout_with_hint(&t, &mut new_styles(), view, &Mono, &hint));
        let mut next = layout_with_hint(&t, &mut styles, view, &Mono, prev.scrollbar_hint());
        let after = frames(&t, &next);
        assert_ne!(after, before, "{level}: стиль ничего не меняет");
        t.natural.insert(images[1], NaturalSize::fixed(40.0, 95.0));
        let kept = relayout_natural(&mut next, &t, &mut styles, view, &Mono, &[images[1]]).expect("сохранённое дерево");
        let last = frames(&t, &layout_with_hint(&t, &mut new_styles(), view, &Mono, &hint));
        if after != want || frames(&t, &kept) != last {
            bad.push(format!("{level}, стиль"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
