use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use xcloud::device_info::Resolution;

use crate::settings::PresentPref;

const MAX_PROFILES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StreamProfile {
    pub resolution: Resolution,
    pub max_bitrate_mbps: u32,
    pub present: PresentPref,
    pub present_fps: u32,
    pub audio_buffer_ms: u32,
    pub audio_offset_ms: u32,
    pub playout_ms: u32,
}

impl StreamProfile {
    pub fn merge_into(&self, settings: &mut crate::settings::Settings) {
        settings.resolution = self.resolution;
        settings.max_bitrate_mbps = self.max_bitrate_mbps;
        settings.present = self.present;
        settings.present_fps = self.present_fps;
        settings.audio_buffer_ms = self.audio_buffer_ms;
        settings.audio_offset_ms = self.audio_offset_ms;
        settings.playout_ms = self.playout_ms;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProfileStore {
    profiles: BTreeMap<String, StreamProfile>,
}

impl ProfileStore {
    pub fn console_key(server_id: &str) -> String {
        format!("console:{server_id}")
    }

    pub fn title_key(title_id: &str) -> String {
        format!("title:{title_id}")
    }

    pub fn load(path: &Path) -> Self {
        let Some(data) = std::fs::read(path).ok() else {
            return Self::default();
        };
        let Ok(store) = serde_json::from_slice::<Self>(&data) else {
            return Self::default();
        };
        store.sanitized()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        let result = (|| {
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&StreamProfile> {
        self.profiles.get(key)
    }

    pub fn set(&mut self, key: &str, profile: StreamProfile) -> bool {
        if key.is_empty() {
            return false;
        }
        if !self.profiles.contains_key(key) && self.profiles.len() >= MAX_PROFILES {
            return false;
        }
        self.profiles.insert(key.to_owned(), profile);
        true
    }

    fn sanitized(mut self) -> Self {
        self.profiles.retain(|key, _| !key.is_empty());
        for profile in self.profiles.values_mut() {
            profile.max_bitrate_mbps = profile.max_bitrate_mbps.min(200_000);
            profile.audio_buffer_ms = profile.audio_buffer_ms.clamp(10, 200);
            profile.audio_offset_ms = profile.audio_offset_ms.min(200);
            profile.playout_ms = profile.playout_ms.min(150);
            if !matches!(profile.present_fps, 0 | 24 | 30 | 40 | 60) {
                profile.present_fps = 0;
            }
        }
        while self.profiles.len() > MAX_PROFILES {
            let Some(key) = self.profiles.keys().next().cloned() else {
                break;
            };
            self.profiles.remove(&key);
        }
        self
    }
}
