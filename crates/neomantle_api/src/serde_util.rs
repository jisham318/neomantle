//! Lenient (de)serialization helpers.
//!
//! Roblox is inconsistent about ids and numbers: Open Cloud v2 and the Assets API return 64-bit
//! ids as JSON strings, the legacy web APIs return numbers, and a few endpoints return `null`
//! where the documentation promises a value. Models in this crate therefore accept both forms.

use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;
use std::fmt;

#[derive(Deserialize)]
#[serde(untagged)]
enum NumberOrString {
    U(u64),
    I(i64),
    F(f64),
    S(String),
}

impl NumberOrString {
    fn as_u64(&self) -> Option<u64> {
        match self {
            NumberOrString::U(v) => Some(*v),
            NumberOrString::I(v) => u64::try_from(*v).ok(),
            NumberOrString::F(v) if *v >= 0.0 && v.fract() == 0.0 && *v <= u64::MAX as f64 => {
                Some(*v as u64)
            }
            NumberOrString::F(_) => None,
            NumberOrString::S(s) => s.trim().parse().ok(),
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            NumberOrString::U(v) => Some(*v as f64),
            NumberOrString::I(v) => Some(*v as f64),
            NumberOrString::F(v) => Some(*v),
            NumberOrString::S(s) => s.trim().parse().ok(),
        }
    }

    fn into_string(self) -> String {
        match self {
            NumberOrString::U(v) => v.to_string(),
            NumberOrString::I(v) => v.to_string(),
            NumberOrString::F(v) => v.to_string(),
            NumberOrString::S(s) => s,
        }
    }
}

/// `u64` given as a number or a decimal string; `null`, `""` and garbage become `None`.
pub(crate) fn opt_u64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(Option::<NumberOrString>::deserialize(d)?.and_then(|v| v.as_u64()))
}

/// `u64` given as a number or a decimal string; anything else becomes `0`.
pub(crate) fn u64_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(opt_u64(d)?.unwrap_or(0))
}

/// `f64` given as a number or a string; `null` and garbage become `None`.
pub(crate) fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<NumberOrString>::deserialize(d)?.and_then(|v| v.as_f64()))
}

/// A list of ids given as strings or numbers, kept as strings. `null` becomes `None`.
pub(crate) fn opt_string_list<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<String>>, D::Error> {
    Ok(Option::<Vec<NumberOrString>>::deserialize(d)?
        .map(|v| v.into_iter().map(NumberOrString::into_string).collect()))
}

/// A value that may be `null` where the type's default is wanted (`"name": null` → `""`).
pub(crate) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Serializes an optional float as a string, the form Mantle sends for avatar scales.
pub(crate) fn opt_f64_as_string<S: serde::Serializer>(
    v: &Option<f64>,
    s: S,
) -> Result<S::Ok, S::Error> {
    match v {
        Some(v) => s.serialize_str(&v.to_string()),
        None => s.serialize_none(),
    }
}

/// Parses the numeric id at the end of a resource path such as `universes/1/places/22`.
pub(crate) fn trailing_id(path: &str) -> Option<u64> {
    path.rsplit('/').next()?.trim().parse().ok()
}

/// Visitor backing [`api_enum!`]: accepts the variant name or the documented integer.
pub(crate) struct NameOrNumber<T> {
    pub from_name: fn(&str) -> T,
    pub from_number: fn(i64) -> T,
    pub expecting: &'static str,
}

impl<T> Visitor<'_> for NameOrNumber<T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} as a name or an integer", self.expecting)
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<T, E> {
        Ok((self.from_name)(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<T, E> {
        Ok((self.from_number)(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<T, E> {
        Ok((self.from_number)(i64::try_from(v).unwrap_or(-1)))
    }
}

/// Declares an enum that the legacy web APIs document as an integer but exchange as a name.
///
/// Serializes as the name (what Mantle sends and Roblox accepts); deserializes from either the
/// name or the integer; an unrecognised value becomes `Unknown` instead of failing the whole
/// response.
macro_rules! api_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident { $( $variant:ident = ($text:literal, $number:literal) ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        $vis enum $name {
            $( #[allow(missing_docs)] $variant, )+
            /// A value this version of neomantle does not know.
            Unknown,
        }

        impl $name {
            /// The name Roblox uses for this value.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $( $name::$variant => $text, )+
                    $name::Unknown => "Unknown",
                }
            }

            /// Parses the name Roblox uses (case-insensitive).
            pub fn from_name(name: &str) -> Self {
                $( if name.eq_ignore_ascii_case($text) { return $name::$variant; } )+
                $name::Unknown
            }

            /// Parses the integer the OpenAPI spec documents.
            pub fn from_number(number: i64) -> Self {
                match number {
                    $( $number => $name::$variant, )+
                    _ => $name::Unknown,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                d.deserialize_any($crate::serde_util::NameOrNumber {
                    from_name: $name::from_name,
                    from_number: $name::from_number,
                    expecting: stringify!($name),
                })
            }
        }
    };
}
pub(crate) use api_enum;

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    api_enum! {
        /// Test enum.
        pub enum Colour { Red = ("Red", 1), DarkBlue = ("DarkBlue", 2) }
    }

    #[derive(Deserialize, Serialize)]
    struct Holder {
        #[serde(default, deserialize_with = "opt_u64")]
        id: Option<u64>,
        #[serde(default, deserialize_with = "opt_string_list")]
        ids: Option<Vec<String>>,
        #[serde(default, deserialize_with = "null_as_default")]
        name: String,
        #[serde(
            default,
            deserialize_with = "opt_f64",
            serialize_with = "opt_f64_as_string"
        )]
        scale: Option<f64>,
    }

    #[test]
    fn ids_accept_strings_and_numbers() {
        let h: Holder = serde_json::from_str(r#"{"id":"42","ids":["1",2,"*"],"name":null}"#)
            .expect("lenient holder");
        assert_eq!(h.id, Some(42));
        assert_eq!(
            h.ids,
            Some(vec!["1".to_owned(), "2".to_owned(), "*".to_owned()])
        );
        assert_eq!(h.name, "");

        let h: Holder = serde_json::from_str(r#"{"id":7,"scale":"0.9"}"#).expect("numeric id");
        assert_eq!(h.id, Some(7));
        assert_eq!(h.ids, None);
        assert_eq!(h.scale, Some(0.9));
        assert!(serde_json::to_string(&h)
            .expect("serialize")
            .contains(r#""scale":"0.9""#));

        let h: Holder = serde_json::from_str(r#"{"id":"","scale":1}"#).expect("empty id");
        assert_eq!(h.id, None);
        assert_eq!(h.scale, Some(1.0));
    }

    #[test]
    fn enums_accept_names_numbers_and_unknowns() {
        let v: Vec<Colour> =
            serde_json::from_str(r#"["Red", 2, "darkblue", "Mauve", 99]"#).expect("enum list");
        assert_eq!(
            v,
            vec![
                Colour::Red,
                Colour::DarkBlue,
                Colour::DarkBlue,
                Colour::Unknown,
                Colour::Unknown
            ]
        );
        assert_eq!(
            serde_json::to_string(&Colour::DarkBlue).expect("serialize"),
            r#""DarkBlue""#
        );
    }

    #[test]
    fn trailing_ids() {
        assert_eq!(trailing_id("universes/1/places/22"), Some(22));
        assert_eq!(trailing_id("assets/9"), Some(9));
        assert_eq!(trailing_id(""), None);
        assert_eq!(trailing_id("users/abc"), None);
    }
}
