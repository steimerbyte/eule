//! ONVIF PTZ detection and control over SOAP 1.2.

use std::time::Duration;

use futures_util::StreamExt;
use hub_core::CameraConfig;
use rand::RngCore;
use reqwest::header::CONTENT_TYPE;

const ONVIF_REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const ONVIF_CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SOAP_RESPONSE_BYTES: usize = 256 * 1024;
const DEFAULT_DEVICE_PATH: &str = "/onvif/device_service";
const FALLBACK_PTZ_PATH: &str = "/onvif/ptz_service";
const FALLBACK_MEDIA_PATH: &str = "/onvif/media_service";
const SOAP_CONTENT_TYPE: &str = "application/soap+xml; charset=utf-8";
const WSSE_NS: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
const WSU_NS: &str =
    "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
const PASSWORD_DIGEST_TYPE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest";
const BASE64_ENCODING_TYPE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary";

/// Resolved ONVIF PTZ endpoint and credentials for one camera.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OnvifConnection {
    ptz_url: String,
    profile_token: String,
    username: String,
    password: String,
}

/// Parsed ONVIF media profile.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OnvifProfile {
    token: String,
    has_ptz: bool,
}

/// Parsed capability service addresses.
#[derive(Debug, Default)]
struct CapabilityAddresses {
    ptz: Option<String>,
    media: Option<String>,
}

#[derive(Clone, Copy)]
struct OnvifAuth<'a> {
    username: &'a str,
    password: &'a str,
}

struct SoapRequest<'a> {
    url: &'a str,
    body: &'a str,
    auth: Option<OnvifAuth<'a>>,
    timeout: Duration,
}

/// Detects ONVIF PTZ capability and resolves the PTZ endpoint and profile.
pub(crate) async fn detect(
    client: &reqwest::Client,
    config: &CameraConfig,
) -> Result<OnvifConnection, String> {
    let (device_url, origin) = resolve_device_url(config)?;
    let (username, password) = resolve_credentials(config);
    let auth = (!username.is_empty()).then_some(OnvifAuth {
        username: username.as_str(),
        password: password.as_str(),
    });
    let capabilities = soap_call(
        client,
        SoapRequest {
            url: &device_url,
            body: "<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>",
            auth,
            timeout: ONVIF_REQUEST_TIMEOUT,
        },
    )
    .await?;
    let addresses = parse_capabilities(&capabilities);
    let ptz_url = accept_xaddr(addresses.ptz, &origin, FALLBACK_PTZ_PATH);
    let media_url = accept_xaddr(addresses.media, &origin, FALLBACK_MEDIA_PATH);
    let profiles_xml = soap_call(
        client,
        SoapRequest {
            url: &media_url,
            body: "<trt:GetProfiles/>",
            auth,
            timeout: ONVIF_REQUEST_TIMEOUT,
        },
    )
    .await?;
    let profiles = parse_profiles(&profiles_xml);
    let profile_token = select_profile(&profiles, &config.ptz.profile_token)?;
    Ok(OnvifConnection {
        ptz_url,
        profile_token,
        username,
        password,
    })
}

/// Sends an ONVIF `ContinuousMove` request.
pub(crate) async fn continuous_move(
    client: &reqwest::Client,
    connection: &OnvifConnection,
    pan: f64,
    tilt: f64,
    zoom: f64,
) -> Result<(), String> {
    let body = continuous_move_body(connection, pan, tilt, zoom);
    send_control(client, connection, &body).await
}

/// Sends an ONVIF `Stop` request for pan/tilt and zoom.
pub(crate) async fn stop(
    client: &reqwest::Client,
    connection: &OnvifConnection,
) -> Result<(), String> {
    let body = format!(
        "<tptz:Stop><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom></tptz:Stop>",
        xml_escape(&connection.profile_token)
    );
    send_control(client, connection, &body).await
}

async fn send_control(
    client: &reqwest::Client,
    connection: &OnvifConnection,
    body: &str,
) -> Result<(), String> {
    let auth = (!connection.username.is_empty()).then_some(OnvifAuth {
        username: connection.username.as_str(),
        password: connection.password.as_str(),
    });
    let request = SoapRequest {
        url: &connection.ptz_url,
        body,
        auth,
        timeout: ONVIF_CONTROL_TIMEOUT,
    };
    match tokio::time::timeout(ONVIF_CONTROL_TIMEOUT, soap_call(client, request)).await {
        Ok(result) => result.map(|_| ()),
        Err(_) => Err("ONVIF request timed out".to_owned()),
    }
}

