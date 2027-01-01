use std::{collections::HashMap, fs, io, path::Path};

use roxmltree::{Document, Node};

use crate::database::with_suffix;

enum Value {
    Text(String),
    Boolean(bool),
    Long(i64),
    Other,
}

/// 安卓 `SharedPreferences` 的 XML 文件。类型不符的值视为没有，与旧版的处理一致。
#[derive(Default)]
pub(super) struct Prefs(HashMap<String, Value>);

impl Prefs {
    /// 文件不存在或内容损坏时为空。
    pub fn read(path: &Path) -> io::Result<Self> {
        // 安卓先把旧内容改名为 .bak 再写新文件；它还在就说明写入中断，应以它为准
        let backup = with_suffix(path, ".bak");
        let bytes = match fs::read(if backup.exists() { &backup } else { path }) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(document) = Document::parse(&text) else {
            log::warn!("旧设置文件损坏，按默认值处理");
            return Ok(Self::default());
        };
        let entries = document.root_element().children().filter(Node::is_element);
        Ok(Self(entries.filter_map(|node| Some((node.attribute("name")?.to_owned(), value(&node)))).collect()))
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    pub fn string(&self, key: &str) -> Option<&str> {
        match self.0.get(key)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn boolean(&self, key: &str) -> Option<bool> {
        match self.0.get(key)? {
            Value::Boolean(flag) => Some(*flag),
            _ => None,
        }
    }

    pub fn longs(&self) -> impl Iterator<Item = (&str, i64)> {
        self.0.iter().filter_map(|(key, value)| match value {
            Value::Long(number) => Some((key.as_str(), *number)),
            _ => None,
        })
    }
}

fn value(node: &Node<'_, '_>) -> Value {
    let attribute = node.attribute("value");
    let parsed = match node.tag_name().name() {
        "string" => {
            Some(Value::Text(node.descendants().filter(Node::is_text).filter_map(|text| text.text()).collect()))
        }
        "boolean" => attribute.and_then(|text| text.parse().ok()).map(Value::Boolean),
        "long" => attribute.and_then(|text| text.parse().ok()).map(Value::Long),
        _ => None,
    };
    parsed.unwrap_or(Value::Other)
}
