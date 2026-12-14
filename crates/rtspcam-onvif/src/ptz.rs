//! Moving a camera: the ONVIF PTZ service (`ContinuousMove`, `Stop`, and the saved positions,
//! which ONVIF calls presets).

use std::time::Duration;

use tokio::net::TcpStream;
use url::Url;

use crate::client::{REQUEST_TIMEOUT, clock_offset, fix_host};
use crate::soap::{NS_PTZ, envelope, escape, post};
use crate::xml::Node;
use crate::{Credentials, OnvifError};

/// How long to wait for a port to accept a connection when looking for the ONVIF service.
const PORT_PROBE: Duration = Duration::from_millis(1500);

/// A position the camera has saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub token: String,
    /// What the camera calls it; the token when it has no name.
    pub name: String,
}

/// The usual device service address on `host` and `port`. IPv6 addresses are bracketed.
pub fn device_service_url(host: &str, port: u16) -> Option<Url> {
    let host = host.trim().trim_matches(['[', ']']);
    let host = if host.contains(':') {
        format!("[{}]", host.split('%').next().unwrap_or(host))
    } else {
        host.to_owned()
    };
    Url::parse(&format!("http://{host}:{port}/onvif/device_service")).ok()
}

/// A camera that can pan and tilt, ready to be moved.
#[derive(Debug, Clone)]
pub struct PtzCamera {
    ptz_url: Url,
    profile: String,
    credentials: Option<Credentials>,
    clock_offset: i64,
    port: u16,
    can_zoom: bool,
}