fn continuous_move_body(connection: &OnvifConnection, pan: f64, tilt: f64, zoom: f64) -> String {
    format!(
        "<tptz:ContinuousMove><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Velocity><tt:PanTilt x=\"{:.4}\" y=\"{:.4}\"/><tt:Zoom x=\"{:.4}\"/></tptz:Velocity></tptz:ContinuousMove>",
        xml_escape(&connection.profile_token),
        normalize_axis(pan),
        normalize_axis(tilt),
        normalize_axis(zoom)
    )
}

fn normalize_axis(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

async fn soap_call(client: &reqwest::Client, request: SoapRequest<'_>) -> Result<String, String> {
    let envelope = build_envelope(request.body, request.auth);
    let response = client
        .post(request.url)
        .header(CONTENT_TYPE, SOAP_CONTENT_TYPE)
        .timeout(request.timeout)
        .body(envelope)
        .send()
        .await
        .map_err(|error| format!("ONVIF request failed: {}", transport_error_kind(&error)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("ONVIF HTTP status {}", status.as_u16()));
    }
    let text = read_bounded_text(response).await?;
    if let Some(reason) = fault_reason(&text) {
        return Err(format!("ONVIF fault: {reason}"));
    }
    Ok(text)
}

fn transport_error_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection error"
    } else {
        "transport error"
    }
}

async fn read_bounded_text(response: reqwest::Response) -> Result<String, String> {
    let mut stream = Box::pin(response.bytes_stream());
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| "ONVIF response read failed".to_owned())?;
        if bytes.len().saturating_add(chunk.len()) > MAX_SOAP_RESPONSE_BYTES {
            return Err("ONVIF response exceeds size limit".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "ONVIF response is not valid UTF-8".to_owned())
}

fn build_envelope(body: &str, auth: Option<OnvifAuth<'_>>) -> String {
    let header = match auth {
        Some(auth) => wsse_security_header(auth),
        None => String::new(),
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\" xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:trt=\"http://www.onvif.org/ver10/media/wsdl\" xmlns:tptz=\"http://www.onvif.org/ver20/ptz/wsdl\" xmlns:tt=\"http://www.onvif.org/ver10/schema\"><s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"
    )
}

fn wsse_security_header(auth: OnvifAuth<'_>) -> String {
    let nonce = random_nonce();
    let created = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    format_wsse_security(auth, &nonce, &created)
}

fn format_wsse_security(auth: OnvifAuth<'_>, nonce: &[u8], created: &str) -> String {
    let nonce_encoded = base64_encode(nonce);
    let mut digest_input = Vec::with_capacity(nonce.len() + created.len() + auth.password.len());
    digest_input.extend_from_slice(nonce);
    digest_input.extend_from_slice(created.as_bytes());
    digest_input.extend_from_slice(auth.password.as_bytes());
    let digest = base64_encode(&sha1(&digest_input));
    let wsse_ns = WSSE_NS;
    let wsu_ns = WSU_NS;
    let password_digest_type = PASSWORD_DIGEST_TYPE;
    let base64_encoding_type = BASE64_ENCODING_TYPE;
    format!(
        "<wsse:Security xmlns:wsse=\"{wsse_ns}\" xmlns:wsu=\"{wsu_ns}\" s:mustUnderstand=\"1\"><wsse:UsernameToken><wsse:Username>{}</wsse:Username><wsse:Password Type=\"{password_digest_type}\">{digest}</wsse:Password><wsse:Nonce EncodingType=\"{base64_encoding_type}\">{nonce_encoded}</wsse:Nonce><wsu:Created>{}</wsu:Created></wsse:UsernameToken></wsse:Security>",
        xml_escape(auth.username),
        xml_escape(created)
    )
}

fn resolve_credentials(config: &CameraConfig) -> (String, String) {
    if !config.ptz.username.is_empty() {
        (config.ptz.username.clone(), config.ptz.password.clone())
    } else {
        (
            config.source_username.clone(),
            config.source_password.clone(),
        )
    }
}

