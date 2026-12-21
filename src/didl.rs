//! DIDL-Lite metadata of an item, as SetAVTransportURI takes it.

use quick_xml::escape::escape;

/// The metadata of a video item at `uri`, served as `mime` (with the DLNA
/// fourth field of its protocolInfo, "*" for none).
/// Its duration (seconds) and size (bytes) when known: renderers then don't
/// have to find them in the stream (its end is null packets, see stream).
/// `caption`: a SubRip file's URL, as Samsung renderers take it
/// (sec:CaptionInfoEx, as dms gives it).
pub fn video_item(
    title: &str,
    uri: &str,
    mime: &str,
    dlna: &str,
    duration: Option<f64>,
    size: Option<u64>,
    caption: Option<&str>,
) -> String {
    let mut attrs = String::new();
    if let Some(d) = duration.filter(|d| *d > 0.0) {
        let ms = (d * 1000.0).round() as u64;
        attrs += &format!(r#" duration="{}:{:02}:{:02}.{:03}""#, ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    }
    if let Some(n) = size {
        attrs += &format!(r#" size="{n}""#);
    }
    // as go2tv gives them, which Samsung TVs show: sec:CaptionInfo and
    // sec:CaptionInfoEx first in the item, and a res of the file
    let caption = caption.map(escape);
    let caption_info = caption
        .as_ref()
        .map(|c| format!(r#"<sec:CaptionInfo sec:type="srt">{c}</sec:CaptionInfo><sec:CaptionInfoEx sec:type="srt">{c}</sec:CaptionInfoEx>"#))
        .unwrap_or_default();
    let caption_res = caption
        .as_ref()
        .map(|c| format!(r#"<res protocolInfo="http-get:*:text/srt:*">{c}</res>"#))
        .unwrap_or_default();
    format!(
        concat!(
            r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:sec="http://www.sec.co.kr/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" "#,
            r#"xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/">"#,
            r#"<item id="1" parentID="0" restricted="1">{}"#,
            r#"<dc:title>{}</dc:title><upnp:class>object.item.videoItem</upnp:class>"#,
            r#"<res protocolInfo="http-get:*:{}:{}"{}>{}</res>{}"#,
            r#"</item></DIDL-Lite>"#
        ),
        caption_info,
        escape(title),
        escape(mime),
        escape(dlna),
        attrs,
        escape(uri),
        caption_res
    )
}

/// The MIME type of a URL by its path's extension; video/mp4 when unknown.
pub fn mime_for(uri: &str) -> &'static str {
    let path = uri.split(['?', '#']).next().unwrap_or(uri).to_ascii_lowercase();
    match path.rsplit('.').next().unwrap_or("") {
        "mkv" => "video/x-matroska",
        "ts" | "m2ts" | "mts" | "mpg" | "mpeg" => "video/mpeg",
        "avi" => "video/x-msvideo",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        _ => "video/mp4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item() {
        let m = video_item("Tom & Jerry", "http://x/v?a=1&b=2", "video/mpeg", "DLNA.ORG_OP=01", Some(3723.5), Some(42), Some("http://x/s.srt"));
        assert!(m.contains(r#"<item id="1" parentID="0" restricted="1"><sec:CaptionInfo sec:type="srt">http://x/s.srt</sec:CaptionInfo><sec:CaptionInfoEx sec:type="srt">http://x/s.srt</sec:CaptionInfoEx><dc:title>"#));
        assert!(m.contains(r#"<res protocolInfo="http-get:*:text/srt:*">http://x/s.srt</res></item>"#));
        assert!(m.contains(r#" duration="1:02:03.500" size="42">"#));
        assert!(m.contains("<dc:title>Tom &amp; Jerry</dc:title>"));
        assert!(m.contains(r#"protocolInfo="http-get:*:video/mpeg:DLNA.ORG_OP=01""#));
        assert!(m.contains(">http://x/v?a=1&amp;b=2</res>"));
        assert!(m.contains("<upnp:class>object.item.videoItem</upnp:class>"));
    }

    #[test]
    fn mimes() {
        assert_eq!(mime_for("http://h/a/b.MKV?x=1"), "video/x-matroska");
        assert_eq!(mime_for("http://h/a/x.ts"), "video/mpeg");
        assert_eq!(mime_for("http://h/stream"), "video/mp4");
    }
}
