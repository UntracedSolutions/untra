//! Разбор JSON в `Value` с признаком повтора ключа: сам `Value` молча берёт последнее значение.

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// Значение, как у `serde_json::from_str::<Value>`, и был ли в каком-либо объекте повтор ключа.
pub(crate) fn parse(text: &str) -> serde_json::Result<(Value, bool)> {
    let mut repeated = false;
    let mut d = serde_json::Deserializer::from_str(text);
    let v = Seed(&mut repeated).deserialize(&mut d)?;
    d.end()?;
    Ok((v, repeated))
}

struct Seed<'a>(&'a mut bool);

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(v) = seq.next_element_seed(Seed(&mut *self.0))? {
            items.push(v);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let v = map.next_value_seed(Seed(&mut *self.0))?;
            if out.insert(key, v).is_some() {
                *self.0 = true;
            }
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::Value;

    #[test]
    fn equals_plain_value_and_reports_repeats_at_any_depth() {
        for (text, repeated) in [
            (
                r#"{"b": [1, -2, 2.5, 1e300, 18446744073709551616, -0], "a": {"x": null, "y": "\u00e9\n"}}"#,
                false,
            ),
            (r#"{"a": 1, "b": 2, "a": 3}"#, true),
            (r#"[{"p": {"k": [{"z": 1, "z": 1}]}}, {"k": 0}]"#, true),
            (r#"[{"a": 1}, {"a": 1}, true]"#, false),
        ] {
            let (v, r) = parse(text).unwrap();
            assert_eq!(v, serde_json::from_str::<Value>(text).unwrap(), "{text}");
            assert_eq!(r, repeated, "{text}");
        }
    }

    #[test]
    fn errors_equal_plain_value_errors() {
        let deep = "[".repeat(200);
        for text in [
            "",
            "{",
            "[1,]",
            "{\"a\" 1}",
            "{} x",
            "nul",
            "1e999",
            "\"\\q\"",
            "{1: 2}",
            deep.as_str(),
        ] {
            let plain = serde_json::from_str::<Value>(text).unwrap_err().to_string();
            assert_eq!(parse(text).unwrap_err().to_string(), plain, "{text}");
        }
    }
}
