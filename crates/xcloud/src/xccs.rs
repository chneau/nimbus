use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::auth::{XblToken, check};
use crate::error::{Error, Result};

const XCCS: &str = "https://xccs.xboxlive.com";

#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "consoleType")]
    pub console_type: String,
    #[serde(default, rename = "powerState")]
    pub power_state: String,
}

impl Device {
    pub fn is_on(&self) -> bool {
        self.power_state.eq_ignore_ascii_case("On")
    }
}

#[derive(Debug, Deserialize)]
struct DevicesResponse {
    #[serde(default)]
    result: Vec<Device>,
}

#[derive(Debug, Deserialize)]
struct CommandResponse {
    status: CommandStatus,
}

#[derive(Debug, Deserialize)]
struct CommandStatus {
    #[serde(default, rename = "errorCode")]
    error_code: String,
}

pub struct XccsClient {
    http: reqwest::Client,
    token: XblToken,
}

impl XccsClient {
    pub fn new(http: reqwest::Client, token: XblToken) -> Self {
        Self { http, token }
    }

    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        contract: u8,
    ) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{XCCS}{path}"))
            .header("Authorization", self.token.authorization())
            .header("x-xbl-contract-version", contract.to_string())
            .header("x-xbl-client-name", "XboxApp")
            .header("x-xbl-client-type", "UWA")
            .header("x-xbl-client-version", "39.39.22001.0")
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(10))
    }

    pub async fn devices(&self) -> Result<Vec<Device>> {
        let resp = self
            .request(
                reqwest::Method::GET,
                "/lists/devices?queryCurrentDevice=false&includeStorageDevices=true",
                2,
            )
            .send()
            .await?;
        let r: DevicesResponse = check(resp).await?.json().await?;
        Ok(r.result)
    }

    pub async fn wake(&self, server_id: &str) -> Result<()> {
        let body = json!({
            "destination": "Xbox",
            "type": "Power",
            "command": "WakeUp",
            "sessionId": uuid::Uuid::new_v4().to_string(),
            "sourceId": "com.microsoft.smartglass",
            "parameters": [],
            "linkedXboxId": server_id,
        });
        let resp = self
            .request(reqwest::Method::POST, "/commands", 4)
            .header("skillplatform", "RemoteManagement")
            .json(&body)
            .send()
            .await?;
        let r: CommandResponse = check(resp).await?.json().await?;
        if r.status.error_code.eq_ignore_ascii_case("OK") {
            return Ok(());
        }
        Err(Error::Session(format!(
            "console wake rejected: {}",
            r.status.error_code
        )))
    }
}
