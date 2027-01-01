//! 当前歌曲的封面和配色。

use std::sync::Arc;

use catalog::Catalog;
use model::{Picture, Song};
use player::{LyricsState, LyricsStatus};
use tokio::sync::watch;
use visual::Palette;

/// 唱片上封面的直径，单位为像素。
const SIZE: u32 = 564;

#[derive(Clone, Debug)]
pub(crate) struct Cover {
    pub picture: Option<Arc<Picture>>,
    pub palette: Palette,
}

impl Cover {
    fn none() -> Self {
        Self { picture: None, palette: Palette::default() }
    }
}

/// 应该显示哪张封面。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Wanted {
    /// 歌曲没有封面，要等按歌名查找的结果。
    Unknown,
    None,
    Url(String),
}

fn wanted(state: &LyricsState) -> Wanted {
    let is_web = |url: &&str| url.starts_with("http") || url.starts_with("//");
    let own = state.song.as_ref().and_then(Song::cover_url);
    match own.as_deref().filter(is_web).or(state.cover_url.as_deref().filter(is_web)) {
        Some(url) => Wanted::Url(url.to_owned()),
        None if matches!(state.status, LyricsStatus::Loading) => Wanted::Unknown,
        None => Wanted::None,
    }
}

/// 换歌时取得新的封面，直到播放器或界面关闭。
pub(crate) async fn follow(
    catalog: Arc<Catalog>,
    mut songs: watch::Receiver<LyricsState>,
    covers: watch::Sender<Option<Cover>>,
) {
    let mut shown = Wanted::Unknown;
    loop {
        let next = wanted(&songs.borrow_and_update());
        if next != shown && next != Wanted::Unknown {
            let load = async {
                match &next {
                    Wanted::Url(url) => load(&catalog, url).await,
                    _ => Cover::none(),
                }
            };
            // 下载期间又换了歌，就不再需要这张
            tokio::select! {
                cover = load => {
                    covers.send_replace(Some(cover));
                    shown = next;
                }
                changed = songs.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    continue;
                }
            }
        }
        tokio::select! {
            changed = songs.changed() => if changed.is_err() { return },
            () = covers.closed() => return,
        }
    }
}

async fn load(catalog: &Catalog, url: &str) -> Cover {
    let picture = match catalog.artwork(url, SIZE).await {
        Ok(picture) => Arc::new(picture),
        Err(error) => {
            log::warn!("无法取得封面: {error}");
            return Cover::none();
        }
    };
    let sampled = picture.clone();
    let palette = tokio::task::spawn_blocking(move || Palette::from_picture(&sampled)).await.unwrap_or_default();
    Cover { picture: Some(picture), palette }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(song: &str, status: LyricsStatus, found: Option<&str>) -> LyricsState {
        LyricsState {
            song: serde_json::from_str(song).ok(),
            status,
            cover_url: found.map(str::to_owned),
            ..LyricsState::default()
        }
    }

    #[test]
    fn the_songs_own_cover_comes_first() {
        let found = Some("https://found");
        let own = state(r#"{"name":"歌","img":"http://own"}"#, LyricsStatus::Loading, found);
        assert_eq!(wanted(&own), Wanted::Url("http://own".into()));
        let missing = state(r#"{"name":"歌","img":""}"#, LyricsStatus::default(), found);
        assert_eq!(wanted(&missing), Wanted::Url("https://found".into()));
    }

    #[test]
    fn a_missing_cover_is_only_final_after_the_lookup() {
        let song = r#"{"name":"歌"}"#;
        assert_eq!(wanted(&state(song, LyricsStatus::Loading, None)), Wanted::Unknown);
        assert_eq!(wanted(&state(song, LyricsStatus::Failed, None)), Wanted::None);
        let local = state(r#"{"name":"歌","img":"/cover.jpg"}"#, LyricsStatus::Failed, None);
        assert_eq!(wanted(&local), Wanted::None);
    }
}
