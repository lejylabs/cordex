//! Lavalink v4 audio filters (`Filters`, `EqBand`, `Timescale`, `Karaoke`, etc.).

use serde::{Deserialize, Serialize};

/// Complete Lavalink v4 filter payload for [`UpdatePlayer`](crate::UpdatePlayer).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filters {
    /// Volume multiplier (`0.0..=5.0`, where `1.0` is 100%).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    /// 15-band equalizer (`0..=14`, gain `-0.25..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equalizer: Option<Vec<EqBand>>,
    /// Karaoke vocal-elimination filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub karaoke: Option<Karaoke>,
    /// Speed, pitch, and playback rate adjustments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timescale: Option<Timescale>,
    /// Tremolo (volume oscillation) filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tremolo: Option<Tremolo>,
    /// Vibrato (pitch oscillation) filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vibrato: Option<Vibrato>,
    /// 8D audio rotation filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<Rotation>,
    /// Distortion filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distortion: Option<Distortion>,
    /// Stereo channel mixing filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_mix: Option<ChannelMix>,
    /// Low-pass filter (suppresses higher frequencies).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_pass: Option<LowPass>,
    /// Custom plugin filters keyed by plugin filter name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_filters: Option<serde_json::Value>,
}

impl Filters {
    /// Empty filter set (clears all active filters when sent to Lavalink).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the filter volume multiplier.
    #[must_use]
    pub const fn volume(mut self, volume: f32) -> Self {
        self.volume = Some(volume);
        self
    }

    /// Set equalizer bands.
    #[must_use]
    pub fn equalizer(mut self, bands: impl Into<Vec<EqBand>>) -> Self {
        self.equalizer = Some(bands.into());
        self
    }

    /// Set karaoke filter.
    #[must_use]
    pub const fn karaoke(mut self, karaoke: Karaoke) -> Self {
        self.karaoke = Some(karaoke);
        self
    }

    /// Set timescale filter (speed / pitch / rate).
    #[must_use]
    pub const fn timescale(mut self, timescale: Timescale) -> Self {
        self.timescale = Some(timescale);
        self
    }

    /// Set tremolo filter.
    #[must_use]
    pub const fn tremolo(mut self, tremolo: Tremolo) -> Self {
        self.tremolo = Some(tremolo);
        self
    }

    /// Set vibrato filter.
    #[must_use]
    pub const fn vibrato(mut self, vibrato: Vibrato) -> Self {
        self.vibrato = Some(vibrato);
        self
    }

    /// Set 8D rotation filter.
    #[must_use]
    pub const fn rotation(mut self, rotation: Rotation) -> Self {
        self.rotation = Some(rotation);
        self
    }

    /// Set distortion filter.
    #[must_use]
    pub const fn distortion(mut self, distortion: Distortion) -> Self {
        self.distortion = Some(distortion);
        self
    }

    /// Set stereo channel-mix filter.
    #[must_use]
    pub const fn channel_mix(mut self, channel_mix: ChannelMix) -> Self {
        self.channel_mix = Some(channel_mix);
        self
    }

    /// Set low-pass filter.
    #[must_use]
    pub const fn low_pass(mut self, low_pass: LowPass) -> Self {
        self.low_pass = Some(low_pass);
        self
    }

    /// Set custom plugin filters.
    #[must_use]
    pub fn plugin_filters(mut self, plugin_filters: serde_json::Value) -> Self {
        self.plugin_filters = Some(plugin_filters);
        self
    }
}

/// One equalizer band (`band` in `0..=14`, `gain` in `-0.25..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    /// Band index (`0..=14`).
    pub band: u8,
    /// Gain (`-0.25..=1.0`).
    pub gain: f32,
}

/// Karaoke vocal-elimination filter parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Karaoke {
    /// Effect level (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<f32>,
    /// Mono level (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mono_level: Option<f32>,
    /// Filter band in Hz.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_band: Option<f32>,
    /// Filter width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter_width: Option<f32>,
}

/// Timescale filter (speed, pitch, playback rate).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Timescale {
    /// Playback speed (`> 0.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// Audio pitch (`> 0.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f64>,
    /// Playback rate (`> 0.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
}

/// Tremolo (volume oscillation) filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Tremolo {
    /// Oscillation frequency (`> 0.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency: Option<f32>,
    /// Oscillation depth (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<f32>,
}

/// Vibrato (pitch oscillation) filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vibrato {
    /// Oscillation frequency (`0.0 < f <= 14.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency: Option<f32>,
    /// Oscillation depth (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<f32>,
}

/// 8D audio rotation filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rotation {
    /// Rotation frequency in Hz (e.g. `0.2`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_hz: Option<f64>,
}

/// Distortion filter parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Distortion {
    /// Sin offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sin_offset: Option<f32>,
    /// Sin scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sin_scale: Option<f32>,
    /// Cos offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cos_offset: Option<f32>,
    /// Cos scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cos_scale: Option<f32>,
    /// Tan offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tan_offset: Option<f32>,
    /// Tan scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tan_scale: Option<f32>,
    /// Overall offset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<f32>,
    /// Overall scale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
}

/// Stereo channel-mix filter parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMix {
    /// Left-to-left factor (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_to_left: Option<f32>,
    /// Left-to-right factor (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_to_right: Option<f32>,
    /// Right-to-left factor (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_to_left: Option<f32>,
    /// Right-to-right factor (`0.0..=1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_to_right: Option<f32>,
}

/// Low-pass filter parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct LowPass {
    /// Smoothing factor (`> 1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smoothing: Option<f32>,
}
