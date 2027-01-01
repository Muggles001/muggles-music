//! 搜索、榜单、歌单、歌词和封面。数据来自 LXserver 或直接来自各音乐平台，调用方不需要区分。
#![forbid(unsafe_code)]

mod artwork;
mod client;
mod direct;
mod error;
mod read;
mod server;

use std::sync::Arc;

use model::{BackendMode, LyricText, MusicPlatform, Picture, Playlist, ServerUrl, Song};
use net::Http;
use store::Store;

use artwork::Artwork;
use client::Client;
use direct::Direct;
pub use error::CatalogError;
pub use server::{LxServer, sign_in};

const MAX_HOT_SEARCHES: usize = 10;
const MAX_SUGGESTIONS: usize = 8;

pub struct Catalog {
    backend: Backend,
    /// 两种后端都用它按歌名补充歌词和封面。
    client: Client,
    artwork: Artwork,
}

enum Backend {
    Server(LxServer),
    Direct(Direct),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Board {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaylistPage {
    pub playlists: Vec<Playlist>,
    pub has_more: bool,
}

/// 按歌名在网易云找到的资料，没有的部分为空。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SongMatch {
    pub singer: String,
    pub cover_url: String,
    pub lyric: LyricText,
}

impl Catalog {
    /// 按已保存的后端模式建立。切换模式或修改服务器地址后需要重新建立。
    pub fn connect(store: Arc<Store>, http: Http) -> Result<Self, CatalogError> {
        let client = Client::live(http.clone());
        let artwork = Artwork::new(http.clone(), store.artwork_cache());
        let backend = match store.credentials().backend_mode()?.ok_or(CatalogError::NotConfigured)? {
            BackendMode::DirectSource => Backend::Direct(Direct::new(client.clone())),
            BackendMode::LxServer => {
                let address = ServerUrl::parse(&store.credentials().account()?.server_url);
                Backend::Server(LxServer::new(store, http, address.ok_or(CatalogError::NotConfigured)?))
            }
        };
        Ok(Self { backend, client, artwork })
    }

    /// 只有服务器才有的操作：播放地址和云端歌单。直连时返回 `None`。
    pub fn server(&self) -> Option<&LxServer> {
        match &self.backend {
            Backend::Server(server) => Some(server),
            Backend::Direct(_) => None,
        }
    }

    /// `page` 从 1 开始。
    pub async fn search(
        &self,
        platform: MusicPlatform,
        keyword: &str,
        page: u32,
        limit: u32,
    ) -> Result<Vec<Song>, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.search(platform, keyword, page, limit).await,
            Backend::Direct(direct) => direct.search(platform, keyword, page, limit).await,
        }
    }

    pub async fn hot_searches(&self, platform: MusicPlatform) -> Result<Vec<String>, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.hot_searches(platform).await,
            Backend::Direct(_) => Ok(direct::HOT_SEARCHES.map(str::to_owned).into()),
        }
    }

    /// 直连时各平台没有提供建议，总是返回空列表。
    pub async fn suggest(&self, platform: MusicPlatform, keyword: &str) -> Result<Vec<String>, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.suggest(platform, keyword).await,
            Backend::Direct(_) => Ok(Vec::new()),
        }
    }

    pub async fn boards(&self, platform: MusicPlatform) -> Result<Vec<Board>, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.boards(platform).await,
            Backend::Direct(_) => Ok(direct::boards(platform)),
        }
    }

    pub async fn board_songs(&self, platform: MusicPlatform, board_id: &str) -> Result<Vec<Song>, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.board_songs(platform, board_id).await,
            Backend::Direct(direct) => direct.board_songs(platform, board_id).await,
        }
    }

    /// 歌单广场，按热度排列。`page` 从 1 开始。
    pub async fn playlists(&self, platform: MusicPlatform, page: u32) -> Result<PlaylistPage, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.playlists(platform, page).await,
            Backend::Direct(direct) => direct.playlists(platform, page).await,
        }
    }

    pub async fn playlist_detail(
        &self,
        platform: MusicPlatform,
        id: &str,
        page: u32,
    ) -> Result<Playlist, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.playlist_detail(platform, id, page).await,
            Backend::Direct(direct) => direct.playlist_detail(platform, id, page).await,
        }
    }

    /// 没有歌词时各部分都为空。
    pub async fn lyric(&self, song: &Song) -> Result<LyricText, CatalogError> {
        match &self.backend {
            Backend::Server(server) => server.lyric(song).await,
            Backend::Direct(direct) => direct.lyric(song).await,
        }
    }

    /// 按歌名补充资料。`name` 可以是“歌手 - 歌名”，也可以带文件后缀。
    pub async fn find_by_name(&self, name: &str) -> Result<Option<SongMatch>, CatalogError> {
        direct::netease::find_by_name(&self.client, name).await
    }

    /// 读取封面，取正中的正方形，边长不超过 `size`。下载过的会留在本机，不必每次联网。
    pub async fn artwork(&self, url: &str, size: u32) -> Result<Picture, CatalogError> {
        self.artwork.load(url, size).await
    }
}

/// 来源没有给出总数时，按本页是否装满判断。
fn has_more(page: u32, limit: i64, total: i64, count: usize) -> bool {
    const DEFAULT_PAGE_SIZE: usize = 20;
    match usize::try_from(limit) {
        Ok(limit @ 1..) if total <= 0 => count >= limit,
        Ok(1..) => i64::from(page) * limit < total,
        _ => count >= DEFAULT_PAGE_SIZE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_uses_the_total_when_known_and_the_page_size_otherwise() {
        assert!(has_more(1, 30, 31, 0) && !has_more(2, 30, 60, 30));
        assert!(has_more(1, 30, 0, 30) && !has_more(1, 30, 0, 29));
        assert!(has_more(1, 0, 0, 20) && !has_more(1, 0, 500, 19));
    }
}
