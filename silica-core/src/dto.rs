use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReloadJob {
    pub id: String,
    pub status: String,
    pub pct: u8,
    pub phase: String,
    pub message: String,
    pub seq: u64,
}

#[derive(Clone, Debug)]
pub struct PairingTicket {
    pub created_at: u64,
    pub expires_at: u64,
    pub consumed: bool,
    pub endpoint: String,
    pub rpc_port: u16,
}

#[derive(Deserialize)]
pub struct InspectRequest {
    #[serde(alias = "filePath")]
    pub path: String,
    #[serde(alias = "contextLength")]
    pub context_length: Option<u32>,
    #[serde(alias = "kvCacheQuant")]
    pub kv_cache_quant: Option<String>,
}

#[derive(Deserialize)]
pub struct UnregisterRequest {
    #[serde(alias = "workerId")]
    pub id: String,
}

#[derive(Deserialize)]
pub struct ReloadModelRequest {
    #[serde(alias = "model", alias = "modelPath")]
    pub model_path: serde_json::Value,
    #[serde(alias = "tuningConfig")]
    pub config: Option<serde_json::Value>,
    #[serde(default, alias = "enforceFit")]
    pub enforce_fit: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedClusterState {
    pub active_model_path: String,
    pub tuning_config: serde_json::Value,
}

#[derive(Deserialize)]
pub struct FetchUrlRequest {
    pub url: String,
}

pub struct NetworkAuditNode {
    pub node_id: String,
    pub label: String,
    pub ip: String,
    pub link_type: String,
    pub rtt_p95_ms: f64,
    pub bandwidth_mbps: f64,
    pub pkt_loss_pct: f64,
    pub is_master: bool,
    pub pruned: bool,
    pub allocated_layers: u32,
    pub estimated_handoff_ms: f64,
    pub rpc_port: Option<u16>,
}
