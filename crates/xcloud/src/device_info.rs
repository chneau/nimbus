use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Resolution {
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1080p-hq")]
    #[default]
    P1080Hq,
    #[serde(rename = "720p-hq")]
    P720Hq,
    #[serde(rename = "1440p")]
    P1440,
}

impl Resolution {
    pub const ALL: [Resolution; 5] = [
        Resolution::P720,
        Resolution::P720Hq,
        Resolution::P1080,
        Resolution::P1080Hq,
        Resolution::P1440,
    ];
    pub const CHOICES: [Resolution; 3] = [Resolution::P720, Resolution::P1080, Resolution::P1440];

    pub fn base(self) -> Self {
        match self {
            Resolution::P720Hq => Resolution::P720,
            Resolution::P1080Hq => Resolution::P1080,
            other => other,
        }
    }

    pub fn high_bitrate(self) -> bool {
        matches!(
            self,
            Resolution::P720Hq | Resolution::P1080Hq | Resolution::P1440
        )
    }

    pub fn with_high_bitrate(self, high: bool) -> Self {
        match (self.base(), high) {
            (Resolution::P720, true) => Resolution::P720Hq,
            (Resolution::P1080, true) => Resolution::P1080Hq,
            (base, _) => base,
        }
    }

    pub fn os_name(self) -> &'static str {
        match self {
            Resolution::P720 => "android",
            Resolution::P1080 | Resolution::P1440 => "windows",
            Resolution::P1080Hq | Resolution::P720Hq => "tizen",
        }
    }

    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Resolution::P720 | Resolution::P720Hq => (1280, 720),
            Resolution::P1080 | Resolution::P1080Hq => (1920, 1080),
            Resolution::P1440 => (2560, 1440),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Resolution::P720 => "720p",
            Resolution::P720Hq => "720p (high bitrate)",
            Resolution::P1080 => "1080p",
            Resolution::P1080Hq => "1080p (high bitrate)",
            Resolution::P1440 => "1440p",
        }
    }

    pub fn default_max_kbps(self) -> Option<u32> {
        match self {
            Resolution::P1440 => Some(30_000),
            _ => None,
        }
    }

    pub fn stream_alias(self) -> &'static str {
        match self {
            Resolution::P720 => "720",
            Resolution::P720Hq => "720HQ",
            Resolution::P1080 => "1080",
            Resolution::P1080Hq => "1080HQ",
            Resolution::P1440 => "1440",
        }
    }
}

pub fn device_info(resolution: Resolution) -> String {
    json!({
        "appInfo": {
            "env": {
                "clientAppId": "www.xbox.com",
                "clientAppType": "browser",
                "clientAppVersion": "26.1.97",
                "clientSdkVersion": "10.3.7",
                "httpEnvironment": "prod",
                "sdkInstallId": "",
            }
        },
        "dev": {
            "os": { "name": resolution.os_name(), "ver": "22631.2715", "platform": "desktop" },
            "hw": { "make": "Microsoft", "model": "unknown", "sdktype": "web" },
            "browser": { "browserName": "chrome", "browserVersion": "140.0.3485.54" },
            "displayInfo": {
                "dimensions": { "widthInPixels": 4096, "heightInPixels": 2160 },
                "pixelDensity": { "dpiX": 1, "dpiY": 1 },
            },
        },
    })
    .to_string()
}
