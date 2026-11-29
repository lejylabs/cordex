//! Multi-node Lavalink v4 cluster with load-balancing and failover.

use std::collections::HashMap;
use std::sync::Arc;

use cordex_model::id::Id;
use cordex_model::id::marker::GuildMarker;
use parking_lot::RwLock;

use crate::client::LavalinkClient;
use crate::error::LavalinkError;
use crate::model::{LavalinkEvent, NodeConfig, NodeStats};

struct ClusterNode {
    name: Box<str>,
    client: LavalinkClient,
    last_stats: Arc<RwLock<Option<NodeStats>>>,
}

impl ClusterNode {
    fn is_ready(&self) -> bool {
        self.client.session_id().is_some()
    }

    fn penalty(&self) -> u64 {
        let stats = self.last_stats.read();
        match stats.as_ref() {
            Some(s) => u64::from(s.playing_players) * 100 + u64::from(s.players) * 10,
            None => 0,
        }
    }
}

/// Multi-node Lavalink v4 pool that pins each guild to a node, balances new
/// guilds across ready nodes by player load, and fails over automatically when
/// a node disconnects.
#[derive(Clone)]
pub struct LavalinkCluster {
    nodes: Arc<[Arc<ClusterNode>]>,
    guild_nodes: Arc<RwLock<HashMap<Id<GuildMarker>, usize>>>,
}

impl LavalinkCluster {
    /// Connect to a set of `(name, NodeConfig)` Lavalink v4 nodes.
    pub fn connect(
        configs: impl IntoIterator<Item = (impl Into<Box<str>>, NodeConfig)>,
    ) -> Result<Self, LavalinkError> {
        let mut nodes = Vec::new();
        for (name, cfg) in configs {
            let client = LavalinkClient::connect(cfg)?;
            let last_stats = Arc::new(RwLock::new(None));
            let node = Arc::new(ClusterNode {
                name: name.into(),
                client: client.clone(),
                last_stats: Arc::clone(&last_stats),
            });
            let mut rx = client.subscribe();
            tokio::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    if let LavalinkEvent::Stats(stats) = event {
                        *last_stats.write() = Some(stats);
                    }
                }
            });
            nodes.push(node);
        }
        Ok(Self {
            nodes: nodes.into(),
            guild_nodes: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Number of configured nodes.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Look up a node by its configured name.
    #[must_use]
    pub fn node_by_name(&self, name: &str) -> Option<LavalinkClient> {
        self.nodes
            .iter()
            .find(|n| n.name.as_ref() == name)
            .map(|n| n.client.clone())
    }

    /// Return the assigned [`LavalinkClient`] for `guild_id`, or select the
    /// least-loaded ready node (failing over automatically if the previously
    /// assigned node is no longer ready).
    pub fn node_for_guild(
        &self,
        guild_id: Id<GuildMarker>,
    ) -> Result<LavalinkClient, LavalinkError> {
        if let Some(&idx) = self.guild_nodes.read().get(&guild_id)
            && let Some(node) = self.nodes.get(idx)
            && node.is_ready()
        {
            return Ok(node.client.clone());
        }

        let best = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.is_ready())
            .min_by_key(|(_, n)| n.penalty())
            .map(|(idx, n)| (idx, n.client.clone()))
            .ok_or(LavalinkError::NotReady)?;

        self.guild_nodes.write().insert(guild_id, best.0);
        Ok(best.1)
    }

    /// Unpin `guild_id` from its assigned node (e.g. after leaving voice).
    pub fn release_guild(&self, guild_id: Id<GuildMarker>) {
        self.guild_nodes.write().remove(&guild_id);
    }
}
