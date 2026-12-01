use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SseEvent {
    pub event: String,
    pub data: Value,
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<SseEvent>,
    job_throttle: Duration,
    last_job_emit: Arc<Mutex<HashMap<i64, Instant>>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(Duration::from_millis(200))
    }
}

impl EventBus {
    pub fn new(job_throttle: Duration) -> Self {
        let (tx, _) = broadcast::channel(512);
        Self {
            tx,
            job_throttle,
            last_job_emit: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SseEvent> {
        self.tx.subscribe()
    }

    pub fn emit(&self, event_type: &str, data: Value) {
        let _ = self.tx.send(SseEvent {
            event: event_type.to_string(),
            data,
        });
    }

    pub fn emit_job_updated(&self, job_id: i64, job_json: Value, force: bool) {
        if !force && let Ok(mut map) = self.last_job_emit.lock() {
            let now = Instant::now();
            if let Some(prev) = map.get(&job_id)
                && now.duration_since(*prev) < self.job_throttle
            {
                return;
            }
            map.insert(job_id, now);
        } else if let Ok(mut map) = self.last_job_emit.lock() {
            map.insert(job_id, Instant::now());
        }
        self.emit("job.updated", job_json);
    }

    pub fn emit_connected_payload() -> Value {
        json!({ "ok": true })
    }
}
