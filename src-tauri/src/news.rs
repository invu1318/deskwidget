use reqwest::header::ACCEPT;
use reqwest::{Client, ClientBuilder, Url};
use std::sync::OnceLock;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BODY: usize = 4 * 1024 * 1024;
const ACCEPT_FEEDS: &str = "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.8, */*;q=0.5";

// http/https 주소만 받는다. file:, javascript:, ms-settings: 같은 다른 방식은
// 열면 프로그램이 실행될 수 있으므로 여기서 걸러 낸다.
fn web_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| "올바른 웹 주소가 아니에요".to_string())?;
    if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() {
        Ok(url)
    } else {
        Err("http 또는 https 주소만 쓸 수 있어요".to_string())
    }
}

// reqwest가 TLS 제공자를 고르지 않으므로(rustls-no-provider) 만들기 전에 ring을 설치해 둔다.
// 업데이터는 점검할 때에야 설치하기 때문에 그 순서에 기대면 안 된다.
fn build(builder: ClientBuilder) -> Result<Client, String> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    builder.build().map_err(|e| e.to_string())
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            build(
                Client::builder()
                    .user_agent(concat!("Mozilla/5.0 (compatible; DeskWidget/", env!("CARGO_PKG_VERSION"), ")"))
                    .connect_timeout(CONNECT_TIMEOUT)
                    .timeout(REQUEST_TIMEOUT),
            )
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn fetch(client: &Client, raw_url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let url = web_url(raw_url)?;
    let mut response = client.get(url).header(ACCEPT, ACCEPT_FEEDS).send().await.map_err(failure)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("서버가 {} 오류를 돌려줬어요", status.as_u16()));
    }
    let too_big = || "피드가 너무 커요".to_string();
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(too_big());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failure)? {
        if body.len() + chunk.len() > limit {
            return Err(too_big());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn failure(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "응답이 너무 늦어요".to_string()
    } else {
        "서버에 연결하지 못했어요".to_string()
    }
}

// 피드 사이트는 대개 CORS로 웹뷰의 fetch를 막으므로 앱이 직접 받아 온다.
// 글자 코드는 피드마다 달라서 바이트 그대로 넘기고 화면 쪽에서 선언된 인코딩으로 푼다.
#[tauri::command]
pub async fn fetch_feed(url: String) -> Result<tauri::ipc::Response, String> {
    let body = fetch(client()?, &url, MAX_BODY).await?;
    Ok(tauri::ipc::Response::new(body))
}

#[tauri::command]
pub async fn open_url(url: String) -> Result<(), String> {
    let url = web_url(&url)?;
    crate::launcher::open_target(url.to_string()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    // 요청 하나를 받아 준비한 응답을 보내고, hold가 있으면 그만큼 붙들고 있다가 닫는 서버.
    fn serve(response: &'static [u8], hold: Duration) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            std::thread::sleep(hold);
            let _ = stream.write_all(response);
        });
        format!("http://{addr}/feed.xml")
    }

    fn test_client(timeout: Duration) -> Client {
        build(Client::builder().no_proxy().timeout(timeout)).unwrap()
    }

    fn get(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>, String> {
        tauri::async_runtime::block_on(fetch(client, url, limit))
    }

    #[test]
    fn only_http_and_https_addresses_pass() {
        assert_eq!(web_url("  https://example.com/a?b=1 ").unwrap().as_str(), "https://example.com/a?b=1");
        assert!(web_url("http://example.com").is_ok());
        for bad in ["", "example.com", "javascript:alert(1)", "file:///C:/Windows/notepad.exe", "ms-settings:network", "calc:", "ftp://example.com/x", "https://"] {
            assert!(web_url(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[test]
    fn downloads_the_body_bytes_unchanged() {
        let url = serve(b"HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: 7\r\nConnection: close\r\n\r\n\xb0\xa1<rss>", Duration::ZERO);
        let body = get(&test_client(Duration::from_secs(5)), &url, 1024).unwrap();
        assert_eq!(body, b"\xb0\xa1<rss>");
    }

    #[test]
    fn an_error_status_is_a_failure() {
        let url = serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Duration::ZERO);
        let err = get(&test_client(Duration::from_secs(5)), &url, 1024).unwrap_err();
        assert!(err.contains("404"), "{err}");
    }

    #[test]
    fn a_body_over_the_limit_is_refused() {
        let url = serve(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789ABCDEF", Duration::ZERO);
        assert_eq!(get(&test_client(Duration::from_secs(5)), &url, 8).unwrap_err(), "피드가 너무 커요");
    }

    #[test]
    fn a_server_that_never_answers_times_out() {
        let url = serve(b"", Duration::from_secs(3));
        let started = std::time::Instant::now();
        let err = get(&test_client(Duration::from_millis(300)), &url, 1024).unwrap_err();
        assert_eq!(err, "응답이 너무 늦어요");
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
