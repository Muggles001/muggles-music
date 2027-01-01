//! 为一首歌找出可以播放的地址。

mod address;
mod matching;

use std::{
    collections::VecDeque,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

use catalog::{Catalog, CatalogError};
use model::{MusicPlatform, Quality, Song};
use source::{SourceError, Sources};

pub(crate) use self::matching::duration_seconds;
use crate::PlayerError;

const SEARCH_LIMIT: u32 = 8;
const MAX_REMEMBERED: usize = 128;

/// 查找地址需要的外部能力，测试时可以替换。
pub(crate) trait Lookup: Send + Sync + 'static {
    /// LXserver 的地址，直连模式为空。
    fn server(&self) -> Option<&str>;
    fn platforms(&self) -> Vec<MusicPlatform>;
    fn server_url(&self, song: &Song, quality: Quality) -> impl Future<Output = Result<String, CatalogError>> + Send;
    fn source_url(
        &self,
        platform: MusicPlatform,
        song: &Song,
        quality: &str,
    ) -> impl Future<Output = Result<String, SourceError>> + Send;
    fn search(
        &self,
        platform: MusicPlatform,
        keyword: &str,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<Song>, CatalogError>> + Send;
}

pub(crate) struct Services {
    pub catalog: Arc<Catalog>,
    pub sources: Arc<Sources>,
}

impl Lookup for Services {
    fn server(&self) -> Option<&str> {
        self.catalog.server().map(|server| server.address())
    }

    fn platforms(&self) -> Vec<MusicPlatform> {
        self.sources.platforms()
    }

    async fn server_url(&self, song: &Song, quality: Quality) -> Result<String, CatalogError> {
        self.catalog.server().ok_or(CatalogError::NotConfigured)?.music_url(song, quality).await
    }

    async fn source_url(&self, platform: MusicPlatform, song: &Song, quality: &str) -> Result<String, SourceError> {
        self.sources.resolve_url(platform, song, quality).await
    }

    async fn search(&self, platform: MusicPlatform, keyword: &str, limit: u32) -> Result<Vec<Song>, CatalogError> {
        self.catalog.search(platform, keyword, 1, limit).await
    }
}

pub(crate) struct Resolver<L> {
    lookup: L,
    /// 本次运行中播放成功过的替代歌曲，最近使用的在末尾。
    replacements: Mutex<VecDeque<(String, Song)>>,
}

/// 一个待尝试的播放地址。
#[derive(Debug)]
pub(crate) struct Address {
    pub url: String,
    /// 地址属于其他平台的同一首歌时，是那首歌。
    pub replacement: Option<Song>,
}

enum Step {
    Server,
    Original(MusicPlatform, String),
    Remembered(Song),
    Search(MusicPlatform),
}

/// 依次给出可以尝试的地址。地址打不开时继续取下一个。
pub(crate) struct Candidates<'a, L> {
    resolver: &'a Resolver<L>,
    song: &'a Song,
    quality: Quality,
    steps: VecDeque<Step>,
}

impl<L: Lookup> Resolver<L> {
    pub fn new(lookup: L) -> Self {
        Self { lookup, replacements: Mutex::default() }
    }

    pub fn candidates<'a>(&'a self, song: &'a Song, quality: Quality) -> Candidates<'a, L> {
        let mut steps = VecDeque::new();
        if self.lookup.server().is_some() {
            steps.push_back(Step::Server);
        } else {
            let platforms = self.lookup.platforms();
            let original = song.platform();
            if let Some(platform) = original.filter(|platform| platforms.contains(platform)) {
                let best = quality.choose(song.declared_qualities());
                let lower = quality.fallback_order().iter().map(|quality| quality.code());
                let lower = lower.skip_while(|code| Quality::from_code(&best).is_some_and(|best| best.code() != *code));
                let lower = lower.filter(|code| *code != best).map(str::to_owned).collect::<Vec<_>>();
                steps.push_back(Step::Original(platform, best));
                steps.extend(lower.into_iter().map(|code| Step::Original(platform, code)));
            }
            steps.extend(self.recall(song).map(Step::Remembered));
            steps.extend(platforms.into_iter().filter(|platform| Some(*platform) != original).map(Step::Search));
        }
        Candidates { resolver: self, song, quality, steps }
    }

    /// 替代歌曲播放成功，下次直接使用。
    pub fn remember(&self, song: &Song, replacement: Song) {
        let mut saved = self.replacements.lock().unwrap_or_else(PoisonError::into_inner);
        let key = key(song);
        saved.retain(|(saved, _)| *saved != key);
        if saved.len() >= MAX_REMEMBERED {
            saved.pop_front();
        }
        saved.push_back((key, replacement));
    }

