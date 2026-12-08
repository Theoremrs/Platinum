//! Canonical JSON and content identity.
//!
//! `serde_json`'s map order depends on whether some crate in the final binary
//! enabled `preserve_order`, so content identity never relies on it: the writer
//! below sorts object keys itself and formats numbers with Rust's shortest
//! round-trip representation (`-0` becomes `0`). Identical design programs
//! therefore hash to identical bytes in every consumer.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{DesignError, DesignResult};

/// Prefix for Design IR content identifiers.
pub const CONTENT_ID_PREFIX: &str = "dl1-sha256:";

/// Serialize to canonical JSON bytes.
pub fn canonical_bytes<T: Serialize>(value: &T) -> DesignResult<Vec<u8>> {
    let v = serde_json::to_value(value).map_err(|e| DesignError::Parse(e.to_string()))?;
    let mut out = Vec::new();
    write_value(&v, &mut out)?;
    Ok(out)
}

/// `dl1-sha256:<hex>` of the canonical bytes.
pub fn content_id<T: Serialize>(value: &T) -> DesignResult<String> {
    Ok(content_id_of_bytes(&canonical_bytes(value)?))
}

pub fn content_id_of_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(CONTENT_ID_PREFIX.len() + 64);
    hex.push_str(CONTENT_ID_PREFIX);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn write_value(v: &Value, out: &mut Vec<u8>) -> DesignResult<()> {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.extend_from_slice(i.to_string().as_bytes());
            } else if let Some(u) = n.as_u64() {
                out.extend_from_slice(u.to_string().as_bytes());
            } else {
                let f = n
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .ok_or_else(|| DesignError::NonFinite("canonical number".into()))?;
                let f = if f == 0.0 { 0.0 } else { f };
                if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    out.extend_from_slice(format!("{}", f as i64).as_bytes());
                } else {
                    out.extend_from_slice(format!("{f}").as_bytes());
                }
            }
        }
        Value::String(s) => {
            let quoted =
                serde_json::to_string(s).map_err(|e| DesignError::Parse(e.to_string()))?;
            out.extend_from_slice(quoted.as_bytes());
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_value(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                let quoted =
                    serde_json::to_string(k).map_err(|e| DesignError::Parse(e.to_string()))?;
                out.extend_from_slice(quoted.as_bytes());
                out.push(b':');
                write_value(&map[*k], out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// Serialize/deserialize a `u64` as a decimal string so JavaScript consumers
/// do not lose precision above 2^53.
pub mod u64_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Text(String),
            Number(u64),
        }
        match Repr::deserialize(d)? {
            Repr::Text(t) => t.parse().map_err(serde::de::Error::custom),
            Repr::Number(n) => Ok(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_order_does_not_change_bytes() {
        let a = json!({"b": 1, "a": {"y": 2.5, "x": [1, 2]}});
        let b = json!({"a": {"x": [1, 2], "y": 2.5}, "b": 1});
        assert_eq!(canonical_bytes(&a).unwrap(), canonical_bytes(&b).unwrap());
        assert_eq!(
            String::from_utf8(canonical_bytes(&a).unwrap()).unwrap(),
            r#"{"a":{"x":[1,2],"y":2.5},"b":1}"#
        );
    }

    #[test]
    fn negative_zero_and_integral_floats_normalize() {
        assert_eq!(canonical_bytes(&json!(-0.0)).unwrap(), b"0");
        assert_eq!(canonical_bytes(&json!(4.0)).unwrap(), b"4");
    }
}
