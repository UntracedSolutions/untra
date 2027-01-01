#![forbid(unsafe_code)]
//! Плавающий внутри ruby: Blink снимает `float` у детей `ruby`/`ruby-text` в потоке и делает их
//! строчными (`StyleAdjuster::AdjustStyleForDisplay`, `ComputedStyle::InlinifiesChildren`), поэтому
//! в колонке ruby плавающих нет. Эталон — ответы Chrome 157 (CfT Linux): `rt` 20px —
//! `data/ruby_float.cft.txt`, `rt` 10px — `data/ruby_float_10px.cft.txt`. Запись: `# имя`, разметка,
//! `> сценарий после первой раскладки`, `= рамки и display/float` каждого `[id]` в Chrome.
//! Строка `! …` — известное расхождение: наш ответ целиком. Он сверяется точно: сменилось наше
//! число или расхождение исчезло — запись надо обновить. Причины — `SPEC.md` крейта `layout`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const PX20: (&str, &str) = ("20px", include_str!("../data/ruby_float.cft.txt"));
const PX10: (&str, &str) = ("10px", include_str!("../data/ruby_float_10px.cft.txt"));
/// Обёртки из тени (`details`, `marquee`) вне ruby и смена `writing-mode`; `rt` 20px.
const SHADOW: (&str, &str) = ("20px", include_str!("../data/shadow_block.cft.txt"));
/// Случаи, где у нас другой `display`: нет таблиц стилей MathML и SVG, `display` у
/// `::details-content` не учитывается.
const OTHER_DISPLAY: [&str; 6] = [
    "math_float",
    "plain_math",
    "math_fieldset",
    "debt_content_contents",
    "debt_flex_content_contents",
    "debt_foreign_object",
];
/// `RT` — размер `rt`: 10px (50% текста, размер по умолчанию) и 20px. Набор снят дважды: совпадение на
/// одном размере не значит, что случай верен на другом.
const CSS: &str = "body{margin:0}#w{width:400px;font:20px/30px DejaVu Sans}rt,.rt{font-size:RT;line-height:normal}.rt{display:ruby-text}.l{float:left}.r{float:right}.l,.r{width:30px;height:12px}";
const SNAP: &str = r#"(()=>{let q=[...document.querySelectorAll('[id]')],o=[];for(let e of q){let r=e.getBoundingClientRect(),c=getComputedStyle(e);o.push(e.id+' '+[r.x,r.y,r.width,r.height].join()+' '+c.display.replace(/ /g,'_')+'/'+c.float);for(let p of ['::before','::after']){let d=getComputedStyle(e,p);if(d.content!='none'&&d.content!='normal')o.push(e.id+p+' '+d.display.replace(/ /g,'_')+'/'+d.float)}}return o.join('; ')})()"#;

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

struct Case {
    got: Vec<String>,
    chrome: Vec<String>,
    /// Записанный наш ответ, если он расходится с Chrome.
    known: Option<Vec<String>>,
}

/// Страница случая: `rt` — размер шрифта аннотации, `body` — разметка.
fn page(rt: &str, body: &str) -> String {
    let css = CSS.replace("RT", rt);
    format!("<!DOCTYPE html><meta charset=utf-8><style>{css}</style><body>{body}")
}

/// Разметка, сценарий и ответы случая.
fn lines<'a>((_, cases): (&str, &'a str), name: &str) -> std::str::Lines<'a> {
    cases.split_once(&format!("# {name}\n")).expect("случай").1.lines()
}

/// Страница после первой раскладки и сценария, сам сценарий.
fn open<'a>(set: (&str, &'a str), name: &str) -> (Page, &'a str) {
    let mut lines = lines(set, name);
    let mut p = load(&page(set.0, lines.next().unwrap()));
    let script = lines.next().unwrap().strip_prefix("> ").unwrap_or_default();
    p.evaluate("String(document.body.offsetTop)").expect("раскладка");
    if !script.is_empty() {
        p.evaluate(&format!("{script};''")).expect("сценарий");
    }
    (p, script)
}

fn case(set: (&str, &str), name: &str) -> Case {
    let (mut p, _) = open(set, name);
    let mut lines = lines(set, name).skip(2);
    let split = |s: &str| -> Vec<String> { s.split("; ").map(String::from).collect() };
    let chrome = split(lines.next().unwrap().strip_prefix("= ").unwrap());
    let known = lines.next().and_then(|l| l.strip_prefix("! ")).map(split);
    Case { got: split(&p.evaluate(SNAP).expect("снимок")), chrome, known }
}

