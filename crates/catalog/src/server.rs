//! LXserver 接口。

use std::sync::Arc;

use model::{LyricText, MusicPlatform, Playlist, Quality, ServerUrl, Song, UserLists};
use net::{Body, Http, NetError, Request, Response};
use serde_json::{Value, json};
use store::{Account, Store};

use crate::{
    Board, CatalogError, MAX_HOT_SEARCHES, MAX_SUGGESTIONS, PlaylistPage, has_more,
    read::{items, number, query, scalar, text},
};

/// 有的服务器按 `User-Agent` 放行，与旧版保持一致。
const USER_AGENT: &str = "okhttp/4.9.0";
/// 歌单可能很大。
const MAX_LISTS_BYTES: usize = 64 * 1024 * 1024;
const NEEDS_SIGN_IN: u16 = 401;

pub struct LxServer {
    store: Arc<Store>,
    http: Http,
    address: ServerUrl,
}

/// 检查服务器能否使用，返回可以保存的账号。没有用户名或密码时只使用公共功能。
pub async fn sign_in(http: &Http, account: &Account) -> Result<Account, CatalogError> {
    let address = ServerUrl::parse(&account.server_url).ok_or(CatalogError::NotConfigured)?;
    let mut account = Account { server_url: address.as_str().to_owned(), ..account.clone() };
    if account.username.is_empty() || account.password.is_empty() {
        http.get(&request(&address, "api/music/songList/tags?source=wy")).await?.into_success()?;
    } else {
        account.token = token(http, &address, &account).await?;
    }
    Ok(account)
}

async fn token(http: &Http, address: &ServerUrl, account: &Account) -> Result<String, CatalogError> {
    let body = json!({ "username": account.username, "password": account.password });
    let reply = http.post(&request(address, "api/user/login"), Body::json(body.to_string())).await?;
    let reply = parse(&reply.into_success()?)?;
    if reply["success"].as_bool() != Some(true) {
        let message = text(&reply, &["message"]);
        return Err(CatalogError::SignInRejected(Some(message).filter(|message| !message.trim().is_empty())));
    }
    Ok(text(&reply, &["token"]))
}

fn request(address: &ServerUrl, path: &str) -> Request {
    Request::new(format!("{}{path}", address.as_str())).header("User-Agent", USER_AGENT)
}

fn parse(response: &Response) -> Result<Value, CatalogError> {
    serde_json::from_slice(&response.body).map_err(|_| CatalogError::InvalidResponse)
}

impl LxServer {
    pub(crate) fn new(store: Arc<Store>, http: Http, address: ServerUrl) -> Self {
        Self { store, http, address }
    }

    /// 服务器地址，以 `/` 结尾。
    pub fn address(&self) -> &str {
        self.address.as_str()
    }

    /// 请求播放地址，可能是相对于 [`Self::address`] 的路径。
    pub async fn music_url(&self, song: &Song, quality: Quality) -> Result<String, CatalogError> {
        let mut info = json!({
            "source": song.source().unwrap_or_default(),
            "songmid": song.songmid().unwrap_or_default(),
        });
        if let Some(name) = song.name() {
            info["name"] = Value::from(name);
        }
        let body = json!({ "songInfo": info, "quality": quality.code() });
        let reply = self.send_signed("api/music/url", Some(body.to_string())).await?;
        let address = text(&parse(&reply)?, &["url"]);
        if address.is_empty() { Err(CatalogError::NoAddress) } else { Ok(address) }
    }

    pub async fn user_lists(&self) -> Result<UserLists, CatalogError> {
        let reply = self.send_signed("api/user/list", None).await?;
        serde_json::from_slice(&reply.body).map_err(|_| CatalogError::InvalidResponse)
    }

    /// 整体替换服务器上的歌单，应以刚读取的内容为基础修改。
    pub async fn save_user_lists(&self, lists: &UserLists) -> Result<(), CatalogError> {
        let body = serde_json::to_string(lists).map_err(|_| CatalogError::InvalidResponse)?;
        self.send_signed("api/user/list", Some(body)).await.map(|_| ())
    }

    pub(crate) async fn lyric(&self, song: &Song) -> Result<LyricText, CatalogError> {
        let raw = Value::Object(song.as_json().clone());
        let field = |name: &str| text(&raw, &[name]);
        let fields = [
            ("source", song.source().unwrap_or_default().into_owned()),
            ("songmid", song.songmid().unwrap_or_default().into_owned()),
            ("songId", field("songId")),
            ("name", song.name().unwrap_or_default().into_owned()),
            ("singer", song.singer().unwrap_or_default().into_owned()),
            ("hash", field("hash")),
            ("interval", song.duration_text().unwrap_or_default().into_owned()),
            ("copyrightId", field("copyrightId")),
            ("albumId", field("albumId")),
            ("lrcUrl", field("lrcUrl")),
            ("mrcUrl", field("mrcUrl")),
            ("trcUrl", field("trcUrl")),
        ];
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .filter(|(_, value)| !value.trim().is_empty())
            .collect();
        let reply = self.send_signed(&format!("api/music/lyric?{}", query(&pairs)), None).await?;
        parse(&reply)?.as_object().map(LyricText::from_json).ok_or(CatalogError::InvalidResponse)
    }

