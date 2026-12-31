//! In-memory local/offline web session engine (`LocalSession`).
//!
//! Runs identically on native (for unit tests) and `wasm32-unknown-unknown` (inside a browser
//! Web Worker backed by IndexedDB). Delegates request parsing, game routes, and replays to
//! [`crate::web::session`] and [`crate::store`] so offline play stays bit-for-bit compatible
//! with `hexfield-web` and the CLI.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::ai::AIPlayer;
use crate::record::{Record, now_unix_f64};
use crate::store::{self, GameSummary};
use crate::web::session::{JsonBody, NewGameOptions, ReplayInner, RouteError, WebGameInner};

const MAX_LOCAL_LIVE: usize = 6;
const MAX_LOCAL_REPLAYS: usize = 4;

struct LocalGame {
    inner: WebGameInner,
    reviewer: Option<AIPlayer>,
}

/// Self-contained offline session host speaking the same JSON wire format as `server.rs`.
#[derive(Default)]
pub struct LocalSession {
    saves: HashMap<String, String>,
    games: HashMap<String, LocalGame>,
    replays: HashMap<String, ReplayInner>,
    latest: Option<String>,
}

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(default)]
    route: String,
    #[serde(default)]
    body: Option<Box<RawValue>>,
    #[serde(default)]
    query: Map<String, Value>,
    #[serde(default)]
    token: Option<String>,
}

struct RpcOutcome {
    data: Value,
    save: Option<(String, String)>,
    delete_id: Option<String>,
}

impl RpcOutcome {
    fn ok(data: Value) -> Self {
        Self {
            data,
            save: None,
            delete_id: None,
        }
    }
}