struct ParsedUrl<'a> {
    scheme: &'a str,
    host: &'a str,
    port: Option<u16>,
    tail: &'a str,
}

fn parse_url(url: &str) -> Option<ParsedUrl<'_>> {
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..authority_end)?;
    if authority.is_empty() {
        return None;
    }
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host_port)| host_port);
    let (host, port) = split_host_port(host_port)?;
    Some(ParsedUrl {
        scheme,
        host,
        port,
        tail: rest.get(authority_end..)?,
    })
}

fn split_host_port(host_port: &str) -> Option<(&str, Option<u16>)> {
    if host_port.is_empty() {
        return None;
    }
    if let Some(rest) = host_port.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = host_port.get(..close + 2)?;
        let tail = rest.get(close + 1..)?;
        if tail.is_empty() {
            return Some((host, None));
        }
        let port_text = tail.strip_prefix(':')?;
        return Some((host, Some(port_text.parse().ok()?)));
    }
    match host_port.split_once(':') {
        Some((host, port)) => {
            if host.is_empty() || port.is_empty() || port.contains(':') {
                return None;
            }
            Some((host, Some(port.parse().ok()?)))
        }
        None => Some((host_port, None)),
    }
}

fn format_origin(scheme: &str, host: &str, port: Option<u16>) -> String {
    match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

fn resolve_device_url(config: &CameraConfig) -> Result<(String, String), String> {
    if !config.ptz.device_url.is_empty() {
        let parsed = parse_url(&config.ptz.device_url)
            .ok_or_else(|| "invalid ONVIF device URL".to_owned())?;
        let scheme = parsed.scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err("invalid ONVIF device URL scheme".to_owned());
        }
        let origin = format_origin(&scheme, parsed.host, parsed.port);
        let path = if parsed.tail.is_empty() || parsed.tail.starts_with('?') {
            format!("{DEFAULT_DEVICE_PATH}{}", parsed.tail)
        } else {
            parsed.tail.to_owned()
        };
        return Ok((format!("{origin}{path}"), origin));
    }
    let source = parse_url(&config.source_url)
        .ok_or_else(|| "network source URL missing for ONVIF".to_owned())?;
    let scheme = match source.scheme.to_ascii_lowercase().as_str() {
        "http" => "http".to_owned(),
        "https" => "https".to_owned(),
        _ => "http".to_owned(),
    };
    let port = source.port.filter(|port| *port != 554);
    let origin = format_origin(&scheme, source.host, port);
    Ok((format!("{origin}{DEFAULT_DEVICE_PATH}"), origin))
}

fn accept_xaddr(value: Option<String>, origin: &str, fallback_path: &str) -> String {
    match value {
        Some(url) if is_http_url(&url) => url,
        _ => format!("{origin}{fallback_path}"),
    }
}

fn is_http_url(url: &str) -> bool {
    parse_url(url).is_some_and(|parsed| {
        parsed.scheme.eq_ignore_ascii_case("http") || parsed.scheme.eq_ignore_ascii_case("https")
    })
}

fn select_profile(profiles: &[OnvifProfile], override_token: &str) -> Result<String, String> {
    if !override_token.is_empty() {
        let Some(profile) = profiles
            .iter()
            .find(|profile| profile.token == override_token)
        else {
            return Err("ONVIF profile token not found".to_owned());
        };
        if !profile.has_ptz {
            return Err("ONVIF profile has no PTZ configuration".to_owned());
        }
        return Ok(profile.token.clone());
    }
    profiles
        .iter()
        .find(|profile| profile.has_ptz)
        .map(|profile| profile.token.clone())
        .ok_or_else(|| "ONVIF camera has no PTZ profile".to_owned())
}

struct XmlTag<'a> {
    name: &'a str,
    attrs: &'a str,
    closing: bool,
    self_closing: bool,
    content_start: usize,
}

struct TagScanner<'a> {
    xml: &'a str,
    position: usize,
}

impl<'a> TagScanner<'a> {
    fn new(xml: &'a str) -> Self {
        Self { xml, position: 0 }
    }

