// serde_json::Value normally keeps the last occurrence of each name. Reject
// ambiguous signed objects, including duplicates spelled with JSON escapes.
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Fields)
    }
}

struct Fields;

impl<'de> Visitor<'de> for Fields {
    type Value = Unique;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unambiguous JSON")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Unique, M::Error> {
        let mut object = serde_json::Map::new();
        while let Some(name) = map.next_key::<String>()? {
            if object.contains_key(&name) {
                return Err(M::Error::custom("duplicate name"));
            }
            object.insert(name, map.next_value::<Unique>()?.0);
        }
        Ok(Unique(Value::Object(object)))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Unique, S::Error> {
        let mut items = Vec::new();
        while let Some(value) = seq.next_element::<Unique>()? {
            items.push(value.0);
        }
        Ok(Unique(Value::Array(items)))
    }
    fn visit_str<E>(self, s: &str) -> Result<Unique, E> {
        Ok(Unique(s.into()))
    }
    fn visit_bool<E>(self, b: bool) -> Result<Unique, E> {
        Ok(Unique(b.into()))
    }
    fn visit_unit<E>(self) -> Result<Unique, E> {
        Ok(Unique(Value::Null))
    }
    fn visit_u64<E>(self, n: u64) -> Result<Unique, E> {
        Ok(Unique(n.into()))
    }
    fn visit_i64<E>(self, n: i64) -> Result<Unique, E> {
        Ok(Unique(n.into()))
    }
    fn visit_f64<E>(self, n: f64) -> Result<Unique, E> {
        Ok(Unique(n.into()))
    }
}

pub(super) fn parse(bytes: &[u8]) -> Option<Value> {
    Some(serde_json::from_slice::<Unique>(bytes).ok()?.0)
}

pub(super) fn one(value: &Value) -> Option<&Value> {
    let [item] = value.as_array()?.as_slice() else {
        return None;
    };
    Some(item)
}

pub(super) fn bytes(value: &Value) -> Option<Vec<u8>> {
    super::verify::b64(value.as_str()?)
}

pub(super) fn exact(value: &Value, names: &[&str]) -> bool {
    value.as_object().is_some_and(|obj| {
        obj.len() == names.len() && names.iter().all(|name| obj.contains_key(*name))
    })
}
