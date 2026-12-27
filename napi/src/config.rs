use chrono::FixedOffset;
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use yaroc_receiver::mqtt::MqttConfig as MqttConfigRs;
use yaroc_receiver::system_info::MacAddress;

/// Maps a human-readable node name to its MAC address.
#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DnsEntry {
    pub name: String,
    /// Hex MAC address (e.g. `"1234567890ab"`) or Meshtastic node ID (e.g. `"!deadbeef"`).
    pub mac_address: String,
}

/// Configuration for connecting to an MQTT broker.
#[napi(object)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MqttConfig {
    pub url: String,
    pub port: u16,
    /// Both `username` and `password` must be set to enable authentication.
    pub username: Option<String>,
    pub password: Option<String>,
    pub keep_alive_secs: u32,
    pub meshtastic_channel: Option<String>,
}

impl From<MqttConfig> for MqttConfigRs {
    fn from(config: MqttConfig) -> Self {
        Self {
            url: config.url,
            port: config.port,
            credentials: match (config.username, config.password) {
                (Some(u), Some(p)) => Some((u, p)),
                _ => None,
            },
            keep_alive: Duration::from_secs(u64::from(config.keep_alive_secs)),
            meshtastic_channel: config.meshtastic_channel,
        }
    }
}

pub(crate) fn parse_dns_entries(
    dns: Vec<DnsEntry>,
) -> std::result::Result<Vec<(String, MacAddress)>, String> {
    dns.into_iter()
        .map(|entry| {
            let mac_address = MacAddress::try_from(entry.mac_address.as_str()).map_err(|_| {
                format!(
                    "Invalid MAC address '{}' for DNS entry '{}'",
                    entry.mac_address, entry.name
                )
            })?;
            Ok((entry.name, mac_address))
        })
        .collect()
}

pub(crate) fn parse_timezone(tz: &str) -> std::result::Result<FixedOffset, String> {
    if tz == "UTC" || tz == "GMT" {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }

    // Try parsing ISO 8601 offset format: +HH:MM or -HH:MM
    let chars: Vec<char> = tz.chars().collect();
    if chars.len() == 6
        && (chars[0] == '+' || chars[0] == '-')
        && chars[3] == ':'
        && let (Ok(hours), Ok(minutes)) = (
            chars[1..3].iter().collect::<String>().parse::<i32>(),
            chars[4..6].iter().collect::<String>().parse::<i32>(),
        )
        && (0..24).contains(&hours)
        && (0..60).contains(&minutes)
    {
        let offset_secs = hours * 3600 + minutes * 60;
        return if chars[0] == '+' {
            FixedOffset::east_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_string())
        } else {
            FixedOffset::west_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_string())
        };
    }

    // Try parsing as integer seconds offset (e.g. 7200 for UTC+2)
    if let Ok(offset_secs) = tz.parse::<i32>() {
        return if offset_secs >= 0 {
            FixedOffset::east_opt(offset_secs).ok_or_else(|| "Offset out of bounds".to_owned())
        } else {
            FixedOffset::west_opt(-offset_secs).ok_or_else(|| "Offset out of bounds".to_owned())
        };
    }

    Err(format!(
        "Invalid timezone offset format: '{tz}'. Supported formats are '+HH:MM', '-HH:MM', '+HHMM', '-HHMM', 'UTC' and 'GMT'."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_timezone() {
        assert_eq!(
            parse_timezone("UTC").unwrap(),
            FixedOffset::east_opt(0).unwrap()
        );
        assert_eq!(
            parse_timezone("GMT").unwrap(),
            FixedOffset::east_opt(0).unwrap()
        );
        assert_eq!(
            parse_timezone("+02:00").unwrap(),
            FixedOffset::east_opt(7200).unwrap()
        );
        assert_eq!(
            parse_timezone("-05:30").unwrap(),
            FixedOffset::west_opt(19800).unwrap()
        );
        assert_eq!(
            parse_timezone("3600").unwrap(),
            FixedOffset::east_opt(3600).unwrap()
        );
        assert_eq!(
            parse_timezone("-7200").unwrap(),
            FixedOffset::west_opt(7200).unwrap()
        );
        for invalid in [
            "Invalid", "+2:00", "+02:0", "+24:00", "+00:60", "86400", "-86400",
        ] {
            assert!(
                parse_timezone(invalid).is_err(),
                "expected Err for {invalid}"
            );
        }
    }

    #[test]
    fn test_mqtt_config_conversion_requires_both_credentials() {
        let base = MqttConfig {
            url: "broker.emqx.io".to_string(),
            port: 1883,
            username: Some("user".to_string()),
            password: None,
            keep_alive_secs: 15,
            meshtastic_channel: Some("LongFast".to_string()),
        };

        let user_only = MqttConfigRs::from(base.clone());
        assert_eq!(user_only.credentials, None);
        assert_eq!(user_only.keep_alive, Duration::from_secs(15));
        assert_eq!(user_only.meshtastic_channel.as_deref(), Some("LongFast"));

        let pass_only = MqttConfigRs::from(MqttConfig {
            username: None,
            password: Some("secret".to_string()),
            ..base.clone()
        });
        assert_eq!(pass_only.credentials, None);

        let both = MqttConfigRs::from(MqttConfig {
            password: Some("secret".to_string()),
            ..base
        });
        assert_eq!(
            both.credentials,
            Some(("user".to_string(), "secret".to_string()))
        );
    }

    #[test]
    fn test_parse_dns_entries() {
        let valid = parse_dns_entries(vec![
            DnsEntry {
                name: "spe01".to_string(),
                mac_address: "1234567890ab".to_string(),
            },
            DnsEntry {
                name: "msh01".to_string(),
                mac_address: "!deadbeef".to_string(),
            },
        ])
        .unwrap();
        assert_eq!(
            valid,
            vec![
                (
                    "spe01".to_string(),
                    MacAddress::try_from("1234567890ab").unwrap()
                ),
                ("msh01".to_string(), MacAddress::Meshtastic(0xdead_beef)),
            ]
        );

        let err = parse_dns_entries(vec![DnsEntry {
            name: "bad01".to_string(),
            mac_address: "not-a-mac".to_string(),
        }])
        .unwrap_err();
        assert!(err.contains("not-a-mac"), "unexpected error: {err}");
        assert!(err.contains("bad01"), "unexpected error: {err}");
    }
}