    /// 取出并移除：播放成功后会重新记住，失败则不再使用。
    fn recall(&self, song: &Song) -> Option<Song> {
        let mut saved = self.replacements.lock().unwrap_or_else(PoisonError::into_inner);
        let key = key(song);
        let index = saved.iter().position(|(saved, _)| *saved == key)?;
        saved.remove(index).map(|(_, song)| song)
    }
}

fn key(song: &Song) -> String {
    format!("{}:{}", song.source().unwrap_or_default(), song.songmid().unwrap_or_default())
}

impl<L: Lookup> Candidates<'_, L> {
    /// 全部试过后返回 [`PlayerError::Unavailable`]；没有音源或登录失效等需要用户处理的问题立即返回。
    pub async fn next(&mut self) -> Result<Address, PlayerError> {
        while let Some(step) = self.steps.pop_front() {
            match self.try_step(step).await {
                Ok(Some(address)) => return Ok(address),
                Ok(None) => {}
                Err(PlayerError::Source(error @ (SourceError::NotImported | SourceError::Stopped))) => {
                    return Err(error.into());
                }
                // LXserver 没有后续步骤，原样说明原因
                Err(error) if self.steps.is_empty() && self.resolver.lookup.server().is_some() => return Err(error),
                Err(error) => log::info!("换下一个播放地址: {error}"),
            }
        }
        Err(PlayerError::Unavailable)
    }

    async fn try_step(&self, step: Step) -> Result<Option<Address>, PlayerError> {
        let lookup = &self.resolver.lookup;
        match step {
            Step::Server => {
                let url = lookup.server_url(self.song, self.quality).await?;
                let server = lookup.server().unwrap_or_default();
                Ok(address::from_server(&url, server).map(|url| Address { url, replacement: None }))
            }
            Step::Original(platform, quality) => {
                let url = lookup.source_url(platform, self.song, &quality).await?;
                Ok(address::direct(&url).map(|url| Address { url, replacement: None }))
            }
            Step::Remembered(song) => self.replace_with(song).await,
            Step::Search(platform) => {
                let keyword = matching::search_keyword(self.song);
                if keyword.is_empty() {
                    return Ok(None);
                }
                let found = lookup.search(platform, &keyword, SEARCH_LIMIT).await?;
                match matching::best_match(self.song, &found) {
                    Some(song) => self.replace_with(song.clone()).await,
                    None => Ok(None),
                }
            }
        }
    }

    async fn replace_with(&self, song: Song) -> Result<Option<Address>, PlayerError> {
        let Some(platform) = song.platform() else { return Ok(None) };
        let quality = self.quality.choose(song.declared_qualities());
        let url = self.resolver.lookup.source_url(platform, &song, &quality).await?;
        Ok(address::direct(&url).map(|url| Address { url, replacement: Some(song) }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use serde_json::json;

    use super::*;

    /// 按“平台 编号 音质”给出地址，没有列出的都失败。
    #[derive(Default)]
    pub(crate) struct Fake {
        pub server: Option<String>,
        pub platforms: Vec<MusicPlatform>,
        pub urls: Mutex<Vec<(String, String)>>,
        pub found: Vec<Song>,
        pub log: Mutex<Vec<String>>,
        pub not_imported: bool,
    }

    impl Fake {
        fn answer(&self, call: String) -> Option<String> {
            let urls = self.urls.lock().unwrap();
            let url = urls.iter().find(|(known, _)| *known == call).map(|(_, url)| url.clone());
            self.log.lock().unwrap().push(call);
            url
        }

        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut self.log.lock().unwrap())
        }
    }

    impl Lookup for Fake {
        fn server(&self) -> Option<&str> {
            self.server.as_deref()
        }

        fn platforms(&self) -> Vec<MusicPlatform> {
            self.platforms.clone()
        }

        async fn server_url(&self, song: &Song, quality: Quality) -> Result<String, CatalogError> {
            self.answer(format!("server {} {}", song.songmid().unwrap(), quality.code())).ok_or(CatalogError::NoAddress)
        }

        async fn source_url(&self, platform: MusicPlatform, song: &Song, quality: &str) -> Result<String, SourceError> {
            if self.not_imported {
                return Err(SourceError::NotImported);
            }
            self.answer(format!("{} {} {quality}", platform.code(), song.songmid().unwrap()))
                .ok_or(SourceError::NoAddress)
        }

        async fn search(&self, platform: MusicPlatform, _: &str, limit: u32) -> Result<Vec<Song>, CatalogError> {
            self.log.lock().unwrap().push(format!("search {} {limit}", platform.code()));
            Ok(self.found.iter().filter(|song| song.platform() == Some(platform)).cloned().collect())
        }
    }

    pub(crate) fn song(source: &str, id: &str, qualities: &[&str]) -> Song {
        let types: Vec<_> = qualities.iter().map(|code| json!({ "type": code })).collect();
        serde_json::from_value(json!({
            "name": "纸船", "singer": "阿树", "interval": "03:20", "source": source, "songmid": id, "types": types
        }))
        .unwrap()
    }

    fn urls(known: &[&str]) -> Mutex<Vec<(String, String)>> {
        Mutex::new(
            known
                .iter()
                .map(|call| ((*call).to_owned(), format!("http://cdn.test/{}", call.replace(' ', "-"))))
                .collect(),
        )
    }

    const ALL: [MusicPlatform; 3] = [MusicPlatform::Kuwo, MusicPlatform::Netease, MusicPlatform::Migu];

    async fn all<L: Lookup>(resolver: &Resolver<L>, song: &Song) -> Vec<String> {
        let mut candidates = resolver.candidates(song, Quality::Lossless);
        let mut found = Vec::new();
        while let Ok(address) = candidates.next().await {
            found.push(address.url);
        }
        found
    }

    #[tokio::test]
    async fn original_platform_is_tried_at_every_quality_before_others() {
        let found = vec![song("kw", "k1", &["128k"]), song("mg", "m1", &[])];
        let urls = urls(&["wy 1 128k", "kw k1 128k", "mg m1 flac"]);
        let resolver = Resolver::new(Fake { platforms: ALL.into(), urls, found, ..Fake::default() });
        let addresses = all(&resolver, &song("wy", "1", &["320k", "128k"])).await;
        assert_eq!(addresses, ["wy-1-128k", "kw-k1-128k", "mg-m1-flac"].map(|path| format!("http://cdn.test/{path}")));
        let expected =
            ["wy 1 320k", "wy 1 128k", "search kw 8", "kw k1 128k", "search mg 8", "mg m1 flac"].map(str::to_owned);
        assert_eq!(resolver.lookup.calls(), expected);
    }

    #[tokio::test]
    async fn unsupported_original_platform_goes_straight_to_others() {
        let found = vec![song("kw", "k1", &[])];
        let resolver =
            Resolver::new(Fake { platforms: ALL.into(), urls: urls(&["kw k1 flac"]), found, ..Fake::default() });
        let original = song("tx", "1", &[]);
        assert_eq!(all(&resolver, &original).await.len(), 1);
        assert_eq!(resolver.lookup.calls()[0], "search kw 8");
    }

    #[tokio::test]
    async fn a_working_replacement_is_reused_until_it_fails() {
        let replacement = song("kw", "k1", &[]);
        let resolver = Resolver::new(Fake { platforms: ALL.into(), urls: urls(&["kw k1 flac"]), ..Fake::default() });
        let original = song("tx", "1", &[]);
        resolver.remember(&original, replacement.clone());
        let address = resolver.candidates(&original, Quality::Lossless).next().await.unwrap();
        assert_eq!(address.replacement, Some(replacement));
        assert_eq!(resolver.lookup.calls(), ["kw k1 flac"]);
        // 没有再次记住，说明那个地址没能播放
        assert!(all(&resolver, &original).await.is_empty());
        assert_eq!(resolver.lookup.calls()[0], "search kw 8");
    }

    #[tokio::test]
    async fn server_mode_only_asks_the_server() {
        let server = Some("http://192.168.1.20:9527/".to_owned());
        let urls = Mutex::new(vec![("server 1 flac".to_owned(), "/media/1.flac".to_owned())]);
        let resolver = Resolver::new(Fake { server, platforms: ALL.into(), urls, ..Fake::default() });
        assert_eq!(all(&resolver, &song("wy", "1", &[])).await, ["http://192.168.1.20:9527/media/1.flac"]);
        let missing = song("wy", "2", &[]);
        let error = resolver.candidates(&missing, Quality::K320).next().await.unwrap_err();
        assert!(matches!(error, PlayerError::Catalog(CatalogError::NoAddress)));
    }

    #[tokio::test]
    async fn a_missing_source_is_reported_immediately() {
        let resolver = Resolver::new(Fake { platforms: ALL.into(), not_imported: true, ..Fake::default() });
        let error = resolver.candidates(&song("wy", "1", &[]), Quality::K320).next().await.unwrap_err();
        assert!(matches!(error, PlayerError::Source(SourceError::NotImported)));
        assert!(resolver.lookup.calls().is_empty());
    }
}
