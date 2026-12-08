//! 网页认证页识别。
//!
//! 需要网页认证的 WiFi 会把任意请求重定向到认证页面, 并返回 200 与 `text/html`,
//! 调用方按成功响应解析时会把认证页当成订阅或规则内容, 同步结果被写成空数据。
//! 因此同时满足「响应类型是 HTML」与「正文带 HTML 特征」时按失败处理。

use anyhow::{Result, bail};

/// 判定 HTML 特征时检查的响应体前缀长度。
///
/// 认证页只有几百字节, 特征都集中在开头, 只读开头一段即可判断, 不必等整个响应体。
pub const SNIFF_LIMIT: usize = 1024;

/// 响应类型是否为 HTML。
pub fn is_html_type(mime: Option<&str>) -> bool {
    mime.is_some_and(|mime| {
        // 去掉 `; charset=utf-8` 这类参数后再比较
        let mime = mime.split(';').next().unwrap_or_default().trim();
        matches!(
            mime.to_ascii_lowercase().as_str(),
            "text/html" | "application/xhtml+xml"
        )
    })
}

/// 响应体是否带有 HTML 特征, 只检查开头 [`SNIFF_LIMIT`] 字节。
pub fn has_html_feature(body: &[u8]) -> bool {
    let body = &body[..body.len().min(SNIFF_LIMIT)];
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    FEATURES.iter().any(|feature| text.contains(feature))
}

/// 是否为需要网页认证的异常响应。
pub fn is_abnormal(mime: Option<&str>, body: &[u8]) -> bool {
    is_html_type(mime) && has_html_feature(body)
}

/// 认证页按失败处理, 避免被当成正常内容解析。
pub fn ensure_not_abnormal(mime: Option<&str>, body: &[u8]) -> Result<()> {
    if is_abnormal(mime, body) {
        bail!(
            "返回网页认证页, 网络可能需要认证! content-type: {}",
            mime.unwrap_or_default()
        );
    }
    Ok(())
}

/// HTML 特征, 全部为小写, 与转小写后的正文比对。
const FEATURES: [&str; 8] = [
    "<!doctype",
    "<html",
    "<head",
    "<meta",
    "<title",
    "<script",
    "<body",
    "<form",
];
