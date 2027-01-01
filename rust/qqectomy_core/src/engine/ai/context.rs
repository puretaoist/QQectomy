//! 每个账号独立的临时问答窗口，和消息库、Bot 保险箱完全分开。
use super::*;
use rusqlite::{params, Connection};

const WINDOW: usize = 6;
const HISTORY_BYTES: usize = 12 * 1024;
const TTL: i64 = 30 * 60;

impl HostedBotRecord {
    pub(super) fn context_enabled(&self) -> bool {
        self.model_config
            .get("context_enabled")
            .and_then(Value::as_bool)
            == Some(true)
    }
}

#[derive(Debug, Default)]
pub(super) struct BotContext(Option<Connection>);

#[derive(Clone, Debug)]
pub(super) struct Question {
    scope: String,
    speaker: String,
    text: String,
}

impl Question {
    pub(super) fn new(
        sender: &str,
        group: Option<&(String, i64)>,
        recipients: &[String],
        prompt: &str,
    ) -> Option<Self> {
        if prompt.is_empty() || prompt.len() > 8000 {
            return None;
        }
        let (scope, speaker) = match group {
            Some(snapshot) => {
                let mut peers = recipients.to_vec();
                peers.sort_unstable();
                let bytes = serde_json::to_vec(&(snapshot, peers)).ok()?;
                (sha256_hex(&bytes), sender.to_owned())
            }
            None => (sender.to_owned(), String::new()),
        };
        Some(Self {
            scope,
            speaker,
            text: prompt.to_owned(),
        })
    }
}

impl BotContext {
    fn connection(&mut self) -> rusqlite::Result<&Connection> {
        if self.0.is_none() {
            let db = Connection::open_in_memory()?;
            db.execute_batch(
                "PRAGMA temp_store=MEMORY;
                 CREATE TABLE turns (
                   id INTEGER PRIMARY KEY, bot TEXT, cid TEXT, scope TEXT,
                   speaker TEXT, question TEXT, answer TEXT, ts INTEGER
                 );",
            )?;
            self.0 = Some(db);
        }
        Ok(self.0.as_ref().unwrap())
    }

    pub(super) fn clear(&mut self, bot: &str) {
        if let Some(db) = &self.0 {
            if db.execute("DELETE FROM turns WHERE bot=?1", [bot]).is_err() {
                self.0 = None;
            }
        }
    }

    pub(super) fn history(&mut self, bot: &str, cid: &str, q: &Question, now: i64) -> Value {
        self.read(bot, cid, q, now).unwrap_or_else(|_| {
            self.0 = None;
            Value::Null
        })
    }

    fn read(&mut self, bot: &str, cid: &str, q: &Question, now: i64) -> rusqlite::Result<Value> {
        let db = self.connection()?;
        db.execute(
            "DELETE FROM turns WHERE ts<=?1 OR ts>?2 OR (bot=?3 AND cid=?4 AND scope<>?5)",
            params![now - TTL, now, bot, cid, q.scope],
        )?;
        let mut stmt = db.prepare(
            "SELECT speaker,question,answer FROM turns
             WHERE bot=?1 AND cid=?2 AND scope=?3 ORDER BY id DESC LIMIT ?4",
        )?;
        let mut rows = stmt.query(params![bot, cid, q.scope, WINDOW as i64])?;
        let mut pairs = Vec::new();
        let mut bytes = 0;
        while let Some(row) = rows.next()? {
            let question: String = row.get(1)?;
            let answer: String = row.get(2)?;
            bytes += question.len() + answer.len();
            if bytes > HISTORY_BYTES {
                break;
            }
            pairs.push((row.get::<_, String>(0)?, question, answer));
        }
        // 编号只在单次模型请求中有效，公钥、联系人备注和群资料不离开 Rust。
        let mut members = HashMap::new();
        let mut label = |pk: &str| {
            if pk.is_empty() {
                return 0;
            }
            let next = members.len() + 1;
            *members.entry(pk.to_owned()).or_insert(next)
        };
        let turns: Vec<_> = pairs.into_iter().rev().map(|(speaker, question, answer)| {
            json!({"speaker": label(&speaker), "question": question, "answer": answer})
        }).collect();
        Ok(json!({"speaker": label(&q.speaker), "turns": turns}))
    }

