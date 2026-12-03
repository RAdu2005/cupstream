//! The app's own settings, kept as JSON in the app's config directory.
//! Settings that belong to the account (start mode, link-room visibility)
//! live on the server instead.

use cupstream_media::audio::AudioMode;
use cupstream_media::encoder::{self, Codec};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_SERVER: &str = "https://cupstream.larp.love";

/// Resolution and frame-rate presets, up to 4K at 60 fps.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Preset {
    #[serde(rename = "720p30")]
    P720_30,
    #[serde(rename = "1080p30")]
    P1080_30,
    #[serde(rename = "1080p60")]
    P1080_60,
    #[serde(rename = "1440p60")]
    P1440_60,
    #[serde(rename = "2160p60")]
    P2160_60,
    /// The source's own size at 60 fps.
    #[serde(rename = "source")]
    Source,
}

impl Preset {
    pub fn height(self) -> Option<u32> {
        match self {
            Preset::P720_30 => Some(720),
            Preset::P1080_30 | Preset::P1080_60 => Some(1080),
            Preset::P1440_60 => Some(1440),
            Preset::P2160_60 => Some(2160),
            Preset::Source => None,
        }
    }

    pub fn fps(self) -> u32 {
        match self {
            Preset::P720_30 | Preset::P1080_30 => 30,
            _ => 60,
        }
    }

    /// The size a 16:9 screen is encoded at; for Source, a guess (1080p)
    /// until the first frame says.
    fn nominal_size(self) -> (u32, u32) {
        let h = self.height().unwrap_or(1080);
        (h * 16 / 9, h)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Audio {
    ExceptDiscord,
    Everything,
    App,
    None,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub server: String,
    pub preset: Preset,
    /// kbit/s; None picks it from the size and frame rate encoded (see
    /// `encoder::auto_bitrate`).
    pub bitrate_kbps: Option<u32>,
    /// "h264" or "av1".
    pub codec: String,
    /// An encoder element; None picks the best one that works.
    pub encoder: Option<String>,
    pub audio: Audio,
    /// The application for Audio::App.
    pub audio_app: String,
    /// Starts and stops the stream, e.g. "Ctrl+Shift+F9"; empty: none.
    pub hotkey: String,
    /// Also send a low-quality version for viewers on slow connections,
    /// when the server takes one.
    pub low_quality: bool,
    /// What to capture on X11 and Windows: "monitor:<n>", "window:<id>".
    pub source: Option<String>,
    /// Where the window's Go live, the tray and the hotkey stream.
    pub room: RoomChoice,
}

/// A room chosen in the window. A chosen room the user may no longer stream
/// in, or the voice channel's while they are in none, falls back to their
/// own.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RoomChoice {
    /// The user's link room.
    #[default]
    Mine,
    /// The room of the Discord voice channel the user is in.
    Voice,
    /// Someone else's room that lets the user co-stream.
    Room { slug: String },
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            // CUPSTREAM_SERVER points a first run at another server, e.g.
            // a development one.
            server: std::env::var("CUPSTREAM_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.into()),
            preset: Preset::P1080_60,
            bitrate_kbps: None,
            codec: "h264".into(),
            encoder: None,
            audio: Audio::Everything,
            audio_app: String::new(),
            hotkey: "Ctrl+Shift+F9".into(),
            low_quality: true,
            source: None,
            room: RoomChoice::Mine,
        }
    }
}

impl Settings {
    pub fn codec(&self) -> Codec {
        if self.codec == "av1" {
            Codec::Av1
        } else {
            Codec::H264
        }
    }

    /// The video bitrate to start with: the user's, or the automatic one
    /// for the preset's nominal size. Once the first frame fixed the size,
    /// the automatic one follows what is encoded (`Live::apply_bitrate`).
    pub fn bitrate(&self) -> u32 {
        self.bitrate_kbps.unwrap_or_else(|| {
            let (w, h) = self.preset.nominal_size();
            encoder::auto_bitrate(self.codec(), w, h, self.preset.fps())
        })
    }

    pub fn audio_mode(&self) -> AudioMode {
        match self.audio {
            Audio::ExceptDiscord => AudioMode::ExceptDiscord,
            Audio::Everything => AudioMode::Everything,
            Audio::App if !self.audio_app.trim().is_empty() => {
                AudioMode::App(self.audio_app.trim().into())
            }
            Audio::App => AudioMode::ExceptDiscord,
            Audio::None => AudioMode::None,
        }
    }

    pub fn load(path: &PathBuf) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &PathBuf) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_choice() {
        // Settings from before the choice stream to the user's room.
        let old: Settings = serde_json::from_str(r#"{"preset":"720p30"}"#).unwrap();
        assert_eq!(old.room, RoomChoice::Mine);

        let room = RoomChoice::Room { slug: "ana".into() };
        let json = serde_json::to_value(&room).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "room", "slug": "ana"}));
        assert_eq!(serde_json::from_value::<RoomChoice>(json).unwrap(), room);
        assert_eq!(
            serde_json::from_str::<RoomChoice>(r#"{"kind":"voice"}"#).unwrap(),
            RoomChoice::Voice
        );
    }
}