impl LocalSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Dispatch a single JSON RPC envelope and return a JSON response envelope.
    pub fn dispatch(&mut self, raw: &str) -> String {
        let req: RpcRequest = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => {
                return json!({
                    "ok": false,
                    "status": 400,
                    "error": format!("malformed request: {e}"),
                })
                .to_string();
            }
        };
        let body = match JsonBody::from_raw(req.body.as_deref()) {
            Ok(b) => b,
            Err(e) => {
                return json!({
                    "ok": false,
                    "status": 400,
                    "error": format!("malformed body: {e}"),
                })
                .to_string();
            }
        };
        let query: HashMap<String, String> = req
            .query
            .into_iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => Some((k, s)),
                Value::Number(n) => Some((k, n.to_string())),
                Value::Bool(b) => Some((k, b.to_string())),
                _ => None,
            })
            .collect();
        let token = req.token.as_deref().filter(|s| !s.is_empty());

        match self.handle(&req.route, &query, &body, token) {
            Ok(out) => {
                let mut env = Map::new();
                env.insert("ok".to_string(), Value::Bool(true));
                env.insert("data".to_string(), out.data);
                if let Some((id, text)) = out.save {
                    env.insert("save".to_string(), json!({ "id": id, "text": text }));
                }
                if let Some(id) = out.delete_id {
                    env.insert("delete_id".to_string(), Value::String(id));
                }
                Value::Object(env).to_string()
            }
            Err(err) => json!({
                "ok": false,
                "status": err.status,
                "error": err.message,
            })
            .to_string(),
        }
    }

    fn handle(
        &mut self,
        route: &str,
        query: &HashMap<String, String>,
        body: &JsonBody,
        token: Option<&str>,
    ) -> Result<RpcOutcome, RouteError> {
        match route {
            "hydrate" => self.handle_hydrate(body),
            "drain_review" => self.handle_drain_review(query),
            "new" => self.handle_new(body),
            "games" => self.handle_games(),
            "stats" => self.handle_stats(),
            "delete" => self.handle_delete(query, body),
            "import" => self.handle_import(body),
            "export" => self.handle_export(query, body),
            "resume" => self.handle_resume(query, body),
            "branch" => self.handle_branch(query, body),
            "replay" | "replay_hint" => self.handle_replay(route == "replay_hint", query),
            _ => self.handle_game_route(route, query, body, token),
        }
    }

    fn handle_hydrate(&mut self, body: &JsonBody) -> Result<RpcOutcome, RouteError> {
        self.saves.clear();
        self.games.clear();
        self.replays.clear();
        self.latest = None;
        if let Some(Value::Array(arr)) = body.get_value("saves") {
            for item in arr {
                if let (Some(id), Some(text)) = (
                    item.get("id").and_then(Value::as_str),
                    item.get("text").and_then(Value::as_str),
                ) && store::is_valid_id(id)
                {
                    self.saves.insert(id.to_string(), text.to_string());
                }
            }
        }
        if let Some(newest) = self.list_summaries(1).pop() {
            self.latest = Some(newest.id);
        }
        Ok(RpcOutcome::ok(json!({ "count": self.saves.len() })))
    }

    fn handle_drain_review(
        &mut self,
        query: &HashMap<String, String>,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = query
            .get("g")
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| self.latest.clone());
        let Some(gid) = gid else {
            return Ok(RpcOutcome::ok(json!({ "pending": 0, "done": false })));
        };
        let Some(lg) = self.games.get_mut(&gid) else {
            return Ok(RpcOutcome::ok(json!({ "pending": 0, "done": false })));
        };
        if lg.inner.reviewing() == 0 {
            return Ok(RpcOutcome::ok(json!({ "pending": 0, "done": false })));
        }
        let reviewer = lg.reviewer.get_or_insert_with(|| {
            AIPlayer::hard(
                Arc::clone(&lg.inner.table.s.board),
                Some(&lg.inner.table.seed),
            )
        });
        let did = lg.inner.drain_one_review(reviewer);
        let pending = lg.inner.reviewing();
        let save = lg.inner.take_local_save().map(|text| {
            self.saves.insert(gid.clone(), text.clone());
            (gid, text)
        });
        Ok(RpcOutcome {
            data: json!({ "pending": pending, "done": did }),
            save,
            delete_id: None,
        })
    }

    fn open_and_persist(&mut self, mut inner: WebGameInner) -> Result<RpcOutcome, RouteError> {
        let gid = inner.table.gid.clone();
        let payload = inner.prepare_save_payload();
        self.saves.insert(gid.clone(), payload.clone());
        let mut out = inner.open_view(false, 0)?;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("own".to_string(), Value::Bool(true));
        }
        self.insert_live(gid.clone(), inner);
        Ok(RpcOutcome {
            data: out,
            save: Some((gid, payload)),
            delete_id: None,
        })
    }

    fn handle_new(&mut self, body: &JsonBody) -> Result<RpcOutcome, RouteError> {
        let opts = NewGameOptions::from_json(body, false, None)?;
        let inner = WebGameInner::new_local(opts)?;
        self.open_and_persist(inner)
    }

    fn handle_games(&self) -> Result<RpcOutcome, RouteError> {
        let other_versions = self
            .saves
            .values()
            .filter(|t| store::is_other_version_json(t))
            .count();
        let out: Vec<Value> = self
            .list_summaries(60)
            .into_iter()
            .map(|g| {
                let is_live = self.games.contains_key(&g.id);
                store::summary_to_json(g, is_live)
            })
            .collect();
        Ok(RpcOutcome::ok(json!({
            "games": out,
            "other_versions": other_versions,
        })))
    }

    fn handle_stats(&self) -> Result<RpcOutcome, RouteError> {
        let stats = store::stats_from_summaries(self.list_summaries(200));
        Ok(RpcOutcome::ok(
            serde_json::to_value(stats).expect("StatsResult serializes"),
        ))
    }

    fn handle_delete(
        &mut self,
        query: &HashMap<String, String>,
        body: &JsonBody,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = extract_id(query, body);
        if !store::is_valid_id(&gid) {
            return Err(RouteError::bad("can't open that game: bad game id"));
        }
        self.games.remove(&gid);
        self.replays.remove(&gid);
        if self.latest.as_deref() == Some(gid.as_str()) {
            self.latest = None;
        }
        let deleted = self.saves.remove(&gid).is_some();
        Ok(RpcOutcome {
            data: json!({ "deleted": deleted }),
            save: None,
            delete_id: Some(gid),
        })
    }

    fn handle_import(&mut self, body: &JsonBody) -> Result<RpcOutcome, RouteError> {
        let raw_owned;
        let raw: &str = if let Some(s) = body.get_str("raw_record") {
            raw_owned = s;
            &raw_owned
        } else if let Some(r) = body.get_raw("record") {
            r.get()
        } else {
            return Err(RouteError::bad(
                "can't open that game: not a Hexfield game file",
            ));
        };
        let mut rec = Record::loads(raw)
            .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
        rec.replay(None)
            .map_err(|e| RouteError::bad(e.to_string()))?;
        rec.meta
            .insert("updated".to_string(), Value::from(now_unix_f64()));
        let new_gid = store::new_id();
        let mut extra = Map::new();
        extra.insert("live".to_string(), Value::Object(Map::new()));
        let payload = rec.dumps_with_extra(Some(&extra));
        self.saves.insert(new_gid.clone(), payload.clone());
        Ok(RpcOutcome {
            data: json!({ "id": new_gid }),
            save: Some((new_gid, payload)),
            delete_id: None,
        })
    }

    fn handle_export(
        &mut self,
        query: &HashMap<String, String>,
        body: &JsonBody,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = extract_id(query, body);
        self.flush_live(&gid);
        let text = self
            .saves
            .get(&gid)
            .ok_or_else(|| RouteError::bad("can't open that game: no such saved game"))?;
        let (rec, _) = Record::loads_with_live(text)
            .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
        Ok(RpcOutcome::ok(json!({
            "filename": format!("hexfield-{gid}.json"),
            "text": rec.dumps(),
        })))
    }

    fn handle_resume(
        &mut self,
        query: &HashMap<String, String>,
        body: &JsonBody,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = extract_id(query, body);
        if !self.games.contains_key(&gid) {
            self.load_live(&gid)?;
        }
        self.latest = Some(gid.clone());
        let lg = self
            .games
            .get(&gid)
            .ok_or_else(|| RouteError::bad("no such saved game"))?;
        let mut out = lg.inner.open_view(false, 0)?;
        if let Some(obj) = out.as_object_mut() {
            obj.insert("own".to_string(), Value::Bool(true));
        }
        Ok(RpcOutcome::ok(out))
    }

    fn handle_branch(
        &mut self,
        query: &HashMap<String, String>,
        body: &JsonBody,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = extract_id(query, body);
        let Some(entry) = body.get_i64_strict("entry").filter(|&n| n >= 0) else {
            return Err(RouteError::bad("entry must be a number"));
        };
        self.flush_live(&gid);
        let text = self
            .saves
            .get(&gid)
            .ok_or_else(|| RouteError::bad("can't open that game: no such saved game"))?;
        let (orig, _) = Record::loads_with_live(text)
            .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
        let rec = orig.branch(&gid, entry as usize);
        let inner = WebGameInner::from_local_record(rec, Some(Map::new()), None, true)?;
        self.open_and_persist(inner)
    }

    fn handle_replay(
        &mut self,
        is_hint: bool,
        query: &HashMap<String, String>,
    ) -> Result<RpcOutcome, RouteError> {
        let gid = query.get("id").cloned().unwrap_or_default();
        let live_key = self.games.get_mut(&gid).map(|lg| {
            let payload = lg.inner.prepare_save_payload();
            self.saves.insert(gid.clone(), payload);
            lg.inner.table.cache_key()
        });
        let stale = self
            .replays
            .get(&gid)
            .is_some_and(|r| live_key.is_some_and(|k| r.table.cache_key() != k));
        if stale || !self.replays.contains_key(&gid) {
            let text = self
                .saves
                .get(&gid)
                .ok_or_else(|| RouteError::bad("can't open that game: no such saved game"))?;
            let (rec, _) = Record::loads_with_live(text)
                .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
            let touched = Arc::new(AtomicU64::new(now_unix_f64().to_bits()));
            let inner = ReplayInner::new(gid.clone(), rec, touched)
                .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
            self.replays.insert(gid.clone(), inner);
            if self.replays.len() > MAX_LOCAL_REPLAYS
                && let Some(evict) = self.replays.keys().find(|k| *k != &gid).cloned()
            {
                self.replays.remove(&evict);
            }
        }

        let r = self
            .replays
            .get_mut(&gid)
            .ok_or_else(|| RouteError::bad("can't open that game"))?;
        let since: usize = query
            .get("since")
            .map(String::as_str)
            .unwrap_or("0")
            .parse::<i64>()
            .unwrap_or(0)
            .max(0) as usize;
        let out = r.handle_query(
            is_hint,
            query.get("k").map(String::as_str),
            query.get("seat").map(String::as_str),
            query.get("reveal").map(String::as_str) == Some("1"),
            since,
        )?;
        Ok(RpcOutcome::ok(out))
    }

    fn handle_game_route(
        &mut self,
        route: &str,
        query: &HashMap<String, String>,
        body: &JsonBody,
        token: Option<&str>,
    ) -> Result<RpcOutcome, RouteError> {
        let mut since: usize = query
            .get("since")
            .map(String::as_str)
            .unwrap_or("0")
            .parse::<i64>()
            .map_err(|_| RouteError::bad("since must be a number"))?
            .max(0) as usize;

        let gid = match query.get("g").filter(|s| !s.is_empty()) {
            Some(g) => g.clone(),
            None => match self.latest.clone() {
                Some(g) => g,
                None => return Ok(RpcOutcome::ok(json!({ "nogame": true }))),
            },
        };
        if !self.games.contains_key(&gid) && self.load_live(&gid).is_err() {
            return Ok(RpcOutcome::ok(json!({ "nogame": true })));
        }
        let lg = self
            .games
            .get_mut(&gid)
            .ok_or_else(|| RouteError::bad("no active game"))?;
        let inner = &mut lg.inner;
        inner.expire_offer(None);

        let seat = match inner.seat_of(token) {
            Some(s) => s,
            None => match inner.table.humans.first().copied() {
                Some(h) => h,
                None => return Err(RouteError::bad("this game has no human players")),
            },
        };

        let mut extra = Map::new();
        if route == "board" {
            extra.insert(
                "tokens".to_string(),
                Value::Object(inner.tokens_of(&inner.table.humans)),
            );
        }
        inner.execute_route(
            route,
            true,
            body,
            seat,
            &mut since,
            query.get("ep").map(String::as_str),
            &mut extra,
        )?;
        extra.insert("own".to_string(), Value::Bool(true));

        let mut out = inner.view(Some(seat), since, false);
        if let Some(obj) = out.as_object_mut() {
            for (k, v) in extra {
                obj.insert(k, v);
            }
        }
        let save = inner.take_local_save().map(|text| {
            self.saves.insert(gid.clone(), text.clone());
            (gid, text)
        });
        Ok(RpcOutcome {
            data: out,
            save,
            delete_id: None,
        })
    }

    fn flush_live(&mut self, gid: &str) {
        if let Some(lg) = self.games.get_mut(gid) {
            let payload = lg.inner.prepare_save_payload();
            self.saves.insert(gid.to_string(), payload);
        }
    }

    fn load_live(&mut self, gid: &str) -> Result<(), RouteError> {
        let text = self
            .saves
            .get(gid)
            .ok_or_else(|| RouteError::bad("no such saved game"))?;
        let (rec, saved) = Record::loads_with_live(text)
            .map_err(|e| RouteError::bad(format!("can't open that game: {e}")))?;
        let inner = WebGameInner::from_local_record(rec, Some(saved), Some(gid.to_string()), true)?;
        self.insert_live(gid.to_string(), inner);
        Ok(())
    }

    fn insert_live(&mut self, gid: String, inner: WebGameInner) {
        self.games.insert(
            gid.clone(),
            LocalGame {
                inner,
                reviewer: None,
            },
        );
        self.latest = Some(gid.clone());
        if self.games.len() > MAX_LOCAL_LIVE
            && let Some(evict) = self.games.keys().find(|k| *k != &gid).cloned()
        {
            self.flush_live(&evict);
            self.games.remove(&evict);
        }
    }

    fn list_summaries(&self, limit: usize) -> Vec<GameSummary> {
        let mut out: Vec<GameSummary> = self
            .saves
            .iter()
            .filter_map(|(id, text)| store::summary_from_json(id.clone(), text))
            .collect();
        out.sort_by(|a, b| {
            b.updated
                .unwrap_or(0.0)
                .total_cmp(&a.updated.unwrap_or(0.0))
                .then_with(|| b.id.cmp(&a.id))
        });
        out.truncate(limit);
        out
    }
}

