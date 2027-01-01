/// 用户可选的音质，从低到高排列。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quality {
    K128,
    #[default]
    K320,
    Lossless,
}

impl Quality {
    pub fn code(self) -> &'static str {
        match self {
            Self::K128 => "128k",
            Self::K320 => "320k",
            Self::Lossless => "flac",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        [Self::K128, Self::K320, Self::Lossless].into_iter().find(|quality| quality.code() == code)
    }

    /// 从本音质开始逐级降低。
    pub fn fallback_order(self) -> &'static [Self] {
        match self {
            Self::Lossless => &[Self::Lossless, Self::K320, Self::K128],
            Self::K320 => &[Self::K320, Self::K128],
            Self::K128 => &[Self::K128],
        }
    }

    /// 在歌曲声明的音质中选一个代号：先逐级降低，都没有时用声明的第一个。
    /// 歌曲没有声明音质时直接使用本音质。
    pub fn choose<'a>(self, declared: impl IntoIterator<Item = &'a str>) -> String {
        let declared: Vec<String> = declared.into_iter().filter_map(normalize).collect();
        self.fallback_order()
            .iter()
            .map(|quality| quality.code())
            .find(|code| declared.iter().any(|item| item == code))
            .or(declared.first().map(String::as_str))
            .unwrap_or(self.code())
            .to_owned()
    }
}

fn normalize(code: &str) -> Option<String> {
    let code = code.trim().to_ascii_lowercase();
    match code.as_str() {
        "" => None,
        "lossless" => Some("flac".to_owned()),
        "320" | "320000" => Some("320k".to_owned()),
        "128" | "128000" => Some("128k".to_owned()),
        _ => Some(code),
    }
}
