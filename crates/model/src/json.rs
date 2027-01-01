use std::borrow::Cow;

use serde_json::{Map, Value};

pub(crate) type Object = Map<String, Value>;

/// 各平台会把同一字段写成数字或字符串，旧版读取时两者等价。
pub(crate) fn scalar<'a>(object: &'a Object, key: &str) -> Option<Cow<'a, str>> {
    match object.get(key)? {
        Value::String(text) => Some(Cow::Borrowed(text)),
        Value::Number(number) => Some(Cow::Owned(number.to_string())),
        Value::Bool(flag) => Some(Cow::Owned(flag.to_string())),
        _ => None,
    }
}

/// 按顺序取第一个非空白的字段。
pub(crate) fn first_text<'a>(object: &'a Object, keys: &[&str]) -> Option<Cow<'a, str>> {
    keys.iter().filter_map(|key| scalar(object, key)).find(|text| !text.trim().is_empty())
}

pub(crate) fn child<'a>(object: &'a Object, key: &str) -> Option<&'a Object> {
    object.get(key)?.as_object()
}
