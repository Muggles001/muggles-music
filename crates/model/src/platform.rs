/// 支持的音乐平台。代号与 LX 生态一致，也用于存储和请求。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MusicPlatform {
    Kuwo,
    Kugou,
    Qq,
    Netease,
    Migu,
}

impl MusicPlatform {
    pub const ALL: [Self; 5] = [Self::Kuwo, Self::Kugou, Self::Qq, Self::Netease, Self::Migu];

    pub fn code(self) -> &'static str {
        match self {
            Self::Kuwo => "kw",
            Self::Kugou => "kg",
            Self::Qq => "tx",
            Self::Netease => "wy",
            Self::Migu => "mg",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|platform| platform.code() == code.trim())
    }
}
