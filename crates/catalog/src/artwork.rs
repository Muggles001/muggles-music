//! 封面：下载、缓存并缩小到需要的大小。

use std::io::Cursor;

use image::{ImageReader, Limits, imageops::FilterType};
use model::Picture;
use net::{Http, Request};
use store::FileCache;
use url::Url;

use crate::CatalogError;

const MAX_BYTES: usize = 12 * 1024 * 1024;
/// 更大的图片解码后会占用过多内存。
const MAX_SIDE: u32 = 6000;
const MAX_DECODED_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Artwork {
    http: Http,
    cache: FileCache,
}

impl Artwork {
    pub fn new(http: Http, cache: FileCache) -> Self {
        Self { http, cache }
    }

    /// 取正中的正方形，边长不超过 `size`。
    pub async fn load(&self, url: &str, size: u32) -> Result<Picture, CatalogError> {
        let url = sized(url, size);
        let (cache, key) = (self.cache.clone(), url.clone());
        let saved = blocking(move || {
            let picture = cache.get(&key).map(|content| decode(&content, size));
            // 损坏的文件删掉后重新下载
            if let Some(Err(_)) = picture {
                cache.remove(&key);
            }
            picture.and_then(Result::ok)
        });
        if let Some(picture) = saved.await? {
            return Ok(picture);
        }
        let response = self.http.get(&Request::new(&url).max_bytes(MAX_BYTES)).await?.into_success()?;
        let cache = self.cache.clone();
        blocking(move || {
            let picture = decode(&response.body, size)?;
            // 保存失败时下次重新下载，不影响显示
            let _ = cache.put(&url, &response.body);
            Ok(picture)
        })
        .await?
    }
}

/// 网易云的原图可能有几千像素，按需要的大小下载。
fn sized(url: &str, size: u32) -> String {
    let full = if url.starts_with("//") { format!("https:{url}") } else { url.to_owned() };
    match Url::parse(&full) {
        Ok(mut url) if url.host_str().is_some_and(|host| host.ends_with(".music.126.net")) && url.query().is_none() => {
            url.set_query(Some(&format!("param={size}y{size}")));
            url.into()
        }
        _ => full,
    }
}

fn decode(content: &[u8], size: u32) -> Result<Picture, CatalogError> {
    let mut reader = ImageReader::new(Cursor::new(content)).with_guessed_format().map_err(invalid)?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(MAX_SIDE), Some(MAX_SIDE));
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let image = reader.decode().map_err(invalid)?;
    let side = size.min(image.width()).min(image.height()).max(1);
    let square = image.resize_to_fill(side, side, FilterType::Triangle).into_rgba8();
    Picture::new(side, side, square.into_raw()).ok_or(CatalogError::InvalidResponse)
}

fn invalid<E>(_: E) -> CatalogError {
    CatalogError::InvalidResponse
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, CatalogError> {
    tokio::task::spawn_blocking(work).await.map_err(invalid)
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    /// 左半边红色，右半边蓝色。
    fn cover(width: u32, height: u32) -> Vec<u8> {
        let image =
            RgbImage::from_fn(
                width,
                height,
                |x, _| if x < width / 2 { Rgb([230, 20, 20]) } else { Rgb([20, 20, 230]) },
            );
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn covers_are_cropped_to_the_middle_and_shrunk() {
        let picture = decode(&cover(300, 100), 50).unwrap();
        assert_eq!((picture.width(), picture.height()), (50, 50));
        let pixel = |x: usize| &picture.pixels()[x * 4..x * 4 + 4];
        assert!(pixel(5)[0] > 200 && pixel(45)[2] > 200 && pixel(5)[3] == 255);
    }

    #[test]
    fn small_covers_keep_their_size() {
        assert_eq!(decode(&cover(40, 60), 500).unwrap().width(), 40);
    }

    #[test]
    fn broken_or_huge_images_are_refused() {
        assert!(matches!(decode(b"<html>", 50), Err(CatalogError::InvalidResponse)));
        assert!(decode(&cover(MAX_SIDE + 1, 1), 50).is_err());
    }

    #[test]
    fn only_netease_addresses_ask_for_a_size() {
        assert_eq!(sized("http://p1.music.126.net/a/1.jpg", 564), "http://p1.music.126.net/a/1.jpg?param=564y564");
        assert_eq!(
            sized("https://p1.music.126.net/1.jpg?param=90y90", 564),
            "https://p1.music.126.net/1.jpg?param=90y90"
        );
        assert_eq!(sized("//i.example/a.jpg", 564), "https://i.example/a.jpg");
        assert_eq!(sized("http://i.example/a.jpg", 564), "http://i.example/a.jpg");
    }
}
