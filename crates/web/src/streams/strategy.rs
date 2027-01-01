//! Стратегии очереди (Streams §7): `CountQueuingStrategy`,
//! `ByteLengthQueuingStrategy` и разбор аргумента `strategy` конструкторов
//! (Blink `StrategyUnpacker`, `miscellaneous_operations.cc`).

use super::dictionary_object;
use untra_bindings::{
    ByteLengthQueuingStrategyMethods, CountQueuingStrategyMethods, DomTypes, QueuingStrategyInit,
};
use untra_js::{
    Args, Error, Fallible, Gc, JsFunction, JsValue, Scope, Trace, Wrappable, WrapperSlot,
};

macro_rules! strategy {
    ($ty:ident, $methods:ident, $name:literal, $key:literal, $body:ident, $length:literal) => {
        #[derive(Trace)]
        pub struct $ty {
            wrapper: WrapperSlot,
            #[no_trace]
            high_water_mark: f64,
        }

        impl Wrappable for $ty {
            fn wrapper_slot(&self) -> &WrapperSlot {
                &self.wrapper
            }
            fn interface_name(&self) -> &'static str {
                $name
            }
        }

        impl<D: DomTypes> $methods<D> for $ty {
            fn constructor<'s>(
                cx: &mut Scope<'s, '_>,
                init: QueuingStrategyInit,
            ) -> Fallible<Gc<'s, Self>> {
                Ok(Gc::new(
                    cx,
                    $ty {
                        wrapper: WrapperSlot::new(),
                        high_water_mark: init.high_water_mark,
                    },
                ))
            }

            fn high_water_mark<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
                this.high_water_mark
            }

            fn size<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
                match JsFunction::realm_cached(cx, $key, $body, "size", $length) {
                    Some(f) => f.into(),
                    None => JsValue::undefined(cx),
                }
            }
        }
    };
}

strategy!(
    CountQueuingStrategy,
    CountQueuingStrategyMethods,
    "CountQueuingStrategy",
    "streams.count-size",
    count_size,
    0
);
strategy!(
    ByteLengthQueuingStrategy,
    ByteLengthQueuingStrategyMethods,
    "ByteLengthQueuingStrategy",
    "streams.byte-length-size",
    byte_length_size,
    1
);

/// Streams §7.2: размер любого куска — 1.
fn count_size<'s>(cx: &mut Scope<'s, '_>, _: &Args<'s>) -> Fallible<JsValue<'s>> {
    Ok(JsValue::number(cx, 1.0))
}

/// Streams §7.1: `GetV(chunk, "byteLength")`.
fn byte_length_size<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let chunk = a.get(0);
    if chunk.is_undefined() || chunk.is_null() {
        let what = if chunk.is_null() { "null" } else { "undefined" };
        return Err(Error::Type(format!(
            "Cannot read properties of {what} (reading 'byteLength')"
        )));
    }
    match chunk.as_object() {
        Some(o) => o.get(cx, "byteLength").map_err(|e| Error::value(cx, e)),
        None => Ok(JsValue::undefined(cx)),
    }
}

/// Члены `strategy`, прочитанные в порядке Blink: `size`, затем `highWaterMark`.
pub(crate) struct Strategy<'s> {
    size: Option<JsValue<'s>>,
    high_water_mark: Option<JsValue<'s>>,
}

impl<'s> Strategy<'s> {
    pub(crate) fn unpack(cx: &mut Scope<'s, '_>, strategy: Option<JsValue<'s>>) -> Fallible<Self> {
        let Some(o) = dictionary_object(strategy, "The strategy")? else {
            return Ok(Strategy {
                size: None,
                high_water_mark: None,
            });
        };
        let size = o.get(cx, "size").map_err(|e| Error::value(cx, e))?;
        let hwm = o
            .get(cx, "highWaterMark")
            .map_err(|e| Error::value(cx, e))?;
        Ok(Strategy {
            size: Some(size),
            high_water_mark: Some(hwm),
        })
    }

    pub(crate) fn has_size(&self) -> bool {
        self.size.is_some_and(|v| !v.is_undefined())
    }

    /// «MakeSizeAlgorithmFromSizeFunction»: `None` — размер 1.
    pub(crate) fn size_algorithm(&self) -> Fallible<Option<JsFunction<'s>>> {
        match self.size {
            Some(v) if !v.is_undefined() => match v.as_function() {
                Some(f) => Ok(Some(f)),
                None => Err(Error::Type(
                    "A queuing strategy's size property must be a function".into(),
                )),
            },
            _ => Ok(None),
        }
    }

    /// «ValidateAndNormalizeHighWaterMark» со значением по умолчанию.
    pub(crate) fn high_water_mark(&self, cx: &mut Scope<'s, '_>, default: f64) -> Fallible<f64> {
        let v = match self.high_water_mark {
            Some(v) if !v.is_undefined() => v,
            _ => return Ok(default),
        };
        let n = v.to_number(cx).map_err(|e| Error::value(cx, e))?;
        if n.is_nan() || n < 0.0 {
            return Err(Error::Range(
                "A queuing strategy's highWaterMark property must be a nonnegative, non-NaN number"
                    .into(),
            ));
        }
        Ok(n)
    }
}
