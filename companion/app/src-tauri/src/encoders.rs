//! Which encoders work on this computer, remembered between launches.
//! Checking encodes test frames with every encoder, which takes seconds,
//! so the result is kept in the app's config directory with the
//! fingerprint of what decides it (`encoder::fingerprint`: the GPUs, the
//! drivers, the GStreamer elements installed). The app checks again when
//! the fingerprint changes, a week after the last check, when going live
//! contradicts the result, and when the user asks.

use cupstream_media::encoder::{self, Candidate, Codec};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a result is trusted while the fingerprint stays the same, for
/// changes it does not see (a driver update on Windows, say).
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// One check of the encoders installed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    /// The app's version and `encoder::fingerprint` when checked.
    pub fingerprint: String,
    /// Seconds since the Unix epoch.
    pub checked_at: u64,
    pub results: Vec<Outcome>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub factory: String,
    /// Why the encoder does not work; None when it does.
    pub error: Option<String>,
}

/// The fingerprint a check is kept under: the app's version too, because
/// a new version may probe differently or know other encoders.
pub fn fingerprint() -> String {
    format!(
        "app {}\n{}",
        env!("CARGO_PKG_VERSION"),
        encoder::fingerprint()
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Checked {
    /// Probes every installed encoder (blocking, seconds).
    pub fn run(fingerprint: String) -> Self {
        let results = encoder::report()
            .into_iter()
            .filter(|(_, r)| r.as_ref().err().is_none_or(|e| e != "not installed"))
            .map(|(c, r)| Outcome {
                factory: c.factory.into(),
                error: r.err(),
            })
            .collect();
        Self {
            fingerprint,
            checked_at: now(),
            results,
        }
    }

    /// A check saved earlier, if there is one.
    pub fn load(path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        serde_json::from_slice(&data)
            .inspect_err(|e| tracing::warn!("ignoring {}: {e}", path.display()))
            .ok()
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// Whether the check still holds for this fingerprint at `now`.
    pub fn valid(&self, fingerprint: &str, now: u64) -> bool {
        self.fingerprint == fingerprint
            && self.checked_at <= now
            && now - self.checked_at < MAX_AGE.as_secs()
    }

    pub fn valid_now(&self, fingerprint: &str) -> bool {
        self.valid(fingerprint, now())
    }

    /// The encoders that worked, with their candidate.
    pub fn working(&self) -> impl Iterator<Item = &'static Candidate> + '_ {
        self.results
            .iter()
            .filter(|o| o.error.is_none())
            .filter_map(|o| Candidate::by_factory(&o.factory))
    }

    /// Whether some encoder for `codec` worked.
    pub fn supports(&self, codec: Codec) -> bool {
        self.working().any(|c| c.codec == codec)
    }

    /// Whether the check said `factory` works; None if it was not checked.
    pub fn works(&self, factory: &str) -> Option<bool> {
        self.results
            .iter()
            .find(|o| o.factory == factory)
            .map(|o| o.error.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(results: &[(&str, bool)]) -> Checked {
        Checked {
            fingerprint: "fp".into(),
            checked_at: 1_000,
            results: results
                .iter()
                .map(|(f, ok)| Outcome {
                    factory: (*f).into(),
                    error: (!ok).then(|| "failed".into()),
                })
                .collect(),
        }
    }

    #[test]
    fn valid_while_the_fingerprint_holds_for_a_week() {
        let c = checked(&[]);
        assert!(c.valid("fp", 1_000));
        assert!(c.valid("fp", 1_000 + MAX_AGE.as_secs() - 1));
        assert!(!c.valid("fp", 1_000 + MAX_AGE.as_secs()));
        assert!(!c.valid("other", 1_000));
        // A clock set back: check again rather than trust it for longer.
        assert!(!c.valid("fp", 999));
    }

    #[test]
    fn supports_a_codec_when_one_of_its_encoders_worked() {
        let av1 = encoder::CANDIDATES
            .iter()
            .find(|c| c.codec == Codec::Av1)
            .map(|c| c.factory);
        let h264 = encoder::CANDIDATES
            .iter()
            .find(|c| c.codec == Codec::H264)
            .unwrap()
            .factory;
        let c = checked(&[(h264, true)]);
        assert!(c.supports(Codec::H264));
        assert!(!c.supports(Codec::Av1));
        assert_eq!(c.works(h264), Some(true));
        assert_eq!(c.works("nothing"), None);
        if let Some(av1) = av1 {
            let c = checked(&[(h264, true), (av1, false)]);
            assert!(!c.supports(Codec::Av1));
            assert_eq!(c.works(av1), Some(false));
            let c = checked(&[(av1, true)]);
            assert!(c.supports(Codec::Av1));
        }
    }

    #[test]
    fn saves_and_loads() {
        let dir = std::env::temp_dir().join(format!("cupstream-encoders-{}", std::process::id()));
        let path = dir.join("encoders.json");
        let c = checked(&[("x264enc", true), ("vaav1enc", false)]);
        c.save(&path).unwrap();
        let back = Checked::load(&path).unwrap();
        assert_eq!(back.fingerprint, "fp");
        assert_eq!(back.results.len(), 2);
        assert_eq!(back.results[1].error.as_deref(), Some("failed"));
        std::fs::write(&path, "not json").unwrap();
        assert!(Checked::load(&path).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
