//! JSON helpers the settings file and the drafts file share. No C# counterpart: .NET's `System.Text.Json` does these
//! things itself (extension data, dictionaries in file order, `DateTimeOffset`).
//!
//! * `Json` is a JSON value that keeps the order of object members and writes them back in that order, which is what
//!   `[JsonExtensionData] Dictionary<string, JsonElement>` does for the properties this version does not know.
//! * `OrderedMap` reads a JSON object into a list in file order; a repeated key keeps the position of the first
//!   and the value of the last, as a .NET dictionary filled by the deserializer does.
//! * Dates are `DateTimeOffset`s written as ISO 8601 with the 100 ns ticks .NET keeps ("2026-12-05T13:14:15.1234567+00:00").

use std::fmt;

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, TimeZone};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A JSON value with its object members in file order.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    /// The member of an object, if this is one.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(name, _)| name == key).map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    /// Reads this value as `T` (through its text: settings are small).
    pub fn to<T: serde::de::DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_str(&serde_json::to_string(self)?)
    }
}

impl Serialize for Json {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(value) => serializer.serialize_bool(*value),
            Json::Number(value) => value.serialize(serializer),
            Json::String(value) => serializer.serialize_str(value),
            Json::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Json::Object(members) => {
                let mut map = serializer.serialize_map(Some(members.len()))?;
                for (key, value) in members {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;

        impl<'de> Visitor<'de> for JsonVisitor {
            type Value = Json;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any JSON value")
            }

            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }

            fn visit_none<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Json, E> {
                Ok(Json::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Json, E> {
                Ok(Json::Number(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Json, E> {
                Ok(Json::Number(value.into()))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Json, E> {
                serde_json::Number::from_f64(value)
                    .map(Json::Number)
                    .ok_or_else(|| E::custom("a number JSON cannot hold"))
            }

            fn visit_str<E>(self, value: &str) -> Result<Json, E> {
                Ok(Json::String(value.to_string()))
            }

            fn visit_string<E>(self, value: String) -> Result<Json, E> {
                Ok(Json::String(value))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut members: Vec<(String, Json)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Json>()? {
                    insert_last_wins(&mut members, key, value);
                }
                Ok(Json::Object(members))
            }
        }

        deserializer.deserialize_any(JsonVisitor)
    }
}

fn insert_last_wins<T>(members: &mut Vec<(String, T)>, key: String, value: T) {
    match members.iter_mut().find(|(name, _)| *name == key) {
        Some(existing) => existing.1 = value,
        None => members.push((key, value)),
    }
}

/// A JSON object read in file order. A `null` object reads as an empty one.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderedMap<T>(pub Vec<(String, T)>);

impl<T> Default for OrderedMap<T> {
    fn default() -> Self {
        OrderedMap(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OrderedMap<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor<T>(std::marker::PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for MapVisitor<T> {
            type Value = OrderedMap<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedMap(Vec::new()))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedMap(Vec::new()))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members: Vec<(String, T)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, T>()? {
                    insert_last_wins(&mut members, key, value);
                }
                Ok(OrderedMap(members))
            }
        }

        deserializer.deserialize_any(MapVisitor(std::marker::PhantomData))
    }
}

/// A string where `null` reads as the empty string (a .NET string property takes `null` without complaint).
pub fn nullable_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

// ------------------------------------------------------------------ dates

/// A `DateTimeOffset` as `System.Text.Json` writes it: "2026-12-05T13:14:15+00:00", with 1 to 7 fraction digits when
/// the time has a fraction.
pub fn format_date(value: &DateTime<FixedOffset>) -> String {
    let ticks = value.timestamp_subsec_nanos() / 100;
    let fraction = if ticks == 0 { String::new() } else { format!(".{ticks:07}").trim_end_matches('0').to_string() };
    format!("{}{}{}", value.format("%Y-%m-%dT%H:%M:%S"), fraction, value.format("%:z"))
}

/// Reads an ISO 8601 date and time. Without an offset the time is local, as .NET reads it.
pub fn parse_date(text: &str) -> Option<DateTime<FixedOffset>> {
    if let Ok(value) = DateTime::parse_from_rfc3339(text) {
        return Some(value);
    }
    let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
    Local.from_local_datetime(&naive).earliest().map(|local| local.fixed_offset())
}

/// `serde` adapters for `DateTime<FixedOffset>` fields.
pub mod date {
    use super::*;

    pub fn serialize<S: Serializer>(value: &DateTime<FixedOffset>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format_date(value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<FixedOffset>, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_date(&text).ok_or_else(|| de::Error::custom(format!("'{text}' is not a date and time")))
    }
}

/// A double the way `System.Text.Json` writes it: a whole number without ".0".
pub fn serialize_f64<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn objects_keep_their_member_order_and_a_repeated_key_its_first_place() {
        let json: Json = serde_json::from_str(r#"{"b":1,"a":{"z":[1,2],"y":null},"b":3}"#).unwrap();
        assert_eq!(serde_json::to_string(&json).unwrap(), r#"{"b":3,"a":{"z":[1,2],"y":null}}"#);
        let map: OrderedMap<i32> = serde_json::from_str(r#"{"k2":2,"k1":1,"k2":5}"#).unwrap();
        assert_eq!(map.0, vec![("k2".to_string(), 5), ("k1".to_string(), 1)]);
        let empty: OrderedMap<i32> = serde_json::from_str("null").unwrap();
        assert!(empty.0.is_empty());
    }

    #[test]
    fn dates_are_written_as_dotnet_writes_them_and_read_back() {
        let whole = parse_date("2026-12-05T13:14:15Z").unwrap();
        assert_eq!(format_date(&whole), "2026-12-05T13:14:15+00:00");
        let ticks = parse_date("2026-12-05T13:14:15.1234567+02:00").unwrap();
        assert_eq!(format_date(&ticks), "2026-12-05T13:14:15.1234567+02:00");
        let trimmed = parse_date("2026-12-05T13:14:15.5+00:00").unwrap();
        assert_eq!(format_date(&trimmed), "2026-12-05T13:14:15.5+00:00");
        assert!(parse_date("yesterday").is_none());
        assert!(parse_date("2026-12-05T13:14:15").is_some()); // local time
    }

    #[test]
    fn whole_doubles_are_written_without_a_fraction() {
        #[derive(Serialize)]
        struct Holder(#[serde(serialize_with = "serialize_f64")] f64);
        assert_eq!(serde_json::to_string(&Holder(1270.0)).unwrap(), "1270");
        assert_eq!(serde_json::to_string(&Holder(10.5)).unwrap(), "10.5");
    }
}
