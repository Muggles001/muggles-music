//! 直接访问各音乐平台。每个平台一个文件，在这里登记。

mod krc;
mod kugou;
mod kuwo;
mod migu;
pub(crate) mod netease;
mod qq;

use model::{LyricText, MusicPlatform, Playlist, Song};

use crate::{Board, CatalogError, PlaylistPage, client::Client, read::bare_id};

/// 平台没有统一的热搜接口，使用固定的推荐词。
pub(crate) const HOT_SEARCHES: [&str; 8] =
    ["周杰伦", "林俊杰", "陈奕迅", "五月天", "邓紫棋", "孙燕姿", "薛之谦", "Taylor Swift"];

pub(crate) struct Direct {
    client: Client,
}

/// 各平台的固定榜单：平台内的编号和名称。
type Boards = &'static [(&'static str, &'static str)];

pub(crate) fn boards(platform: MusicPlatform) -> Vec<Board> {
    let boards: Boards = match platform {
        MusicPlatform::Kuwo => kuwo::BOARDS,
        MusicPlatform::Kugou => kugou::BOARDS,
        MusicPlatform::Qq => qq::BOARDS,
        MusicPlatform::Netease => netease::BOARDS,
        MusicPlatform::Migu => migu::BOARDS,
    };
    boards
        .iter()
        .map(|(id, name)| Board { id: format!("{}__{id}", platform.code()), name: (*name).to_owned() })
        .collect()
}

impl Direct {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    pub async fn search(
        &self,
        platform: MusicPlatform,
        keyword: &str,
        page: u32,
        limit: u32,
    ) -> Result<Vec<Song>, CatalogError> {
        let client = &self.client;
        match platform {
            MusicPlatform::Kuwo => kuwo::search(client, keyword, page, limit).await,
            MusicPlatform::Kugou => kugou::search(client, keyword, page, limit).await,
            MusicPlatform::Qq => qq::search(client, keyword, page, limit).await,
            MusicPlatform::Netease => netease::search(client, keyword, page, limit).await,
            MusicPlatform::Migu => migu::search(client, keyword, page, limit).await,
        }
    }

    pub async fn board_songs(&self, platform: MusicPlatform, board_id: &str) -> Result<Vec<Song>, CatalogError> {
        let (client, id) = (&self.client, bare_id(board_id));
        match platform {
            MusicPlatform::Kuwo => kuwo::board_songs(client, id).await,
            MusicPlatform::Kugou => kugou::board_songs(client, id).await,
            MusicPlatform::Qq => qq::board_songs(client, id).await,
            MusicPlatform::Netease => netease::board_songs(client, id).await,
            MusicPlatform::Migu => migu::board_songs(client, id).await,
        }
    }

    pub async fn playlists(&self, platform: MusicPlatform, page: u32) -> Result<PlaylistPage, CatalogError> {
        let client = &self.client;
        match platform {
            MusicPlatform::Kuwo => kuwo::playlists(client, page).await,
            MusicPlatform::Kugou => kugou::playlists(client, page).await,
            MusicPlatform::Qq => qq::playlists(client, page).await,
            MusicPlatform::Netease => netease::playlists(client, page).await,
            MusicPlatform::Migu => migu::playlists(client, page).await,
        }
    }

    pub async fn playlist_detail(
        &self,
        platform: MusicPlatform,
        id: &str,
        page: u32,
    ) -> Result<Playlist, CatalogError> {
        let client = &self.client;
        let playlist = match platform {
            MusicPlatform::Kuwo => kuwo::playlist_detail(client, bare_id(id), page).await,
            MusicPlatform::Kugou => kugou::playlist_detail(client, id).await,
            MusicPlatform::Qq => qq::playlist_detail(client, bare_id(id)).await,
            MusicPlatform::Netease => netease::playlist_detail(client, bare_id(id)).await,
            MusicPlatform::Migu => migu::playlist_detail(client, bare_id(id), page).await,
        }?;
        playlist.ok_or(CatalogError::InvalidResponse)
    }

    pub async fn lyric(&self, song: &Song) -> Result<LyricText, CatalogError> {
        let client = &self.client;
        match song.platform() {
            Some(MusicPlatform::Kuwo) => kuwo::lyric(client, song).await,
            Some(MusicPlatform::Kugou) => kugou::lyric(client, song).await,
            Some(MusicPlatform::Qq) => qq::lyric(client, song).await,
            Some(MusicPlatform::Netease) => netease::lyric(client, song).await,
            Some(MusicPlatform::Migu) => migu::lyric(client, song).await,
            None => Ok(LyricText::default()),
        }
    }
}