/// Рамки, `display` и `float` каждого элемента — как в Chrome, у известного расхождения — ровно
/// записанные наши.
fn boxes(set: (&str, &str), name: &str) {
    let c = case(set, name);
    if let Some(known) = &c.known {
        assert_ne!(known, &c.chrome, "{name}: расхождения нет, строка «!» лишняя");
    }
    assert_eq!(&c.got, c.known.as_ref().unwrap_or(&c.chrome), "{name} {}", set.0);
}

/// После сценария снимок — как у той же разметки, загруженной с нуля.
#[test]
fn live_matches_fresh() {
    for name in SHADOW.1.lines().filter_map(|l| l.strip_prefix("# ")) {
        let (mut live, script) = open(SHADOW, name);
        if script.is_empty() {
            continue;
        }
        let html = live.evaluate("document.body.innerHTML").expect("разметка");
        let got = live.evaluate(SNAP).expect("снимок");
        drop(live);
        let mut fresh = load(&page(SHADOW.0, &html));
        assert_eq!(got, fresh.evaluate(SNAP).expect("снимок"), "{name}");
    }
}

/// Страница раскладывается, `display` и `float` каждого элемента — как в Chrome.
fn display(set: (&str, &str), name: &str) {
    let c = case(set, name);
    let cut = |v: &[String]| -> Vec<String> {
        let ends = |e: &String| {
            let (id, rest) = e.split_once(' ').unwrap();
            format!("{id} {}", rest.rsplit(' ').next().unwrap())
        };
        v.iter().map(ends).collect()
    };
    let (got, chrome) = (cut(&c.got), cut(&c.chrome));
    if OTHER_DISPLAY.contains(&name) {
        assert_ne!(got, chrome, "{name}: расхождения нет, случай в OTHER_DISPLAY лишний");
    } else {
        assert_eq!(got, chrome, "{name} {}", set.0);
    }
}

