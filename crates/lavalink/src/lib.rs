#![doc = include_str!("../README.md")]

pub mod client;
pub mod cluster;
pub mod error;
pub mod filters;
pub mod model;

pub use client::LavalinkClient;
pub use cluster::LavalinkCluster;
pub use error::LavalinkError;
pub use filters::{
    ChannelMix, Distortion, EqBand, Filters, Karaoke, LowPass, Rotation, Timescale, Tremolo,
    Vibrato,
};
pub use model::{
    LavalinkEvent, LoadError, LoadResult, NodeConfig, NodeInfo, NodeStats, Player, PlayerEvent,
    PlayerState, PlaylistData, PlaylistInfo, Track, TrackInfo, UpdatePlayer, UpdatePlayerTrack,
};
