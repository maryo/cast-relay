//! DIDL-Lite metadata of an item, as SetAVTransportURI takes it.

use quick_xml::escape::escape;

/// The metadata of a video item at `uri`, served as `mime` (with the DLNA
/// fourth field of its protocolInfo, "*" for none).
pub fn video_item(title: &str, uri: &str, mime: &str, dlna: &str) -> String {
    format!(
        concat!(
            r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
            r#"xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/">"#,
            r#"<item id="castrelay" parentID="-1" restricted="1">"#,
            r#"<dc:title>{}</dc:title><upnp:class>object.item.videoItem</upnp:class>"#,
            r#"<res protocolInfo="http-get:*:{}:{}">{}</res>"#,
            r#"</item></DIDL-Lite>"#
        ),
        escape(title),
        escape(mime),
        escape(dlna),
        escape(uri)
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
        let m = video_item("Tom & Jerry", "http://x/v?a=1&b=2", "video/mpeg", "DLNA.ORG_OP=01");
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
