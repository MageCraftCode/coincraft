//! Small serde helpers shared by request bodies.

/// Absent field ⇒ None; `null` ⇒ Some(None); value ⇒ Some(Some(v)). Use with `#[serde(default)]`.
pub fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(d).map(Some)
}

/// A `double_option` field that may be absent but not `null`: `null` ⇒ 400 `bad_request`.
pub fn present<T>(f: Option<Option<T>>) -> Result<Option<T>, crate::error::AppError> {
    match f {
        Some(None) => Err(crate::error::AppError::Validation("bad_request")),
        Some(v) => Ok(v),
        None => Ok(None),
    }
}
