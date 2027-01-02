//! ONVIF audio output / backchannel detection for network camera speakers.

use hub_core::CameraConfig;

use crate::onvif::{
    FALLBACK_MEDIA_PATH, ONVIF_REQUEST_TIMEOUT, OnvifAuth, SoapRequest, TagScanner,
    accept_same_origin_xaddr, attribute_value, local_name, parse_capabilities, resolve_credentials,
    resolve_device_url, soap_call,
};

/// Result of probing ONVIF for camera audio output or backchannel support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CameraAudioOutput {
    /// The camera advertises an audio output or audio backchannel.
    Detected,
    /// The camera responded but advertises no audio output.
    None,
}

/// Probes a network camera for ONVIF audio output / backchannel support.
pub(crate) async fn detect(
    client: &reqwest::Client,
    config: &CameraConfig,
) -> Result<CameraAudioOutput, String> {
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
    let media_url = accept_same_origin_xaddr(addresses.media, &origin, FALLBACK_MEDIA_PATH);
    let outputs = soap_call(
        client,
        SoapRequest {
            url: &media_url,
            body: "<trt:GetAudioOutputs/>",
            auth,
            timeout: ONVIF_REQUEST_TIMEOUT,
        },
    )
    .await?;
    if has_audio_outputs(&outputs) {
        return Ok(CameraAudioOutput::Detected);
    }
    let profiles = soap_call(
        client,
        SoapRequest {
            url: &media_url,
            body: "<trt:GetProfiles/>",
            auth,
            timeout: ONVIF_REQUEST_TIMEOUT,
        },
    )
    .await?;
    if has_backchannel_markers(&profiles) {
        return Ok(CameraAudioOutput::Detected);
    }
    Ok(CameraAudioOutput::None)
}

fn has_audio_outputs(xml: &str) -> bool {
    let mut scanner = TagScanner::new(xml);
    while let Some(tag) = scanner.next_tag() {
        if !tag.closing
            && local_name(tag.name) == "AudioOutputs"
            && (attribute_value(tag.attrs, "token").is_some() || !tag.self_closing)
        {
            return true;
        }
    }
    false
}

fn has_backchannel_markers(xml: &str) -> bool {
    if xml.to_ascii_lowercase().contains("backchannel") {
        return true;
    }
    let mut scanner = TagScanner::new(xml);
    while let Some(tag) = scanner.next_tag() {
        if tag.closing {
            continue;
        }
        if matches!(
            local_name(tag.name),
            "AudioOutput"
                | "AudioOutputs"
                | "AudioOutputConfiguration"
                | "AudioDecoderConfiguration"
        ) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_outputs_require_an_entry_element() {
        let empty = r#"<s:Envelope><s:Body><trt:GetAudioOutputsResponse/></s:Body></s:Envelope>"#;
        assert!(!has_audio_outputs(empty));
        let empty_list = r#"<s:Envelope><s:Body><trt:GetAudioOutputsResponse></trt:GetAudioOutputsResponse></s:Body></s:Envelope>"#;
        assert!(!has_audio_outputs(empty_list));
        let present = r#"<s:Envelope><s:Body><trt:GetAudioOutputsResponse><trt:AudioOutputs token="out1"/></trt:GetAudioOutputsResponse></s:Body></s:Envelope>"#;
        assert!(has_audio_outputs(present));
    }

    #[test]
    fn backchannel_markers_cover_configurations_and_attributes() {
        assert!(has_backchannel_markers(
            r#"<trt:Profiles token="p"><tt:AudioOutputConfiguration token="a0"/></trt:Profiles>"#
        ));
        assert!(has_backchannel_markers(
            r#"<trt:Profiles token="p"><tt:AudioDecoderConfiguration/></trt:Profiles>"#
        ));
        assert!(has_backchannel_markers(
            r#"<trt:Profiles token="p"><tt:AudioEncoderConfiguration Backchannel="true"/></trt:Profiles>"#
        ));
        assert!(!has_backchannel_markers(
            r#"<trt:Profiles token="p"><tt:VideoEncoderConfiguration/></trt:Profiles>"#
        ));
    }
}