    fn next_tag(&mut self) -> Option<XmlTag<'a>> {
        loop {
            let rest = self.xml.get(self.position..)?;
            let start = self.position + rest.find('<')?;
            let after = self.xml.get(start + 1..)?;
            if after.starts_with('?') || after.starts_with('!') {
                let terminator = if after.starts_with("!--") {
                    "-->"
                } else if after.starts_with("![CDATA[") {
                    "]]>"
                } else {
                    ">"
                };
                let end = after.find(terminator)? + terminator.len();
                self.position = start + 1 + end;
                continue;
            }
            let closing = after.starts_with('/');
            let name_start = start + if closing { 2 } else { 1 };
            let name_rest = self.xml.get(name_start..)?;
            let name_len = name_rest
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '>'))
                .unwrap_or(name_rest.len());
            if name_len == 0 {
                self.position = start + 1;
                continue;
            }
            let name = name_rest.get(..name_len)?;
            let attrs_start = name_start + name_len;
            let tag_end = find_tag_end(self.xml, attrs_start)?;
            let attrs = self.xml.get(attrs_start..tag_end)?;
            let self_closing = !closing && attrs.trim_end().ends_with('/');
            self.position = tag_end + 1;
            return Some(XmlTag {
                name,
                attrs,
                closing,
                self_closing,
                content_start: self.position,
            });
        }
    }
}

fn find_tag_end(xml: &str, from: usize) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut index = from;
    let mut quote: Option<u8> = None;
    while let Some(&byte) = bytes.get(index) {
        match quote {
            Some(active) if byte == active => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            None => {}
        }
        index += 1;
    }
    None
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn decode_entities(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn attribute_value(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '/');
        if rest.is_empty() {
            return None;
        }
        let equal = rest.find('=')?;
        let name = rest.get(..equal)?.trim();
        let after = rest.get(equal + 1..)?.trim_start();
        let quote = after.chars().next()?;
        let (value, consumed) = if quote == '"' || quote == '\'' {
            let value_end = after.get(1..)?.find(quote)? + 1;
            (after.get(1..value_end)?, value_end + 1)
        } else {
            let value_end = after.find(char::is_whitespace).unwrap_or(after.len());
            (after.get(..value_end)?, value_end)
        };
        if name.eq_ignore_ascii_case(key) {
            return Some(decode_entities(value));
        }
        rest = after.get(consumed..)?;
    }
}

fn element_text(xml: &str, content_start: usize) -> Option<&str> {
    let rest = xml.get(content_start..)?;
    let end = rest.find('<').unwrap_or(rest.len());
    rest.get(..end)
}

fn parse_capabilities(xml: &str) -> CapabilityAddresses {
    let mut addresses = CapabilityAddresses::default();
    let mut scanner = TagScanner::new(xml);
    let mut stack: Vec<&str> = Vec::new();
    while let Some(tag) = scanner.next_tag() {
        let local = local_name(tag.name);
        if tag.closing {
            if let Some(position) = stack.iter().rposition(|entry| *entry == local) {
                stack.truncate(position);
            }
            continue;
        }
        if local == "XAddr" && !tag.self_closing {
            let section = stack
                .iter()
                .rev()
                .find(|entry| matches!(**entry, "PTZ" | "Media"))
                .copied();
            let Some(section) = section else { continue };
            let Some(text) = element_text(xml, tag.content_start) else {
                continue;
            };
            let value = decode_entities(text.trim());
            if value.is_empty() {
                continue;
            }
            match section {
                "PTZ" if addresses.ptz.is_none() => addresses.ptz = Some(value),
                "Media" if addresses.media.is_none() => addresses.media = Some(value),
                _ => {}
            }
            continue;
        }
        if !tag.self_closing {
            stack.push(local);
        }
    }
    addresses
}

fn parse_profiles(xml: &str) -> Vec<OnvifProfile> {
    let mut profiles = Vec::new();
    let mut current: Option<OnvifProfile> = None;
    let mut scanner = TagScanner::new(xml);
    while let Some(tag) = scanner.next_tag() {
        let local = local_name(tag.name);
        if local == "Profiles" {
            if tag.closing {
                if let Some(profile) = current.take()
                    && !profile.token.is_empty()
                {
                    profiles.push(profile);
                }
            } else if !tag.self_closing {
                let token = attribute_value(tag.attrs, "token").unwrap_or_default();
                current = Some(OnvifProfile {
                    token,
                    has_ptz: false,
                });
            }
            continue;
        }
        if let Some(profile) = current.as_mut()
            && local == "PTZConfiguration"
        {
            profile.has_ptz = true;
        }
    }
    profiles
}

