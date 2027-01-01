//! Функция из исходного текста тела (HTML «getting the current value of the
//! event handler», шаги 7–12; Blink `JSEventHandlerForContentAttribute` —
//! `v8::ScriptCompiler::CompileFunction` с расширениями контекста).

use crate::{Caught, JsFunction, JsObject, Scope};
use v8::Local;

/// Место исходного текста функции: имя ресурса и смещение начала тела, с 0
/// (как `v8::ScriptOrigin` Blink: `TextPosition::ZeroBasedInt`). Смещение
/// столбца действует только на первую строку тела.
#[derive(Clone, Copy, Debug)]
pub struct SourceOrigin<'a> {
    pub url: &'a str,
    pub line: u32,
    pub column: u32,
}

/// Компилирует `body` (ECMAScript FunctionBody) в обычную функцию текущего
/// контекста с параметрами `params` и именем `name` (`Function::SetName`, как
/// Blink: `name`, `toString` — `function name(p1, p2) {\nbody\n}`).
///
/// Цепочка областей видимости: глобальная, затем `scopes` по порядку —
/// последний ближе всех к телу (HTML: документ → форма-владелец → элемент;
/// V8 `NewWithContext` на каждый, как `with`). Строгость задаёт тело
/// (`"use strict"`). Код страницы не исполняется, контрольной точки нет.
///
/// `Err` — синтаксическая (ранняя) ошибка: [`Caught`] со `SyntaxError`
/// текущего контекста и местом в `origin` — не брошена, отчитывается
/// вызывающим ([`crate::event_loop::report_caught`], HTML «report the
/// exception»). Отказ V8 без исключения — `Err` со значением `undefined` и без
/// места: имя параметра не идентификатор по символам (V8
/// `String::IsIdentifier`; зарезервированные слова пропускает), в `scopes`
/// прокси, исполнение прервано, строка не помещается в V8.
pub fn compile_function<'s>(
    cx: &mut Scope<'s, '_>,
    name: &str,
    body: &str,
    params: &[&str],
    scopes: &[JsObject<'s>],
    origin: SourceOrigin<'_>,
) -> Result<JsFunction<'s>, Caught<'s>> {
    let s = cx.pin();
    v8::tc_scope!(let tc, s);
    let compiled = (|| {
        let code = v8::String::new(tc, body)?;
        let url = v8::String::new(tc, origin.url)?;
        let fname = v8::String::new(tc, name)?;
        let mut args = Vec::with_capacity(params.len());
        for p in params {
            args.push(v8::String::new(tc, p)?);
        }
        let ext: Vec<Local<'s, v8::Object>> = scopes.iter().map(|o| o.0).collect();
        let line = i32::try_from(origin.line).unwrap_or(i32::MAX);
        let column = i32::try_from(origin.column).unwrap_or(i32::MAX);
        // Как Blink: `SanitizeScriptErrors::kDoNotSanitize`, без опций хоста.
        let so = v8::ScriptOrigin::new(tc, url.into(), line, column, true, -1, None, false, false, false, None);
        let mut src = v8::script_compiler::Source::new(code, Some(&so));
        let f = v8::script_compiler::compile_function(
            tc,
            &mut src,
            &args,
            &ext,
            v8::script_compiler::CompileOptions::NoCompileOptions,
            v8::script_compiler::NoCacheReason::NoReason,
        )?;
        f.set_name(fname);
        Some(f)
    })();
    match compiled {
        Some(f) => Ok(JsFunction(f)),
        None => Err(Caught {
            value: tc.exception().unwrap_or_else(|| v8::undefined(tc).into()),
            message: tc.message(),
        }),
    }
}
