use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;

use crate::url_titles::html_title::parse_html_title;

const MAX_HTML_BODY_BYTES: usize = 512 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlTitleFetchResult {
    Resolved(String),
    EmptyTitle,
    NonHtml,
    Failed(String),
}

pub type UrlTitleFetchFuture<'a> = Pin<Box<dyn Future<Output = UrlTitleFetchResult> + Send + 'a>>;

pub trait UrlTitleFetcher: Send + Sync {
    fn fetch<'a>(&'a self, url: &'a str) -> UrlTitleFetchFuture<'a>;
}

pub struct HttpUrlTitleFetcher {
    client: reqwest::Client,
}

impl Default for HttpUrlTitleFetcher {
    fn default() -> Self {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(Policy::limited(MAX_REDIRECTS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self { client }
    }
}

impl UrlTitleFetcher for HttpUrlTitleFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> UrlTitleFetchFuture<'a> {
        Box::pin(async move {
            let mut response = match self.client.get(url).send().await {
                Ok(response) => response,
                Err(error) => return UrlTitleFetchResult::Failed(error.to_string()),
            };

            let is_html = response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.to_ascii_lowercase().contains("text/html"))
                .unwrap_or(false);
            if !is_html {
                return UrlTitleFetchResult::NonHtml;
            }

            let mut buf = Vec::new();
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        let remaining = MAX_HTML_BODY_BYTES.saturating_sub(buf.len());
                        if remaining == 0 {
                            break;
                        }
                        let take = chunk.len().min(remaining);
                        buf.extend_from_slice(&chunk[..take]);
                        if buf.len() >= MAX_HTML_BODY_BYTES {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(error) => return UrlTitleFetchResult::Failed(error.to_string()),
                }
            }

            let html = String::from_utf8_lossy(&buf);
            match parse_html_title(&html) {
                Some(title) => UrlTitleFetchResult::Resolved(title),
                None => UrlTitleFetchResult::EmptyTitle,
            }
        })
    }
}