fn fault_reason(xml: &str) -> Option<String> {
    let mut scanner = TagScanner::new(xml);
    let mut has_fault = false;
    let mut reason: Option<String> = None;
    while let Some(tag) = scanner.next_tag() {
        let local = local_name(tag.name);
        if tag.closing {
            continue;
        }
        if local == "Fault" {
            has_fault = true;
            continue;
        }
        if has_fault
            && reason.is_none()
            && matches!(local, "Text" | "faultstring")
            && !tag.self_closing
            && let Some(text) = element_text(xml, tag.content_start)
        {
            let decoded = decode_entities(text.trim());
            if !decoded.is_empty() {
                reason = Some(decoded);
            }
        }
    }
    if !has_fault {
        return None;
    }
    Some(reason.unwrap_or_else(|| "unknown fault".to_owned()))
}

fn random_nonce() -> [u8; 16] {
    let mut nonce = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    nonce
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        sha1_compress(block, &mut state);
    }
    let mut digest = [0_u8; 20];
    for (index, value) in state.iter().enumerate() {
        let bytes = value.to_be_bytes();
        for (offset, byte) in bytes.iter().enumerate() {
            if let Some(slot) = digest.get_mut(index * 4 + offset) {
                *slot = *byte;
            }
        }
    }
    digest
}

