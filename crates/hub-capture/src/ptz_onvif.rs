//! ONVIF PTZ detection and control over SOAP 1.2.

use std::time::Duration;

use hub_core::CameraConfig;

use crate::onvif::{
    FALLBACK_MEDIA_PATH, ONVIF_REQUEST_TIMEOUT, OnvifAuth, SoapRequest, accept_xaddr,
    parse_capabilities, resolve_credentials, resolve_device_url, soap_call, xml_escape,
};

const ONVIF_CONTROL_TIMEOUT: Duration = Duration::from_secs(2);
const FALLBACK_PTZ_PATH: &str = "/onvif/ptz_service";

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

fn parse_profiles(xml: &str) -> Vec<OnvifProfile> {
    use crate::onvif::{TagScanner, attribute_value, local_name};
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