fn extract_id(query: &HashMap<String, String>, body: &JsonBody) -> String {
    body.get_str("id")
        .or_else(|| query.get("id").cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(s: &mut LocalSession, req: Value) -> Value {
        serde_json::from_str(&s.dispatch(&req.to_string())).expect("valid json")
    }

    #[test]
    fn offline_solo_lifecycle_save_review_replay_export_import() {
        let mut sess = LocalSession::new();

        let r = rpc(&mut sess, json!({ "route": "board" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["nogame"], true);

        let r = rpc(
            &mut sess,
            json!({ "route": "new", "body": { "mode": "online", "humans": 2, "opponents": 1 } }),
        );
        assert_eq!(r["ok"], false);

        // Numeric >53-bit seed parses losslessly via RawValue.
        let r = rpc(
            &mut sess,
            json!({
                "route": "new",
                "body": { "mode": "solo", "opponents": 3, "level": "easy", "seat": 1, "seed": "12345" }
            }),
        );
        assert_eq!(r["ok"], true);
        let gid = r["data"]["gid"].as_str().unwrap().to_string();
        assert!(r["save"]["text"].is_string());
        assert_eq!(r["data"]["phase"], "setup_village");
        let token = r["data"]["tokens"]["0"].as_str().unwrap().to_string();

        let h = rpc(
            &mut sess,
            json!({ "route": "hint", "query": { "g": gid }, "token": token }),
        );
        assert_eq!(h["ok"], true);
        let action = h["data"]["hint"]["options"][0]["action"].clone();

        let acted = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid }, "token": token, "body": { "action": action } }),
        );
        assert_eq!(acted["ok"], true);
        assert_eq!(acted["data"]["phase"], "setup_trail");
        assert!(acted["data"]["reviewing"].as_u64().unwrap() >= 1);

        let dr = rpc(
            &mut sess,
            json!({ "route": "drain_review", "query": { "g": gid } }),
        );
        assert_eq!(dr["ok"], true);
        assert_eq!(dr["data"]["done"], true);
        assert_eq!(dr["data"]["pending"], 0);

        let u = rpc(
            &mut sess,
            json!({ "route": "undo", "query": { "g": gid }, "token": token, "body": {} }),
        );
        assert_eq!(u["ok"], true);
        assert_eq!(u["data"]["phase"], "setup_village");

        let acted = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid }, "token": token, "body": { "action": action } }),
        );
        assert_eq!(acted["ok"], true);
        let trail = acted["data"]["legal"]["trail"][0].as_u64().unwrap();
        let acted2 = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid }, "token": token, "body": { "action": ["trail", trail] } }),
        );
        assert_eq!(acted2["ok"], true);
        let ver = acted2["data"]["version"].as_u64().unwrap();
        let stepped = rpc(
            &mut sess,
            json!({ "route": "step", "query": { "g": gid }, "token": token, "body": { "v": ver } }),
        );
        assert_eq!(stepped["ok"], true);
        assert!(stepped["data"]["version"].as_u64().unwrap() > ver);

        let games = rpc(&mut sess, json!({ "route": "games" }));
        assert_eq!(games["data"]["games"].as_array().unwrap().len(), 1);
        let rep = rpc(
            &mut sess,
            json!({ "route": "replay", "query": { "id": gid, "k": "1" } }),
        );
        assert_eq!(rep["ok"], true);
        assert_eq!(rep["data"]["replay"]["k"], 1);

        let exp = rpc(
            &mut sess,
            json!({ "route": "export", "query": { "id": gid } }),
        );
        assert_eq!(exp["ok"], true);
        let exported_text = exp["data"]["text"].as_str().unwrap().to_string();

        let imp = rpc(
            &mut sess,
            json!({ "route": "import", "body": { "raw_record": exported_text } }),
        );
        assert_eq!(imp["ok"], true);
        let new_id = imp["data"]["id"].as_str().unwrap().to_string();
        assert_ne!(new_id, gid);

        let saved_text = sess.saves.get(&gid).unwrap().clone();
        let mut sess2 = LocalSession::new();
        let hyd = rpc(
            &mut sess2,
            json!({ "route": "hydrate", "body": { "saves": [{ "id": gid, "text": saved_text }] } }),
        );
        assert_eq!(hyd["ok"], true);
        assert_eq!(hyd["data"]["count"], 1);
        let board = rpc(&mut sess2, json!({ "route": "board" }));
        assert_eq!(board["ok"], true);
        assert_eq!(board["data"]["gid"], gid);
    }

    #[test]
    fn offline_step_persists_immediately_and_import_accepts_object() {
        let mut sess = LocalSession::new();
        let created = rpc(
            &mut sess,
            json!({
                "route": "new",
                "body": { "opponents": 2, "level": "easy", "seed": 19, "seat": 2 }
            }),
        );
        assert_eq!(created["ok"], true);
        let gid = created["data"]["gid"].as_str().unwrap().to_string();
        let token = created["data"]["tokens"]["1"].as_str().unwrap().to_string();
        let ver = created["data"]["version"].as_u64().unwrap();

        // Bot takes seat 0 opening move immediately (< 3s after new): save must NOT be throttled.
        let stepped = rpc(
            &mut sess,
            json!({ "route": "step", "query": { "g": gid }, "token": token, "body": { "v": ver } }),
        );
        assert_eq!(stepped["ok"], true);
        assert!(
            stepped.get("save").is_some(),
            "offline bot step must persist immediately for reload resilience"
        );

        let exp = rpc(
            &mut sess,
            json!({ "route": "export", "query": { "id": gid } }),
        );
        let parsed: Value = serde_json::from_str(exp["data"]["text"].as_str().unwrap()).unwrap();
        let imp = rpc(
            &mut sess,
            json!({ "route": "import", "body": { "record": parsed } }),
        );
        assert_eq!(imp["ok"], true);
    }

    #[test]
    fn offline_hotseat_and_eviction_flushes_latest_state() {
        let mut sess = LocalSession::new();
        let created = rpc(
            &mut sess,
            json!({
                "route": "new",
                "body": { "mode": "hotseat", "humans": 2, "opponents": 1, "names": ["Ava", "Ben"], "level": "easy", "seed": 31 }
            }),
        );
        assert_eq!(created["ok"], true);
        let gid0 = created["data"]["gid"].as_str().unwrap().to_string();
        let tok0 = created["data"]["tokens"]["0"].as_str().unwrap().to_string();
        let tok1 = created["data"]["tokens"]["1"].as_str().unwrap().to_string();
        assert_eq!(created["data"]["phase"], "setup_village");
        assert_eq!(created["data"]["actor"], 0);

        let v0 = created["data"]["legal"]["settle"][0].as_u64().unwrap();
        let a1 = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid0 }, "token": tok0, "body": { "action": ["settle", v0] } }),
        );
        assert_eq!(a1["ok"], true);
        let e0 = a1["data"]["legal"]["trail"][0].as_u64().unwrap();
        let a2 = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid0 }, "token": tok0, "body": { "action": ["trail", e0] } }),
        );
        assert_eq!(a2["ok"], true);
        assert_eq!(a2["data"]["actor"], 1);

        // Seat 1 can act on the same local hotseat game.
        let b1 = rpc(
            &mut sess,
            json!({ "route": "board", "query": { "g": gid0 }, "token": tok1 }),
        );
        assert_eq!(b1["ok"], true);
        assert_eq!(b1["data"]["human"], 1);
        assert_eq!(b1["data"]["phase"], "setup_village");
        let v1 = b1["data"]["legal"]["settle"][0].as_u64().unwrap();
        let a3 = rpc(
            &mut sess,
            json!({ "route": "act", "query": { "g": gid0 }, "token": tok1, "body": { "action": ["settle", v1] } }),
        );
        assert_eq!(a3["ok"], true);
        let saved_ev_total = a3["data"]["ev_total"].as_u64().unwrap();

        // Fill past MAX_LOCAL_LIVE so at least one live game is evicted and flushed to `saves`.
        let mut created_ids = vec![gid0.clone()];
        for seed in 100..(100 + MAX_LOCAL_LIVE + 2) {
            let r = rpc(
                &mut sess,
                json!({ "route": "new", "body": { "mode": "solo", "opponents": 2, "level": "easy", "seed": seed } }),
            );
            assert_eq!(r["ok"], true);
            created_ids.push(r["data"]["gid"].as_str().unwrap().to_string());
        }
        assert!(sess.games.len() <= MAX_LOCAL_LIVE);
        let evicted = created_ids
            .iter()
            .find(|id| !sess.games.contains_key(*id))
            .expect("at least one game must be evicted past MAX_LOCAL_LIVE")
            .clone();
        assert!(sess.saves.contains_key(&evicted));
        let resumed_evicted = rpc(
            &mut sess,
            json!({ "route": "resume", "body": { "id": evicted } }),
        );
        assert_eq!(resumed_evicted["ok"], true);
        assert_eq!(resumed_evicted["data"]["gid"], evicted);

        // Ensure gid0 resumes cleanly from saves even after removing from live map.
        sess.flush_live(&gid0);
        sess.games.remove(&gid0);
        let resumed = rpc(
            &mut sess,
            json!({ "route": "resume", "body": { "id": gid0 } }),
        );
        assert_eq!(resumed["ok"], true);
        assert_eq!(resumed["data"]["gid"], gid0);
        assert_eq!(resumed["data"]["actor"], 1);
        assert_eq!(resumed["data"]["phase"], "setup_trail");
        assert_eq!(
            resumed["data"]["ev_total"].as_u64().unwrap(),
            saved_ev_total
        );
    }
}