fn sha1_compress(block: &[u8; 64], state: &mut [u32; 5]) {
    let mut words = [0_u32; 80];
    for (index, word) in block.as_chunks::<4>().0.iter().enumerate() {
        if let Some(slot) = words.get_mut(index) {
            *slot = u32::from_be_bytes(*word);
        }
    }
    for index in 16..80 {
        let value = (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
            .rotate_left(1);
        if let Some(slot) = words.get_mut(index) {
            *slot = value;
        }
    }
    let (mut a, mut b, mut c, mut d, mut e) = (state[0], state[1], state[2], state[3], state[4]);
    for (index, &word) in words.iter().enumerate() {
        let (function, constant) = match index {
            0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
            20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
            _ => (b ^ c ^ d, 0xCA62_C1D6),
        };
        let temp = a
            .rotate_left(5)
            .wrapping_add(function)
            .wrapping_add(e)
            .wrapping_add(constant)
            .wrapping_add(word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = temp;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        let indices = [
            first >> 2,
            ((first & 0x03) << 4) | (second >> 4),
            ((second & 0x0F) << 2) | (third >> 6),
            third & 0x3F,
        ];
        for (position, index) in indices.iter().enumerate() {
            if position <= chunk.len() {
                if let Some(character) = TABLE.get(usize::from(*index)) {
                    encoded.push(char::from(*character));
                }
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_rfc_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[test]
    fn base64_matches_rfc_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(
            base64_encode(b"nonce-bytes-1234"),
            "bm9uY2UtYnl0ZXMtMTIzNA=="
        );
    }

    #[test]
    fn wsse_security_digest_matches_known_vector() {
        let auth = OnvifAuth {
            username: "alice",
            password: "s3cret!",
        };
        let header = format_wsse_security(auth, b"nonce-bytes-1234", "2026-01-01T00:00:00Z");
        assert!(header.contains("s:mustUnderstand=\"1\""));
        assert!(header.contains("<wsse:Username>alice</wsse:Username>"));
        assert!(header.contains("axXFL3dvGX53atyNkvckiDcGHCc="));
        assert!(header.contains("bm9uY2UtYnl0ZXMtMTIzNA=="));
        assert!(header.contains("<wsu:Created>2026-01-01T00:00:00Z</wsu:Created>"));
        assert!(!header.contains("s3cret!"));
    }

    #[test]
    fn capabilities_parsing_handles_namespace_prefixes() {
        let xml = r#"
        <s:Envelope xmlns:s="urn:soap" xmlns:trt="urn:media" xmlns:tt="urn:onvif">
          <s:Body><tds:GetCapabilitiesResponse xmlns:tds="urn:device"><tds:Capabilities>
            <tt:Analytics><tt:XAddr>http://cam/onvif/analytics</tt:XAddr></tt:Analytics>
            <tt:Media><tt:XAddr>http://cam/onvif/media_service</tt:XAddr></tt:Media>
            <tt:PTZ><tt:XAddr>http://cam/onvif/ptz_service</tt:XAddr></tt:PTZ>
          </tds:Capabilities></tds:GetCapabilitiesResponse></s:Body>
        </s:Envelope>
        "#;
        let addresses = parse_capabilities(xml);
        assert_eq!(
            addresses.ptz.as_deref(),
            Some("http://cam/onvif/ptz_service")
        );
        assert_eq!(
            addresses.media.as_deref(),
            Some("http://cam/onvif/media_service")
        );
    }

    #[test]
    fn profiles_parsing_requires_ptz_configuration_child() {
        let xml = r#"
        <s:Envelope xmlns:s="urn:soap" xmlns:trt="urn:media" xmlns:tt="urn:onvif"><s:Body>
        <trt:GetProfilesResponse><trt:Profiles token="prof1" fixed="true">
            <tt:Name>MainStream</tt:Name>
        </trt:Profiles><trt:Profiles token="prof2">
            <tt:PTZConfiguration token="ptz0"/>
        </trt:Profiles></trt:GetProfilesResponse>
        </s:Body></s:Envelope>
        "#;
        let profiles = parse_profiles(xml);
        assert_eq!(
            profiles,
            vec![
                OnvifProfile {
                    token: "prof1".to_owned(),
                    has_ptz: false
                },
                OnvifProfile {
                    token: "prof2".to_owned(),
                    has_ptz: true
                },
            ]
        );
        assert_eq!(select_profile(&profiles, ""), Ok("prof2".to_owned()));
        assert_eq!(
            select_profile(&profiles, "prof1"),
            Err("ONVIF profile has no PTZ configuration".to_owned())
        );
        assert_eq!(
            select_profile(&profiles, "missing"),
            Err("ONVIF profile token not found".to_owned())
        );
    }

    #[test]
    fn fault_reason_extracts_soap_text() {
        let xml = r#"<s:Envelope xmlns:s="urn:soap"><s:Body><s:Fault><s:Reason><s:Text xml:lang="en">ter:ActionNotSupported</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>"#;
        assert_eq!(fault_reason(xml).as_deref(), Some("ter:ActionNotSupported"));
        assert_eq!(
            fault_reason("<ok><tt:Text>not a fault</tt:Text></ok>"),
            None
        );
    }

    #[test]
    #[allow(
        clippy::field_reassign_with_default,
        reason = "test mutates one camera config through URL derivation cases"
    )]
    fn device_url_derivation_uses_source_host_and_non_rtsp_port() {
        let mut config = CameraConfig::default();
        config.source_url = "rtsp://user:pass@192.0.2.50:554/stream1".to_owned();
        let (url, origin) = resolve_device_url(&config).expect("derive device URL");
        assert_eq!(url, "http://192.0.2.50/onvif/device_service");
        assert_eq!(origin, "http://192.0.2.50");

        config.source_url = "http://192.0.2.50:8080/video".to_owned();
        let (url, _) = resolve_device_url(&config).expect("derive device URL");
        assert_eq!(url, "http://192.0.2.50:8080/onvif/device_service");

        config.source_url = "rtsps://cam.local/live".to_owned();
        let (url, _) = resolve_device_url(&config).expect("derive device URL");
        assert_eq!(url, "http://cam.local/onvif/device_service");

        config.ptz.device_url = "https://cam.local:8443/custom/device".to_owned();
        config.source_url = "rtsp://192.0.2.50/live".to_owned();
        let (url, origin) = resolve_device_url(&config).expect("explicit device URL");
        assert_eq!(url, "https://cam.local:8443/custom/device");
        assert_eq!(origin, "https://cam.local:8443");

        config.ptz.device_url = "ftp://cam.local/onvif".to_owned();
        assert!(resolve_device_url(&config).is_err());
    }

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}
