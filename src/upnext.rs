//! The video YouTube plays next after one (its autoplay suggestion), from
//! its internal "next" API as YouTube's TV app asks it (as yt-cast-receiver
//! does, through youtubei.js).

use std::time::Duration;

use anyhow::Context;
use serde_json::{json, Value};

const CLIENT: (&str, &str) = ("TVHTML5", "7.20261209.18.00");

/// The first watchEndpoint's video ID in `v`.
fn first_video_id(v: &Value) -> Option<String> {
    match v {
        Value::Object(o) => {
            if let Some(id) = o.get("watchEndpoint").and_then(|w| w.get("videoId")).and_then(Value::as_str) {
                return Some(id.to_string());
            }
            o.values().find_map(first_video_id)
        }
        Value::Array(a) => a.iter().find_map(first_video_id),
        _ => None,
    }
}

/// The autoplay video in a "next" response: the NORMAL set's (another set
/// loops the video itself).
pub fn parse(v: &Value) -> Option<String> {
    let sets = v.pointer("/contents/singleColumnWatchNextResults/autoplay/autoplay/sets")?.as_array()?;
    let set = sets.iter().find(|s| s.get("mode").and_then(Value::as_str) == Some("NORMAL")).or(sets.first())?;
    first_video_id(set.get("autoplayVideoRenderer")?)
}

/// The video YouTube would play after `video_id` (in the list `list_id`,
/// if any).
pub fn after(video_id: &str, list_id: &str) -> anyhow::Result<Option<String>> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).build();
    let mut body = json!({
        "context": {"client": {"clientName": CLIENT.0, "clientVersion": CLIENT.1, "hl": "en", "gl": "US"}},
        "videoId": video_id,
    });
    if !list_id.is_empty() {
        body["playlistId"] = json!(list_id);
    }
    let text = agent
        .post("https://www.youtube.com/youtubei/v1/next?prettyPrint=false")
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .context("asking YouTube what plays next")?
        .into_string()?;
    let v: Value = serde_json::from_str(&text)?;
    Ok(parse(&v).filter(|id| id != video_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoplay_of_the_normal_set() {
        let v = json!({"contents": {"singleColumnWatchNextResults": {"autoplay": {"autoplay": {"sets": [
            {"mode": "LOOP_ONE", "autoplayVideoRenderer": {"autoplayEndpointRenderer": {"endpoint": {"watchEndpoint": {"videoId": "same"}}}}},
            {"mode": "NORMAL", "autoplayVideoRenderer": {"autonavEndpointRenderer": {"endpoint": {"watchEndpoint": {"videoId": "nextOne"}}}}},
        ]}}}}});
        assert_eq!(parse(&v).as_deref(), Some("nextOne"));
        assert_eq!(parse(&json!({})), None);
    }
}