impl PtzCamera {
    /// Looks for a camera that can pan and tilt at `host`, on each of `ports` in turn.
    ///
    /// Fails with [`OnvifError::NoPtz`] when a camera answers but has no pan or tilt, with
    /// [`OnvifError::Unauthorized`] when it wants another login, and with the last port's
    /// error when nothing answers ONVIF.
    pub async fn find(
        host: &str,
        ports: &[u16],
        credentials: Option<&Credentials>,
    ) -> Result<Self, OnvifError> {
        let mut last = OnvifError::Network("no port to try".to_owned());
        for &port in ports {
            let Some(url) = device_service_url(host, port) else {
                return Err(OnvifError::Network(format!("\"{host}\" is not an address")));
            };
            // A closed or filtered port is skipped quickly instead of waiting out a request.
            if ports.len() > 1 && !accepts(&url).await {
                last = OnvifError::Network(format!("nothing answers on port {port}"));
                continue;
            }
            match Self::connect(&url, credentials).await {
                Ok(camera) => return Ok(camera),
                // The camera was found: other ports won't change the answer.
                Err(e @ (OnvifError::NoPtz | OnvifError::Unauthorized)) => return Err(e),
                Err(e) => {
                    tracing::debug!(port, error = %e, "no ONVIF PTZ on this port");
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// Asks the camera whose device service is at `device_url` for its PTZ service and the
    /// first media profile that can move.
    pub async fn connect(
        device_url: &Url,
        credentials: Option<&Credentials>,
    ) -> Result<Self, OnvifError> {
        let clock_offset = clock_offset(device_url).await?.unwrap_or(0);
        let mut camera = Self {
            ptz_url: device_url.clone(),
            profile: String::new(),
            credentials: credentials.cloned(),
            clock_offset,
            port: device_url.port().unwrap_or(80),
            can_zoom: false,
        };

        let (media, ptz) = camera.services(device_url).await?;
        let reply = camera
            .call(media.as_ref().unwrap_or(device_url), "<trt:GetProfiles/>")
            .await?;
        let mut profiles = Vec::new();
        reply.find_all("Profiles", &mut profiles);
        let Some((token, config)) = profiles.iter().find_map(|p| {
            let config = p.child("PTZConfiguration")?;
            Some((p.attr("token")?, config))
        }) else {
            return Err(OnvifError::NoPtz);
        };
        camera.profile = token.to_owned();
        camera.can_zoom = config.find("DefaultContinuousZoomVelocitySpace").is_some()
            || config.find("ZoomLimits").is_some();
        // A profile that can move but no separate service: small cameras serve everything
        // from the device address.
        camera.ptz_url = ptz.unwrap_or_else(|| device_url.clone());
        Ok(camera)
    }

    /// The media and PTZ service addresses, from `GetCapabilities`, else `GetServices`.
    async fn services(&self, device_url: &Url) -> Result<(Option<Url>, Option<Url>), OnvifError> {
        let usable = |xaddr: Option<&str>| {
            xaddr
                .map(|x| fix_host(x, device_url))
                .and_then(|x| Url::parse(&x).ok())
        };
        let body = "<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>";
        match self.call(device_url, body).await {
            Ok(reply) => {
                let of = |name: &str| {
                    reply
                        .path(&["Body", "GetCapabilitiesResponse", "Capabilities", name])
                        .and_then(|n| n.text_of("XAddr"))
                };
                let (media, ptz) = (usable(of("Media")), usable(of("PTZ")));
                if media.is_some() || ptz.is_some() {
                    return Ok((media, ptz));
                }
            }
            Err(OnvifError::Unauthorized) => return Err(OnvifError::Unauthorized),
            Err(e) => tracing::debug!(error = %e, "GetCapabilities failed"),
        }
        let body = "<tds:GetServices><tds:IncludeCapability>false</tds:IncludeCapability></tds:GetServices>";
        match self.call(device_url, body).await {
            Ok(reply) => {
                let mut services = Vec::new();
                reply.find_all("Service", &mut services);
                let of = |namespace: &str| {
                    services
                        .iter()
                        .find(|s| s.text_of("Namespace") == Some(namespace))
                        .and_then(|s| s.text_of("XAddr"))
                };
                Ok((
                    usable(of("http://www.onvif.org/ver10/media/wsdl")),
                    usable(of(NS_PTZ)),
                ))
            }
            Err(OnvifError::Unauthorized) => Err(OnvifError::Unauthorized),
            Err(_) => Ok((None, None)),
        }
    }

    async fn call(&self, url: &Url, body: &str) -> Result<Node, OnvifError> {
        let auth = self
            .credentials
            .as_ref()
            .map(|c| (c.username.as_str(), c.password.as_str(), self.clock_offset));
        let reply = post(url, &envelope(body, auth), REQUEST_TIMEOUT).await?;
        Node::parse(&reply)
    }

    /// The port the camera answered ONVIF on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether the camera says it can zoom too.
    pub fn can_zoom(&self) -> bool {
        self.can_zoom
    }

    /// Starts moving and keeps going until [`stop`](Self::stop). Each of `pan` (right is
    /// positive), `tilt` (up is positive) and `zoom` (in is positive) is a speed from -1 to 1.
    pub async fn start_move(&self, pan: f32, tilt: f32, zoom: f32) -> Result<(), OnvifError> {
        let speed = |v: f32| {
            if v.is_finite() {
                v.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        };
        let mut velocity = format!(
            "<tt:PanTilt x=\"{:.2}\" y=\"{:.2}\"/>",
            speed(pan),
            speed(tilt)
        );
        if self.can_zoom {
            velocity.push_str(&format!("<tt:Zoom x=\"{:.2}\"/>", speed(zoom)));
        }
        let body = format!(
            "<tptz:ContinuousMove><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Velocity>{velocity}</tptz:Velocity></tptz:ContinuousMove>",
            escape(&self.profile)
        );
        self.call(&self.ptz_url, &body).await.map(drop)
    }

    /// Stops any movement.
    pub async fn stop(&self) -> Result<(), OnvifError> {
        let body = format!(
            "<tptz:Stop><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom></tptz:Stop>",
            escape(&self.profile)
        );
        self.call(&self.ptz_url, &body).await.map(drop)
    }

    /// The positions the camera has saved, in the camera's order.
    pub async fn presets(&self) -> Result<Vec<Preset>, OnvifError> {
        let body = format!(
            "<tptz:GetPresets><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetPresets>",
            escape(&self.profile)
        );
        let reply = self.call(&self.ptz_url, &body).await?;
        let mut nodes = Vec::new();
        reply.find_all("Preset", &mut nodes);
        Ok(nodes
            .into_iter()
            .filter_map(|n| {
                let token = n.attr("token")?.to_owned();
                let name = n
                    .text_of("Name")
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&token)
                    .to_owned();
                Some(Preset { token, name })
            })
            .collect())
    }

    /// Moves to a saved position.
    pub async fn goto_preset(&self, token: &str) -> Result<(), OnvifError> {
        let body = format!(
            "<tptz:GotoPreset><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken></tptz:GotoPreset>",
            escape(&self.profile),
            escape(token)
        );
        self.call(&self.ptz_url, &body).await.map(drop)
    }

    /// Saves where the camera points now as a new position called `name`, and returns its
    /// token (empty if the camera doesn't say).
    pub async fn save_preset(&self, name: &str) -> Result<String, OnvifError> {
        let body = format!(
            "<tptz:SetPreset><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetName>{}</tptz:PresetName></tptz:SetPreset>",
            escape(&self.profile),
            escape(name)
        );
        let reply = self.call(&self.ptz_url, &body).await?;
        Ok(reply.text_of("PresetToken").unwrap_or_default().to_owned())
    }
}

/// Whether something accepts TCP connections where `url` points.
async fn accepts(url: &Url) -> bool {
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let connect = TcpStream::connect((host.trim_matches(['[', ']']), port));
    matches!(tokio::time::timeout(PORT_PROBE, connect).await, Ok(Ok(_)))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    /// What the fake camera can do.
    #[derive(Clone, Copy)]
    struct Kind {
        ptz: bool,
        zoom: bool,
        login: bool,
    }

    struct Fake {
        port: u16,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        fn sent(&self) -> String {
            self.requests.lock().unwrap().join("\n")
        }
    }

    async fn fake(kind: Kind) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = requests.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let body = loop {
                        let n = stream.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let want = head
                                .to_lowercase()
                                .split("content-length:")
                                .nth(1)
                                .and_then(|r| r.split_whitespace().next()?.parse::<usize>().ok())
                                .unwrap_or(0);
                            if body.len() >= want {
                                break body.to_owned();
                            }
                        }
                    };
                    log.lock().unwrap().push(body.clone());
                    let (status, xml) = respond(&body, port, kind);
                    let out = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
                        xml.len()
                    );
                    let _ = stream.write_all(out.as_bytes()).await;
                });
            }
        });
        Fake { port, requests }
    }

    fn wrap(inner: &str) -> String {
        format!(
            r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:tds="d" xmlns:trt="m" xmlns:tptz="p" xmlns:tt="t"><s:Body>{inner}</s:Body></s:Envelope>"#
        )
    }

    fn respond(body: &str, port: u16, kind: Kind) -> (&'static str, String) {
        let ok = "200 OK";
        if body.contains("GetSystemDateAndTime") {
            return (ok, wrap("<tds:GetSystemDateAndTimeResponse/>"));
        }
        if kind.login && !body.contains("UsernameToken") {
            return (
                "400 Bad Request",
                wrap(
                    "<s:Fault><s:Code><s:Value>s:Sender</s:Value><s:Subcode><s:Value>ter:NotAuthorized</s:Value></s:Subcode></s:Code><s:Reason><s:Text>no</s:Text></s:Reason></s:Fault>",
                ),
            );
        }
        let inner = if body.contains("GetCapabilities") {
            let ptz = if kind.ptz {
                format!("<tt:PTZ><tt:XAddr>http://0.0.0.0:{port}/onvif/ptz</tt:XAddr></tt:PTZ>")
            } else {
                String::new()
            };
            format!(
                "<tds:GetCapabilitiesResponse><tds:Capabilities><tt:Media><tt:XAddr>http://127.0.0.1:{port}/onvif/media</tt:XAddr></tt:Media>{ptz}</tds:Capabilities></tds:GetCapabilitiesResponse>"
            )
        } else if body.contains("GetProfiles") {
            let zoom = if kind.zoom {
                "<tt:DefaultContinuousZoomVelocitySpace>z</tt:DefaultContinuousZoomVelocitySpace>"
            } else {
                ""
            };
            let config = if kind.ptz {
                format!(
                    "<tt:PTZConfiguration token=\"ptz0\"><tt:Name>ptz</tt:Name>{zoom}</tt:PTZConfiguration>"
                )
            } else {
                String::new()
            };
            format!(
                "<trt:GetProfilesResponse><trt:Profiles token=\"audio\"><tt:Name>a</tt:Name></trt:Profiles><trt:Profiles token=\"profile_1\"><tt:Name>main</tt:Name>{config}</trt:Profiles></trt:GetProfilesResponse>"
            )
        } else if body.contains("GetPresets") {
            "<tptz:GetPresetsResponse><tptz:Preset token=\"1\"><tt:Name>Front door</tt:Name></tptz:Preset><tptz:Preset token=\"2\"><tt:Name> </tt:Name></tptz:Preset></tptz:GetPresetsResponse>".to_owned()
        } else if body.contains("SetPreset") {
            "<tptz:SetPresetResponse><tptz:PresetToken>7</tptz:PresetToken></tptz:SetPresetResponse>".to_owned()
        } else if body.contains("ContinuousMove") {
            "<tptz:ContinuousMoveResponse/>".to_owned()
        } else if body.contains("GotoPreset") {
            "<tptz:GotoPresetResponse/>".to_owned()
        } else if body.contains("<tptz:Stop>") {
            "<tptz:StopResponse/>".to_owned()
        } else {
            return (
                "500 Error",
                wrap("<s:Fault><s:Reason><s:Text>unknown</s:Text></s:Reason></s:Fault>"),
            );
        };
        (ok, wrap(&inner))
    }

    const PTZ: Kind = Kind {
        ptz: true,
        zoom: false,
        login: false,
    };

    #[tokio::test]
    async fn moves_stops_and_uses_saved_positions() {
        let fake = fake(PTZ).await;
        let camera = PtzCamera::find("127.0.0.1", &[fake.port], None)
            .await
            .unwrap();
        assert_eq!(camera.port(), fake.port);
        assert!(!camera.can_zoom());

        camera.start_move(-0.5, 2.0, 1.0).await.unwrap();
        camera.stop().await.unwrap();
        let sent = fake.sent();
        assert!(sent.contains("<tptz:ProfileToken>profile_1</tptz:ProfileToken>"));
        // Speeds are limited to the range ONVIF allows; no zoom for a camera without it.
        assert!(sent.contains("<tt:PanTilt x=\"-0.50\" y=\"1.00\"/></tptz:Velocity>"));
        assert!(sent.contains("<tptz:Stop>"));

        let presets = camera.presets().await.unwrap();
        assert_eq!(
            presets,
            [
                Preset {
                    token: "1".into(),
                    name: "Front door".into()
                },
                // No name: the token stands in.
                Preset {
                    token: "2".into(),
                    name: "2".into()
                },
            ]
        );
        camera.goto_preset("1").await.unwrap();
        assert_eq!(camera.save_preset("Sofa & <TV>").await.unwrap(), "7");
        let sent = fake.sent();
        assert!(sent.contains("<tptz:PresetToken>1</tptz:PresetToken>"));
        assert!(sent.contains("<tptz:PresetName>Sofa &amp; &lt;TV&gt;</tptz:PresetName>"));
    }

    #[tokio::test]
    async fn the_ptz_address_is_fixed_and_zoom_is_noticed() {
        let fake = fake(Kind { zoom: true, ..PTZ }).await;
        let camera = PtzCamera::find("127.0.0.1", &[fake.port], None)
            .await
            .unwrap();
        // The camera said 0.0.0.0; the host it was reached on is used.
        assert_eq!(camera.ptz_url.host_str(), Some("127.0.0.1"));
        assert_eq!(camera.ptz_url.path(), "/onvif/ptz");
        assert!(camera.can_zoom());
        camera.start_move(0.0, 0.0, -1.0).await.unwrap();
        assert!(fake.sent().contains("<tt:Zoom x=\"-1.00\"/>"));
    }

    #[tokio::test]
    async fn a_camera_without_pan_and_tilt_says_so() {
        let fake = fake(Kind { ptz: false, ..PTZ }).await;
        let found = PtzCamera::find("127.0.0.1", &[fake.port], None).await;
        assert_eq!(found.unwrap_err(), OnvifError::NoPtz);
    }

    #[tokio::test]
    async fn closed_ports_are_skipped_and_the_login_is_used() {
        let fake = fake(Kind { login: true, ..PTZ }).await;
        // Port 1 is closed: the search goes on to the next one.
        let ports = [1, fake.port];
        assert_eq!(
            PtzCamera::find("127.0.0.1", &ports, None)
                .await
                .unwrap_err(),
            OnvifError::Unauthorized
        );
        let credentials = Credentials {
            username: "admin".into(),
            password: "pw".into(),
        };
        let camera = PtzCamera::find("127.0.0.1", &ports, Some(&credentials))
            .await
            .unwrap();
        assert_eq!(camera.port(), fake.port);
        assert!(!format!("{camera:?}").contains("\"pw\""));

        assert!(matches!(
            PtzCamera::find("127.0.0.1", &[1], None).await,
            Err(OnvifError::Network(_)) | Err(OnvifError::Timeout)
        ));
    }

    #[test]
    fn device_addresses() {
        let url = device_service_url("192.168.8.78", 2020).unwrap();
        assert_eq!(
            url.as_str(),
            "http://192.168.8.78:2020/onvif/device_service"
        );
        let url = device_service_url("fe80::1%eth0", 80).unwrap();
        assert_eq!(url.host_str(), Some("[fe80::1]"));
        assert!(device_service_url("not an address", 80).is_none());
    }
}
