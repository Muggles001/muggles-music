//! 把后端给出的播放地址整理成能直接请求的地址。

use url::{Host, Url};

/// 直连模式必须给出完整的 HTTP 地址。
pub(super) fn direct(address: &str) -> Option<String> {
    let address = fix_query(address);
    let url = Url::parse(&address).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(address)
}

/// `server` 是以 `/` 结尾的服务器地址。
pub(super) fn from_server(address: &str, server: &str) -> Option<String> {
    let address = fix_query(address);
    let Ok(url) = Url::parse(&address) else {
        return Some(format!("{server}{}", address.trim_start_matches('/')));
    };
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    // 服务器以为自己和播放器在同一台机器上，这种地址只有它自己能访问
    if is_loopback(&url) && !Url::parse(server).is_ok_and(|server| is_loopback(&server)) {
        let mut proxied = Url::parse(server).ok()?.join("api/music/download").ok()?;
        proxied.query_pairs_mut().append_pair("url", &address).append_pair("inline", "1");
        return Some(proxied.into());
    }
    Some(address)
}

/// 有的音源直接拼接 `&redirect=1`，缺少开头的问号。
fn fix_query(address: &str) -> String {
    let address = address.trim();
    if address.contains('?') { address.to_owned() } else { address.replace("&redirect=1", "?redirect=1") }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            let mapped = ip.to_ipv4_mapped();
            ip.is_loopback() || ip.is_unspecified() || mapped.is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = "http://192.168.1.20:9527/";

    #[test]
    fn direct_addresses_must_be_complete() {
        assert_eq!(direct(" https://cdn.test/a.mp3 ").as_deref(), Some("https://cdn.test/a.mp3"));
        assert_eq!(direct("http://cdn.test/a&redirect=1").as_deref(), Some("http://cdn.test/a?redirect=1"));
        assert_eq!(direct("http://cdn.test/a?b=1&redirect=1").as_deref(), Some("http://cdn.test/a?b=1&redirect=1"));
        assert_eq!(direct("/a.mp3"), None);
        assert_eq!(direct("file:///a.mp3"), None);
    }

    #[test]
    fn paths_are_relative_to_the_server() {
        for path in ["/media/a.mp3", "media/a.mp3"] {
            assert_eq!(from_server(path, SERVER).as_deref(), Some("http://192.168.1.20:9527/media/a.mp3"));
        }
    }

    #[test]
    fn addresses_only_the_server_can_reach_go_through_it() {
        let proxied = "http://192.168.1.20:9527/api/music/download?url=http%3A%2F%2F127.0.0.1%3A3000%2Fa.mp3&inline=1";
        assert_eq!(from_server("http://127.0.0.1:3000/a.mp3", SERVER).as_deref(), Some(proxied));
        for host in ["localhost", "music.localhost", "127.42.3.9", "0.0.0.0", "[::1]", "[::ffff:127.0.0.1]"] {
            let address = from_server(&format!("http://{host}/a.mp3"), SERVER).unwrap_or_default();
            assert!(address.starts_with("http://192.168.1.20:9527/api/music/download?"), "{host}: {address}");
        }
    }

    #[test]
    fn other_hosts_and_local_servers_are_left_alone() {
        for address in ["http://192.168.1.21/a.mp3", "http://10.0.0.8/a.mp3", "https://music.example.com/a.mp3"] {
            assert_eq!(from_server(address, SERVER).as_deref(), Some(address));
        }
        let local = "http://127.0.0.1:3000/a.mp3";
        assert_eq!(from_server(local, "http://localhost:9527/").as_deref(), Some(local));
    }
}