macro_rules! cases {
    ($set:ident $data:ident: $($name:ident)*) => {
        mod $set {
            mod display {
                $(#[test] fn $name() { super::super::display(super::super::$data, stringify!($name)); })*
            }
            mod boxes {
                $(#[test] fn $name() { super::super::boxes(super::super::$data, stringify!($name)); })*
            }
            #[test]
            fn all_listed() {
                let names: Vec<_> = super::$data.1.lines().filter_map(|l| l.strip_prefix("# ")).collect();
                assert_eq!(names, [$(stringify!($name)),*]);
            }
        }
    };
}

cases! {
    px20 PX20:
        base_left
        base_right
        base_after_text
        base_right_after_text
        rt_left
        rt_right
        rt_after_text
        rt_wider
        nested_base
        nested_rt
        clear
        float_after_ruby
        second_line
        wrap
        narrow
        both
        tall_flow_root
        max_content
        padding
        tail
        float_only
        contents_wrapper
        contents_in_rt
        contents_rt
        contents_around_rt
        contents_ruby
        inline_chain
        inline_list_item
        inline_list_item_float
        ruby_before
        ruby_after
        rt_before
        rt_after
        nested_before
        contents_before
        first_letter
        rt_float
        ruby_text_span_float
        inner_ruby_float
        ruby_float
        lone_ruby_text
        lone_ruby_text_float
        lone_rt
        absolute
        fixed
        absolute_inline
        relative
        sticky
        absolute_in_rt
        float_in_absolute
        block_child
        block_in_span
        inline_block
        table
        table_float
        table_cell
        table_cell_float
        flex
        flex_float
        grid_float
        flow_root
        ruby_on_span
        ruby_on_div
        block_ruby
        ruby_in_flex
        fieldset_inline
        fieldset_contents
        image
        image_alt
        image_alt_sized
        image_alt_in_rt
        shadow_slot
        live_parent_to_ruby
        live_ruby_to_inline
        live_deep
        live_child_float
        live_insert
        live_insert_rt
        live_move_out
        live_rule
        input_image
        input_image_after
        input_image_float
        input_image_sized
        input_image_in_rt
        input_image_block
        image_alt_after
        image_alt_block
        inline_table
        inline_flex
        input_image_inline
        input_image_inline_after
        input_image_inline_rt
        input_image_inline_span
        input_image_inline_sized
        input_image_inline_no_ruby
        table_row_float
        table_caption_float
        table_column_float
        table_row_in_rt
        math_float
        math_display
        details_inline
        button_inline
        animated_float
        animated_display
        br_float
        svg_float
        list_item_float
        plain
        plain_10px
        base_after_text_10px
        plain_rt_wider
        plain_nested_base
        plain_nested_rt
        plain_inner_ruby
        plain_block_ruby
        plain_ruby_float
        plain_ruby_in_flex
        plain_absolute_in_rt
        absolute_no_ruby
        input_image_inline_sized_no_ruby
        plain_sized_block
        plain_lone_10px
        lone_ruby_text_10px
        plain_contents_10px
        contents_ruby_10px
        plain_no_ruby_10px
        plain_br
        plain_sized_border
        plain_details_inline
        plain_math
        float_in_table_cell
        math_fieldset
        math_fieldset_styled
        text_float_in_span
        plain_text_inline_block
        details_second_summary
        details_text
        details_contents
        details_contents_child
        details_in_rt
        details_closed
        details_no_summary_float
        details_float_in_summary
        details_inline_outside
        marquee_inline
        marquee_contents
        select_menu
        select_listbox
        select_listbox_group
        math_audio
        math_video
        math_fieldset_created
        plain_details_in_rt
        plain_select_listbox
        plain_select_listbox_group
        plain_select_outside
        select_to_listbox
        details_opened
        details_first_summary_added
        details_pseudo
        fieldset_pseudo
        plain_select_group_outside
}

cases! {
    shadow SHADOW:
        details_contents_open_in_block
        details_contents_closed_in_block
        marquee_contents_in_block
        details_inline_open_in_block
        details_inline_closed_in_block
        marquee_inline_in_block
        details_contents_open_in_flex
        details_contents_closed_in_flex
        marquee_contents_in_flex
        details_inline_open_in_flex
        details_inline_closed_in_flex
        marquee_inline_in_flex
        details_contents_open_in_grid
        details_contents_closed_in_grid
        marquee_contents_in_grid
        details_inline_open_in_grid
        details_inline_closed_in_grid
        marquee_inline_in_grid
        details_contents_open_in_cell
        details_contents_closed_in_cell
        marquee_contents_in_cell
        details_inline_open_in_cell
        details_inline_closed_in_cell
        marquee_inline_in_cell
        flex_blocks
        flex_slot_float
        flex_nested_contents
        flex_nested_details
        flex_pseudo
        flex_second_summary
        flex_inline_summary
        flex_opened
        flex_to_contents
        flex_first_summary_added
        flex_first_summary_removed
        self_flex_open
        self_flex_closed
        self_flex_blocks
        marquee_self_flex
        self_grid_open
        self_grid_closed
        self_grid_blocks
        marquee_self_grid
        self_flex_summary_last
        self_flex_summary_middle
        self_flex_order
        self_flex_align
        self_flex_float
        self_flex_columns
        live_flex_opened
        live_flex_closed
        live_flex_summary_removed
        live_flex_only_summary_removed
        self_grid_summary_last
        self_grid_summary_middle
        self_grid_order
        self_grid_align
        self_grid_float
        self_grid_columns
        live_grid_opened
        live_grid_closed
        live_grid_summary_removed
        live_grid_only_summary_removed
        select_self_flex_menulist
        select_self_flex_listbox
        live_select_self_flex_multiple
        live_select_self_flex_single
        live_select_self_flex_size
        live_select_self_flex_size_one
        select_in_flex_menulist
        select_in_flex_listbox
        live_select_in_flex_multiple
        live_select_in_flex_single
        live_select_in_flex_size
        live_select_in_flex_size_one
        ruby_vertical_span
        ruby_vertical_span_plain
        ruby_vertical_contents
        vertical_span
        vertical_sideways
        vertical_in_details
        vertical_changed
        debt_content_contents
        debt_no_summary_contents
        debt_no_summary_inline
        debt_self_block
        debt_block_inline_summary
        debt_self_table
        debt_flex_content_contents
        debt_foreign_object
}

cases! {
    px10 PX10:
        base_left
        base_right
        base_after_text
        base_right_after_text
        rt_left
        rt_right
        rt_after_text
        rt_wider
        nested_base
        nested_rt
        clear
        float_after_ruby
        second_line
        wrap
        narrow
        both
        tall_flow_root
        max_content
        padding
        tail
        float_only
        contents_wrapper
        contents_in_rt
        contents_rt
        contents_around_rt
        contents_ruby
        inline_chain
        inline_list_item
        inline_list_item_float
        ruby_before
        ruby_after
        rt_before
        rt_after
        nested_before
        contents_before
        first_letter
        rt_float
        ruby_text_span_float
        inner_ruby_float
        ruby_float
        lone_ruby_text
        lone_ruby_text_float
        lone_rt
        absolute
        fixed
        absolute_inline
        relative
        sticky
        absolute_in_rt
        float_in_absolute
        block_child
        block_in_span
        inline_block
        table
        table_float
        table_cell
        table_cell_float
        flex
        flex_float
        grid_float
        flow_root
        ruby_on_span
        ruby_on_div
        block_ruby
        ruby_in_flex
        fieldset_inline
        fieldset_contents
        image
        image_alt
        image_alt_sized
        image_alt_in_rt
        shadow_slot
        live_parent_to_ruby
        live_ruby_to_inline
        live_deep
        live_child_float
        live_insert
        live_insert_rt
        live_move_out
        live_rule
        input_image
        input_image_after
        input_image_float
        input_image_sized
        input_image_in_rt
        input_image_block
        image_alt_after
        image_alt_block
        inline_table
        inline_flex
        input_image_inline
        input_image_inline_after
        input_image_inline_rt
        input_image_inline_span
        input_image_inline_sized
        input_image_inline_no_ruby
        table_row_float
        float_in_table_cell
        table_caption_float
        table_column_float
        table_row_in_rt
        math_float
        math_display
        details_inline
        button_inline
        animated_float
        animated_display
        br_float
        svg_float
        list_item_float
        plain
        plain_rt_wider
        plain_nested_base
        plain_nested_rt
        plain_inner_ruby
        plain_block_ruby
        plain_ruby_float
        plain_ruby_in_flex
        plain_absolute_in_rt
        absolute_no_ruby
        input_image_inline_sized_no_ruby
        plain_sized_block
        plain_br
        plain_sized_border
        plain_details_inline
        plain_math
        math_fieldset
        math_fieldset_styled
        text_float_in_span
        plain_text_inline_block
        details_second_summary
        details_text
        details_contents
        details_contents_child
        details_in_rt
        details_closed
        details_no_summary_float
        details_float_in_summary
        details_inline_outside
        marquee_inline
        marquee_contents
        select_menu
        select_listbox
        select_listbox_group
        math_audio
        math_video
        math_fieldset_created
        plain_details_in_rt
        plain_select_listbox
        plain_select_listbox_group
        plain_select_outside
        select_to_listbox
        details_opened
        details_first_summary_added
        details_pseudo
        fieldset_pseudo
        plain_select_group_outside
}

/// `getComputedStyle` `display/float` по таблице родителей, `display`, `position`, тегов,
/// псевдоэлементов и смен на ходу: `data/ruby_computed.js`, ответы — Chrome 157 (CfT Linux).
/// Известное расхождение — ребёнок `<audio>`/`<video>`: в Chrome он вне плоского дерева (тень без
/// слота) и ответ пуст, у нас тени медиа нет и ответ — `block/left`.
#[test]
fn computed() {
    let mut p = load("<!DOCTYPE html><meta charset=utf-8><body>");
    let js = include_str!("../data/ruby_computed.js").trim_end();
    // По разделам: 21 цепочка родителей, теги, псевдоэлементы, смены — у каждого свой `evaluate`.
    let got = (0..24).map(|k| p.evaluate(&format!("{js}({k})")).expect("снимок"));
    let got = got.collect::<Vec<_>>().join("\n");
    let want = include_str!("../data/ruby_computed.cft.txt").trim_end();
    let split = |s: &str| -> Vec<String> {
        s.lines()
            .flat_map(|l| {
                let (head, items) = l.split_once(": ").unwrap_or(("", l));
                items.split("; ").map(|i| format!("{head}: {i}")).collect::<Vec<_>>()
            })
            .collect()
    };
    let (got, want) = (split(&got), split(want));
    assert_eq!(got.len(), want.len());
    let diff = got.iter().zip(&want).filter(|(g, w)| {
        let media = ["<audio ", "<video "].iter().any(|t| w.starts_with(t)) && w.ends_with(": /");
        if media { !g.ends_with(": block/left") } else { g != w }
    });
    let diff: Vec<_> = diff.collect();
    assert!(diff.is_empty(), "(у нас, Chrome): {diff:#?}");
}

/// `display` с префиксом: заданное значение (`style.display`, `cssText`, атрибут,
/// `attributeStyleMap`) остаётся словом автора, вычисленное — `flex`/`inline-flex`, ребёнок
/// блокифицирован. Ответ — Chrome 157 (CfT Linux).
#[test]
fn webkit_flex_specified_and_computed() {
    const JS: &str = r#"(()=>{const o=[];for(const v of ['-webkit-flex','-webkit-inline-flex']){const e=document.createElement('div'),k=document.createElement('span');e.append(k);document.body.append(e);e.style.display=v;
o.push(e.style.display,e.style.cssText,e.getAttribute('style'),String(e.attributeStyleMap.get('display')),getComputedStyle(e).display,getComputedStyle(k).display);e.remove()}return o.join(' | ')})()"#;
    let want = [
        "-webkit-flex",
        "display: -webkit-flex;",
        "display: -webkit-flex;",
        "-webkit-flex",
        "flex",
        "block",
        "-webkit-inline-flex",
        "display: -webkit-inline-flex;",
        "display: -webkit-inline-flex;",
        "-webkit-inline-flex",
        "inline-flex",
        "block",
    ];
    let mut p = load("<!DOCTYPE html><meta charset=utf-8><body>");
    let got = p.evaluate(JS).expect("снимок");
    assert_eq!(got.split(" | ").collect::<Vec<_>>(), want);
}