    pub(super) fn record(&mut self, bot: &str, cid: &str, q: &Question, answer: &str, now: i64) {
        let result = self.connection().and_then(|db| {
            db.execute(
                "INSERT INTO turns(bot,cid,scope,speaker,question,answer,ts)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![bot, cid, q.scope, q.speaker, q.text, answer, now],
            )?;
            db.execute(
                "DELETE FROM turns WHERE id IN (
                   SELECT id FROM turns WHERE bot=?1 AND cid=?2 ORDER BY id DESC LIMIT -1 OFFSET ?3
                 ) OR id IN (SELECT id FROM turns ORDER BY id DESC LIMIT -1 OFFSET 256)",
                params![bot, cid, WINDOW as i64],
            )
        });
        if result.is_err() {
            self.0 = None;
        }
    }
}

impl HostedBotsState {
    pub(super) fn clear_context(&mut self, bot: &str) {
        self.context.clear(bot);
        for ((pk, _), request) in &mut self.pending {
            if pk == bot {
                request.question = None;
            }
        }
    }
}

impl EchoEngine {
    pub(in crate::engine) fn cmd_clear_bot_context(
        &self,
        account: String,
        bot_pubkey: String,
    ) -> Result<Value, String> {
        if self.keys.guard().pubkey_hex() != account {
            return Err("账号已切换".into());
        }
        let mut state = self.hosted_bots.guard();
        if state.owner_pk != account || state.find_bot(&bot_pubkey).is_none() {
            return Err("Bot 不存在或账号已切换".into());
        }
        state.clear_context(&bot_pubkey);
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_history_is_scoped_bounded_and_expires() {
        let mut db = BotContext::default();
        let q = Question::new("alice", None, &[], "hello").unwrap();
        let other = Question::new("bob", None, &[], "hello").unwrap();
        for i in 0..8 {
            db.record("bot", "dm:a", &q, &i.to_string(), 100);
        }
        db.record("second", "dm:a", &q, "private", 100);
        let history = db.history("bot", "dm:a", &q, 101);
        assert_eq!(history["speaker"], 0);
        assert_eq!(history["turns"].as_array().unwrap().len(), WINDOW);
        assert_eq!(history["turns"][0]["answer"], "2");
        assert_eq!(history["turns"][5]["answer"], "7");
        assert_eq!(db.history("bot", "dm:b", &other, 101)["turns"], json!([]));
        assert_eq!(db.history("bot", "dm:a", &other, 101)["turns"], json!([]));
        db.clear("bot");
        assert_eq!(
            db.history("second", "dm:a", &q, 101)["turns"][0]["answer"],
            "private"
        );
        assert_eq!(
            db.history("second", "dm:a", &q, 100 + TTL)["turns"],
            json!([])
        );
    }

    #[test]
    fn groups_share_only_with_same_audience_without_sending_identifiers() {
        let mut db = BotContext::default();
        let group = ("owner".to_string(), 1);
        let mut peers = vec!["alice".to_string(), "bob".to_string()];
        let a = Question::new("alice", Some(&group), &peers, "1+1?").unwrap();
        db.record("bot", "grp:g", &a, "2", 10);
        peers.reverse();
        let b = Question::new("bob", Some(&group), &peers, "+1?").unwrap();
        assert_eq!(
            db.history("bot", "grp:g", &b, 11),
            json!({
                "speaker": 2, "turns": [{"speaker": 1, "question": "1+1?", "answer": "2"}]
            })
        );
        assert_eq!(db.history("bot", "grp:g", &a, 11)["speaker"], 1);
        assert_eq!(db.history("bot", "grp:h", &a, 11)["turns"], json!([]));
        peers.push("charlie".into());
        let changed = Question::new("bob", Some(&group), &peers, "hi").unwrap();
        assert_eq!(db.history("bot", "grp:g", &changed, 11)["turns"], json!([]));
        assert_eq!(db.history("bot", "grp:g", &a, 11)["turns"], json!([]));
        db.record("bot", "grp:g", &changed, "hello", 12);
        let next = Question::new("bob", Some(&("owner".into(), 2)), &peers, "hi").unwrap();
        assert_eq!(db.history("bot", "grp:g", &next, 13)["turns"], json!([]));
    }

    #[test]
    fn budget_discards_whole_old_pairs() {
        let mut db = BotContext::default();
        let q = Question::new("alice", None, &[], &"文".repeat(1600)).unwrap();
        db.record("bot", "dm:a", &q, &"字".repeat(1600), 10);
        db.record("bot", "dm:a", &q, "new", 11);
        let history = db.history("bot", "dm:a", &q, 12);
        assert_eq!(history["turns"].as_array().unwrap().len(), 1);
        assert_eq!(history["turns"][0]["answer"], "new");
        db.clear("bot");
        assert_eq!(db.history("bot", "dm:a", &q, 13)["turns"], json!([]));
    }
}
