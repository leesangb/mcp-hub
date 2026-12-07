use super::*;
use reqwest::header::HeaderMap;
use tokio::sync::{mpsc, watch};

/// A legacy job can require callbacks on the exact connection that created it.
/// Keep that connection and its replies with the source while agents reconnect.
pub(super) struct Job {
    pub peer: Arc<Peer>,
    raw: V,
    inputs: Mutex<HashMap<String, (V, V)>>,
    result: Mutex<Option<watch::Receiver<Option<Rpc>>>>,
    pub snapshot: Mutex<Option<V>>,
    expires: Option<i64>,
}
impl Job {
    pub fn new(peer: Arc<Peer>, task: &V, mut callbacks: mpsc::UnboundedReceiver<V>) -> Arc<Self> {
        let expires = task["ttl"].as_i64().and_then(|ttl| {
            task["createdAt"]
                .as_str()?
                .parse::<jiff::Timestamp>()
                .ok()?
                .as_millisecond()
                .checked_add(ttl)
        });
        let job = Arc::new(Self {
            peer: peer.clone(),
            raw: task["taskId"].clone(),
            inputs: Default::default(),
            result: Default::default(),
            snapshot: Default::default(),
            expires,
        });
        let weak = Arc::downgrade(&job);
        let stop = peer.stopped.clone();
        tokio::spawn(async move {
            loop {
                let f = tokio::select! {_=stop.cancelled()=>break,f=callbacks.recv()=>match f{Some(f)=>f,None=>break}};
                let Some(job) = weak.upgrade() else { break };
                if f["params"]["_meta"]["io.modelcontextprotocol/related-task"]["taskId"] != job.raw
                {
                    let _ = peer
                        .send(
                            response(&f["id"], Err(rpc_error(-32602, "Unknown related task"))),
                            HeaderMap::new(),
                        )
                        .await;
                    continue;
                }
                let mut req = json!({"method":f["method"],"params":f["params"]});
                if let Some(v) = req["params"].as_object_mut() {
                    v.shift_remove("_meta");
                    v.shift_remove("task");
                }
                job.inputs
                    .lock()
                    .unwrap()
                    .insert(uuid::Uuid::new_v4().to_string(), (req, f["id"].clone()));
            }
        });
        job
    }
    pub fn expired(&self) -> bool {
        self.expires
            .is_some_and(|end| end <= jiff::Timestamp::now().as_millisecond())
    }
    pub fn requests(&self) -> V {
        V::Object(
            self.inputs
                .lock()
                .unwrap()
                .iter()
                .map(|(k, (q, _))| (k.clone(), q.clone()))
                .collect(),
        )
    }
    pub async fn update(&self, responses: &V) -> Rpc {
        for (k, v) in obj(responses) {
            let req = self.inputs.lock().unwrap().remove(k);
            if let Some((_, id)) = req {
                self.peer
                    .send(response(&id, Ok(v.clone())), HeaderMap::new())
                    .await
                    .map_err(|e| rpc_error(-32603, e.to_string()))?;
            }
        }
        Ok(json!({}))
    }
    pub fn result(&self) -> watch::Receiver<Option<Rpc>> {
        let mut result = self.result.lock().unwrap();
        result.get_or_insert_with(||{let(tx,rx)=watch::channel(None);let p=self.peer.clone();let raw=self.raw.clone();tokio::spawn(async move{
            let mut x=p.call("tasks/result",json!({"taskId":raw}),HeaderMap::new());
            let value=loop{tokio::select!{_=p.stopped.cancelled()=>break Err(rpc_error(-32603,"Task connection closed")),f=x.rx.recv()=>match f{Some(f) if f["method"].is_null()=>break frame_result(f),Some(_)=>{},None=>break Err(rpc_error(-32603,"Task connection closed"))}}};tx.send_replace(Some(value));
        });rx}).clone()
    }
    pub fn finish(&self, result: &V) {
        *self.snapshot.lock().unwrap() = Some(result.clone());
        self.peer.stopped.cancel();
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.peer.stopped.cancel();
    }
}
