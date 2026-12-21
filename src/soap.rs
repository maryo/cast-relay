//! SOAP calls of UPnP actions: the request envelope, and the output
//! arguments or the UPnP error of the response.

use std::collections::HashMap;
use std::fmt;

use quick_xml::escape::escape;
use quick_xml::events::Event;
use quick_xml::Reader;

/// A UPnP error a device answered an action with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpnpError {
    pub action: String,
    pub code: u32,
    pub description: String,
}

impl fmt::Display for UpnpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: UPnP error {} {}", self.action, self.code, self.description)
    }
}

impl std::error::Error for UpnpError {}

/// The request calling `action` of `service` with `args`, in the order the
/// service declares them.
pub fn envelope(service: &str, action: &str, args: &[(&str, &str)]) -> String {
    let mut s = String::from(
        r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><s:Body>"#,
    );
    s += &format!(r#"<u:{action} xmlns:u="{}">"#, escape(service));
    for (name, value) in args {
        s += &format!("<{name}>{}</{name}>", escape(*value));
    }
    s += &format!("</u:{action}></s:Body></s:Envelope>");
    s
}

/// The output arguments of a response, by name, or the UPnP error of its
/// fault.
pub fn parse_response(action: &str, xml: &str) -> anyhow::Result<HashMap<String, String>> {
    let mut reader = Reader::from_str(xml);
    let mut out = HashMap::new();
    // 1 Envelope, 2 Body, 3 the response or Fault, 4 its arguments
    let mut depth = 0;
    let mut in_fault = false;
    let mut text = String::new();
    let mut error = UpnpError { action: action.to_string(), code: 0, description: String::new() };
    loop {
        match reader.read_event()? {
            Event::Start(e) => {
                depth += 1;
                if depth == 3 && e.local_name().as_ref() == b"Fault" {
                    in_fault = true;
                }
                text.clear();
            }
            Event::Empty(e) => {
                if depth == 3 && !in_fault {
                    out.insert(String::from_utf8_lossy(e.local_name().as_ref()).into_owned(), String::new());
                }
            }
            Event::Text(t) => text.push_str(&t.unescape()?),
            Event::CData(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if in_fault {
                    match name.as_str() {
                        "errorCode" => error.code = text.trim().parse().unwrap_or(0),
                        "errorDescription" => error.description = text.trim().to_string(),
                        _ => {}
                    }
                } else if depth == 4 {
                    out.insert(name, text.clone());
                }
                text.clear();
                depth -= 1;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if in_fault {
        return Err(error.into());
    }
    Ok(out)
}

/// Calls `action` of `service` at `control_url`.
pub fn call(
    agent: &ureq::Agent,
    control_url: &str,
    service: &str,
    action: &str,
    args: &[(&str, &str)],
) -> anyhow::Result<HashMap<String, String>> {
    let body = envelope(service, action, args);
    let resp = agent
        .post(control_url)
        .set("Content-Type", r#"text/xml; charset="utf-8""#)
        .set("SOAPACTION", &format!(r#""{service}#{action}""#))
        .send_string(&body);
    let text = match resp {
        Ok(r) => r.into_string()?,
        // a fault comes with status 500
        Err(ureq::Error::Status(_, r)) => r.into_string()?,
        Err(e) => return Err(anyhow::anyhow!("{action}: {e}")),
    };
    parse_response(action, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_escapes_values() {
        let s = envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "SetAVTransportURI",
            &[("InstanceID", "0"), ("CurrentURI", "http://x/?a=1&b=2"), ("CurrentURIMetaData", "<DIDL-Lite/>")],
        );
        assert!(s.contains(r#"<u:SetAVTransportURI xmlns:u="urn:schemas-upnp-org:service:AVTransport:1">"#));
        assert!(s.contains("<InstanceID>0</InstanceID>"));
        assert!(s.contains("<CurrentURI>http://x/?a=1&amp;b=2</CurrentURI>"));
        assert!(s.contains("<CurrentURIMetaData>&lt;DIDL-Lite/&gt;</CurrentURIMetaData>"));
    }

    #[test]
    fn response_arguments() {
        let xml = r#"<?xml version="1.0"?><s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetTransportInfoResponse xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><CurrentTransportState>PLAYING</CurrentTransportState><CurrentTransportStatus>OK</CurrentTransportStatus><CurrentSpeed>1</CurrentSpeed><Empty/></u:GetTransportInfoResponse></s:Body></s:Envelope>"#;
        let out = parse_response("GetTransportInfo", xml).unwrap();
        assert_eq!(out["CurrentTransportState"], "PLAYING");
        assert_eq!(out["CurrentSpeed"], "1");
        assert_eq!(out["Empty"], "");
    }

    #[test]
    fn response_with_escaped_metadata() {
        let xml = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetPositionInfoResponse xmlns:u="urn:schemas-upnp-org:service:AVTransport:1"><TrackMetaData>&lt;DIDL-Lite&gt;&lt;/DIDL-Lite&gt;</TrackMetaData><RelTime>0:01:02</RelTime></u:GetPositionInfoResponse></s:Body></s:Envelope>"#;
        let out = parse_response("GetPositionInfo", xml).unwrap();
        assert_eq!(out["TrackMetaData"], "<DIDL-Lite></DIDL-Lite>");
        assert_eq!(out["RelTime"], "0:01:02");
    }

    #[test]
    fn fault() {
        let xml = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault><faultcode>s:Client</faultcode><faultstring>UPnPError</faultstring><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>701</errorCode><errorDescription>Transition not available</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        let err = parse_response("Pause", xml).unwrap_err();
        let e = err.downcast_ref::<UpnpError>().unwrap();
        assert_eq!(e.code, 701);
        assert_eq!(e.description, "Transition not available");
    }
}