    pub(crate) async fn search(
        &self,
        platform: MusicPlatform,
        keyword: &str,
        page: u32,
        limit: u32,
    ) -> Result<Vec<Song>, CatalogError> {
        let (page, limit) = (page.to_string(), limit.to_string());
        let pairs = [("name", keyword), ("source", platform.code()), ("page", &page), ("limit", &limit)];
        let reply = self.get("api/music/search", &pairs).await?;
        Ok(songs(reply.as_array().ok_or(CatalogError::InvalidResponse)?))
    }

    pub(crate) async fn hot_searches(&self, platform: MusicPlatform) -> Result<Vec<String>, CatalogError> {
        let reply = self.get("api/music/hotSearch", &[("source", platform.code())]).await?;
        Ok(words(items(&reply["list"]), MAX_HOT_SEARCHES))
    }

    pub(crate) async fn suggest(&self, platform: MusicPlatform, keyword: &str) -> Result<Vec<String>, CatalogError> {
        let reply = self.get("api/music/tipSearch", &[("name", keyword), ("source", platform.code())]).await?;
        let list = reply.as_array().or_else(|| reply.get("list")?.as_array());
        Ok(words(list.ok_or(CatalogError::InvalidResponse)?, MAX_SUGGESTIONS))
    }

    pub(crate) async fn boards(&self, platform: MusicPlatform) -> Result<Vec<Board>, CatalogError> {
        let reply = self.get("api/music/leaderboard/boards", &[("source", platform.code())]).await?;
        let boards =
            items(&reply["list"]).iter().map(|item| Board { id: scalar(&item["id"]), name: scalar(&item["name"]) });
        Ok(boards.filter(|board| !board.id.is_empty()).collect())
    }

    pub(crate) async fn board_songs(&self, platform: MusicPlatform, id: &str) -> Result<Vec<Song>, CatalogError> {
        let pairs = [("source", platform.code()), ("bangid", id), ("page", "1")];
        let mut reply = self.get("api/music/leaderboard/list", &pairs).await?;
        for item in reply["list"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
            if item.get("source").is_none_or(|source| scalar(source).is_empty()) {
                item.insert("source".to_owned(), Value::from(platform.code()));
            }
        }
        Ok(songs(items(&reply["list"])))
    }

    pub(crate) async fn playlists(&self, platform: MusicPlatform, page: u32) -> Result<PlaylistPage, CatalogError> {
        let page_text = page.to_string();
        let pairs = [("source", platform.code()), ("tagId", ""), ("sortId", "hot"), ("page", &page_text)];
        let reply = self.get("api/music/songList/list", &pairs).await?;
        let list = reply["list"].as_array().ok_or(CatalogError::InvalidResponse)?;
        let playlists: Vec<Playlist> =
            list.iter().filter_map(Value::as_object).cloned().filter_map(Playlist::from_json).collect();
        let has_more = has_more(page, number(&reply, &["limit"]), number(&reply, &["total"]), playlists.len());
        Ok(PlaylistPage { playlists, has_more })
    }

    pub(crate) async fn playlist_detail(
        &self,
        platform: MusicPlatform,
        id: &str,
        page: u32,
    ) -> Result<Playlist, CatalogError> {
        let page = page.to_string();
        let pairs = [("source", platform.code()), ("id", id), ("page", &page)];
        let reply = self.get("api/music/songList/detail", &pairs).await?;
        let Value::Object(raw) = reply else { return Err(CatalogError::InvalidResponse) };
        Playlist::from_json(raw).ok_or(CatalogError::InvalidResponse)
    }

    /// 公共接口，不携带账号。
    async fn get(&self, path: &str, pairs: &[(&str, &str)]) -> Result<Value, CatalogError> {
        let request = request(&self.address, &format!("{path}?{}", query(pairs)));
        parse(&self.http.get(&request).await?.into_success()?)
    }

    /// 需要账号的接口，有 `body` 时用 `POST`。登录过期时重新登录并重试一次。
    async fn send_signed(&self, path: &str, body: Option<String>) -> Result<Response, CatalogError> {
        let mut account = self.store.credentials().account()?;
        let can_sign_in = !account.username.is_empty() && !account.password.is_empty();
        if account.token.is_empty() && can_sign_in {
            self.refresh(&mut account).await?;
        }
        let response = self.send(path, &account, body.clone()).await?;
        if response.status == NEEDS_SIGN_IN && can_sign_in {
            self.refresh(&mut account).await?;
            return Ok(self.send(path, &account, body).await?.into_success()?);
        }
        Ok(response.into_success()?)
    }

    async fn send(&self, path: &str, account: &Account, body: Option<String>) -> Result<Response, NetError> {
        let request = request(&self.address, path)
            .header("x-user-name", &account.username)
            .header("x-user-password", &account.password)
            .header("x-user-token", &account.token)
            .max_bytes(MAX_LISTS_BYTES);
        match body {
            Some(body) => self.http.post(&request, Body::json(body)).await,
            None => self.http.get(&request).await,
        }
    }

    async fn refresh(&self, account: &mut Account) -> Result<(), CatalogError> {
        let old = account.clone();
        account.token = token(&self.http, &self.address, account).await?;
        // 登录期间用户可能已退出或换了账号，那时不能写回
        if self.store.credentials().account()? == old {
            self.store.credentials().save_account(account)?;
        }
        Ok(())
    }
}

fn words(list: &[Value], limit: usize) -> Vec<String> {
    list.iter().filter_map(Value::as_str).take(limit).map(str::to_owned).collect()
}

fn songs(list: &[Value]) -> Vec<Song> {
    list.iter().filter_map(Value::as_object).cloned().map(Song::from_json).collect()
}
