//! Only channel receipts and opaque bindings live here. Task history/results belong to WeCode.
use crate::bridge::{Action, BridgeError, Key, State, hash};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
    time::Duration,
};

type Result<T> = std::result::Result<T, BridgeError>;
pub(crate) struct Ledger(PathBuf);
#[derive(Clone)]
pub(crate) struct Row {
    pub event: String,
    pub context: String,
    pub task: Option<String>,
    pub state: String,
    pub target: Option<String>,
    pub action: String,
}
impl Row {
    pub fn live(&self) -> bool {
        matches!(self.state.as_str(), "sending" | "working" | "unknown")
    }

    fn unconfirmed_submission(&self) -> bool {
        self.state == "unknown"
            && self
                .task
                .as_deref()
                .is_none_or(|id| crate::bridge::ordinary_task_reference(id).is_some())
    }
}
/// The exact current scope head; never manufacture an inbound event for local delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OperatorHead {
    pub(crate) context: String,
    pub(crate) event: String,
    pub(crate) thread: String,
    pub(crate) run: String,
    pub(crate) fence: i64,
}

pub(crate) enum Admission {
    Original(Row),
    New(Row),
    Wait(Row),
    Refused,
}
const FIELDS: &str = "event,context,task,state,target,action";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        event: r.get(0)?,
        context: r.get(1)?,
        task: r.get(2)?,
        state: r.get(3)?,
        target: r.get(4)?,
        action: r.get(5)?,
    })
}
impl From<rusqlite::Error> for BridgeError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}
impl Ledger {
    pub fn open(path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err(BridgeError::Invalid);
        }
        // Directory is created by the local, private setup; never accept a callback-supplied path.
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !path
                    .symlink_metadata()
                    .is_ok_and(|m| m.file_type().is_file())
                {
                    return Err(BridgeError::Storage);
                }
            }
            Err(_) => return Err(BridgeError::Storage),
        }
        let ledger = Self(path.to_owned());
        ledger.conn()?.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_scopes (
                 scope TEXT PRIMARY KEY, context TEXT NOT NULL, newest TEXT, fence INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS bot_inbox (
                 event TEXT PRIMARY KEY, scope TEXT NOT NULL REFERENCES bot_scopes(scope), digest TEXT NOT NULL,
                 origin_generation TEXT NOT NULL, context TEXT NOT NULL, action TEXT NOT NULL,
                 target TEXT REFERENCES bot_inbox(event), task TEXT, state TEXT NOT NULL,
                 stop INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS bot_inflight ON bot_inbox(state) WHERE state IN ('sending','working','unknown');
             CREATE TABLE IF NOT EXISTS bot_delivery (
                 event TEXT NOT NULL REFERENCES bot_inbox(event),phase TEXT NOT NULL,status TEXT NOT NULL,
                 PRIMARY KEY(event,phase));
             CREATE TABLE IF NOT EXISTS bot_authorities (slot TEXT PRIMARY KEY, origin TEXT NOT NULL, peer TEXT);")?;
        Ok(ledger)
    }
    /// Read only the source ledger's currently selected task in an authorized
    /// scope. No creation, schema migration or replay on a catalogue refresh.
    pub(crate) fn current_reference(path: &Path, scope: &str) -> Result<Option<(String, String)>> {
        match path.symlink_metadata() {
            Ok(m) if m.file_type().is_file() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(BridgeError::Storage),
        }
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(100))?;
        Ok(db.query_row(
            "SELECT s.context,b.task FROM bot_scopes s JOIN bot_inbox b ON b.event=s.newest AND b.context=s.context AND b.scope=s.scope WHERE s.scope=?1 AND b.task IS NOT NULL",
            [scope], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?)
    }

    pub(crate) fn operator_head(&self, scope: &str) -> Result<Option<OperatorHead>> {
        let conn = Connection::open_with_flags(
            &self.0,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        conn.busy_timeout(Duration::from_millis(30))?;
        let row = conn
            .query_row(
                "SELECT s.context,b.event,b.task,s.fence FROM bot_scopes s JOIN bot_inbox b
             ON b.event=s.newest AND b.scope=s.scope AND b.context=s.context
             WHERE s.scope=?1 AND b.action='submit' AND b.task IS NOT NULL",
                [scope],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get(3)?,
                    ))
                },
            )
            .optional()?;
        Ok(row.and_then(|(context, event, task, fence)| {
            let (thread, run) = crate::bridge::ordinary_task_reference(&task)?;
            Some(OperatorHead {
                context,
                event,
                thread: thread.into(),
                run: run.into(),
                fence,
            })
        }))
    }

    fn conn(&self) -> Result<Connection> {
        let c = Connection::open_with_flags(
            &self.0,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        c.busy_timeout(Duration::from_secs(2))?;
        c.pragma_update(None, "foreign_keys", "ON")?;
        Ok(c)
    }
    fn tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut c = self.conn()?;
        let t = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&t)?;
        t.commit()?;
        Ok(out)
    }
    fn lookup(c: &Connection, event: &str) -> Result<Option<Row>> {
        Ok(c.query_row(
            &format!("SELECT {FIELDS} FROM bot_inbox WHERE event=?1"),
            [event],
            row,
        )
        .optional()?)
    }
    fn checked(c: &Connection, k: &Key) -> Result<Option<Row>> {
        let binding: Option<(String, String)> = c
            .query_row(
                "SELECT scope,digest FROM bot_inbox WHERE event=?1",
                [&k.event],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match binding {
            None => Ok(None),
            Some((s, d)) if s == k.scope && d == k.digest => Self::lookup(c, &k.event),
            Some(_) => Err(BridgeError::Conflict),
        }
    }
    pub fn original(&self, k: &Key) -> Result<Option<Row>> {
        Self::checked(&self.conn()?, k)
    }
    pub fn get(&self, key: &str) -> Result<Row> {
        Self::lookup(&self.conn()?, key)?.ok_or(BridgeError::Storage)
    }
    fn cur(c: &Connection, scope: &str) -> Result<Option<Row>> {
        Ok(c.query_row(&format!("SELECT {FIELDS} FROM bot_inbox WHERE event=(SELECT newest FROM bot_scopes WHERE scope=?1)"),[scope],row).optional()?)
    }
    pub fn fence(&self, scope: &str) -> Result<i64> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT fence FROM bot_scopes WHERE scope=?1",
                [scope],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0))
    }
    pub fn admit(&self, k: &Key, act: Action, fence: i64, no_tools: bool) -> Result<Admission> {
        self.tx(|t|{
            if let Some(r)=Self::checked(t,k)? {return Ok(Admission::Original(r))}
            let initial=hash("ctx",&[&k.scope,"initial"]);
            t.execute("INSERT OR IGNORE INTO bot_scopes(scope,context) VALUES(?1,?2)",params![k.scope,initial])?;
            let (mut context,now):(String,i64)=t.query_row("SELECT context,fence FROM bot_scopes WHERE scope=?1",[&k.scope],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let current=Self::cur(t,&k.scope)?;
            let mut target=None;
            let state=match act {
                Action::Submit=>{
                    if now!=fence {return Ok(Admission::Refused)}
                    let mut fork=false;
                    if let Some(c)=current.as_ref() {
                        if matches!(c.state.as_str(), "sending" | "working") {
                            return Ok(Admission::Wait(c.clone()));
                        }
                        // Never resume an uncertain or unsuccessful task. A separate
                        // incoming event can open a new context; the old receipt stays
                        // immutable. Guard an identical effectful request nonetheless.
                        fork = c.state!="completed";
                        if fork && !no_tools && (c.unconfirmed_submission() || c.task.is_some()) {
                            let same:bool=t.query_row("SELECT digest=?2 FROM bot_inbox WHERE event=?1",
                                params![c.event,k.digest],|r|r.get(0))?;
                            if same {return Ok(Admission::Refused)}
                        }
                    }
                    // Reserve a slot for this conversation, not for every old uncertain
                    // receipt. A departed context is never redispatched by freeing its slot.
                    let n:i64=t.query_row("SELECT count(*) FROM bot_scopes s WHERE s.scope!=?1
                        AND EXISTS(SELECT 1 FROM bot_inbox e WHERE e.event=s.newest
                            AND e.state IN ('sending','working'))",[&k.scope],|r|r.get(0))?;
                    if n>=16 {return Ok(Admission::Refused)}
                    if fork {
                        context=hash("ctx",&[&k.scope,&k.event]);
                        t.execute("UPDATE bot_scopes SET context=?1,newest=NULL WHERE scope=?2",params![context,k.scope])?;
                    }
                    "sending"
                }
                Action::New | Action::NewAfterUnconfirmed=>{
                    let unknown=current.as_ref().is_some_and(Row::unconfirmed_submission);
                    if current.as_ref().is_some_and(Row::live) && !unknown {
                        "busy"
                    } else {
                        context=hash("ctx",&[&k.scope,&k.event]);
                        t.execute("UPDATE bot_scopes SET context=?1,newest=NULL,fence=fence+1 WHERE scope=?2",params![context,k.scope])?;
                        if unknown {"new_after_unconfirmed"} else {"new"}
                    }
                }
                Action::Stop | Action::Status | Action::Export=>{
                    if act==Action::Stop {
                        // Also invalidates not-yet-submitted queued work from this conversation.
                        t.execute("UPDATE bot_scopes SET fence=fence+1 WHERE scope=?1",[&k.scope])?;
                    }
                    if let Some(c)=current{
                        if act==Action::Stop && c.live(){
                            t.execute("UPDATE bot_inbox SET stop=1 WHERE event=?1 AND stop=0",[&c.event])?;
                        }
                        target=Some(c.event); "control"
                    } else {"idle"}
                }
            };
            t.execute("INSERT INTO bot_inbox(event,scope,digest,origin_generation,context,action,target,state)
                       VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![k.event,k.scope,k.digest,k.generation,context,act.as_str(),target,state])?;
            if act==Action::Submit {t.execute("UPDATE bot_scopes SET newest=?1 WHERE scope=?2",params![k.event,k.scope])?;}
            Ok(Admission::New(Self::lookup(t,&k.event)?.ok_or(BridgeError::Storage)?))
        })
    }
    pub fn refuse(&self, k: &Key, no_tools: bool) -> Result<Row> {
        self.tx(|t| {
            if let Some(r) = Self::checked(t, k)? {
                return Ok(r);
            }
            let previous = Self::cur(t, &k.scope)?;
            let repeated = if let Some(row) = previous.as_ref().filter(|r| {
                !no_tools
                    && (r.unconfirmed_submission()
                        || (!r.live() && r.state != "completed" && r.task.is_some()))
            }) {
                t.query_row(
                    "SELECT digest=?2 FROM bot_inbox WHERE event=?1",
                    params![row.event, k.digest],
                    |r| r.get::<_, bool>(0),
                )?
            } else {
                false
            };
            let state = if repeated {
                "blocked_unconfirmed"
            } else {
                "busy"
            };
            t.execute(
                "INSERT INTO bot_inbox(event,scope,digest,origin_generation,context,action,state)
               SELECT ?1,scope,?2,?3,context,'submit',?5 FROM bot_scopes WHERE scope=?4",
                params![k.event, k.digest, k.generation, k.scope, state],
            )?;
            Self::lookup(t, &k.event)?.ok_or(BridgeError::Storage)
        })
    }
    /// A refusal must never replace a task, change this scope's current task, or turn a retried
    /// callback into work after it has already been told "not submitted".
    pub fn reserve_refusal(&self, k: &Key) -> Result<bool> {
        self.tx(|t| {
            if Self::lookup(t, &k.event)?.is_some() {
                return Ok(false);
            }
            let initial=hash("ctx", &[&k.scope,"initial"]);
            t.execute("INSERT OR IGNORE INTO bot_scopes(scope,context) VALUES(?1,?2)",params![k.scope,initial])?;
            t.execute("INSERT INTO bot_inbox(event,scope,digest,origin_generation,context,action,state)
                       SELECT ?1,scope,?2,?3,context,'submit','declined' FROM bot_scopes WHERE scope=?4",
                       params![k.event,k.digest,k.generation,k.scope])?;
            t.execute("INSERT INTO bot_delivery(event,phase,status) VALUES(?1,'refusal','sending')",[&k.event])?;
            Ok(true)
        })
    }
    /// Called by the new exclusive runner only, before opening the connection.
    /// An interrupted send may already have executed. Keep its identity and claim;
    /// it is neither a running local dispatch nor authority to send it again.
    pub fn recover_interrupted_sends(&self) -> Result<()> {
        self.conn()?.execute(
            "UPDATE bot_inbox SET state='unknown' WHERE action='submit' AND state='sending' AND task IS NULL",
            [],
        )?;
        Ok(())
    }

    pub fn lost_send(&self, key: &str, definite: bool) -> Result<()> {
        self.conn()?.execute(
            "UPDATE bot_inbox SET state=?2 WHERE event=?1 AND state='sending'",
            params![key, if definite { "failed" } else { "unknown" }],
        )?;
        Ok(())
    }
    pub fn rejected_before_admission(&self, key: &str, reason: &'static str) -> Result<()> {
        self.tx(|t| {
            if t.execute(
                "UPDATE bot_inbox SET state=?2 WHERE event=?1 AND state='sending' AND task IS NULL",
                params![key, reason],
            )? == 1
            {
                // The host rejected before reserving an input. Keep the result
                // for original-ID replay, but restore the prior valid context head.
                t.execute(
                    "UPDATE bot_scopes SET newest=(SELECT r.event FROM bot_inbox r
                        WHERE r.scope=bot_scopes.scope AND r.context=bot_scopes.context
                        AND r.action='submit' AND r.state='completed'
                        AND r.rowid<(SELECT rowid FROM bot_inbox WHERE event=?1)
                        ORDER BY r.rowid DESC LIMIT 1) WHERE newest=?1",
                    [key],
                )?;
            }
            Ok(())
        })
    }
    pub fn save_task(&self, key: &str, id: &str, state: State) -> Result<()> {
        let v = match state {
            State::Working => "working",
            State::Completed => "completed",
            State::Canceled => "canceled",
            State::Failed => "failed",
            State::Unknown if crate::bridge::ordinary_task_reference(id).is_some() => "unknown",
            _ => return Err(BridgeError::Host),
        };
        self.tx(|t| {
            let r = Self::lookup(t, key)?.ok_or(BridgeError::Storage)?;
            if r.action != "submit" || r.task.as_deref().is_some_and(|old| old != id) {
                return Err(BridgeError::Host);
            }
            // A late working view may race a terminal response, never overwrite the terminal.
            if !r.live() {
                if r.state == v || v == "working" {
                    return Ok(());
                }
                return Err(BridgeError::Host);
            }
            t.execute(
                "UPDATE bot_inbox SET state=?2,task=?3 WHERE event=?1",
                params![key, v, id],
            )?;
            Ok(())
        })
    }
    pub fn take_stop(&self, key: &str) -> Result<bool> {
        Ok(self.conn()?.execute("UPDATE bot_inbox SET stop=2 WHERE event=?1 AND stop=1 AND state IN ('working','unknown') AND task IS NOT NULL",[key])?==1)
    }
    /// A transient indicator owns a separate durable send. It cannot consume the final
    /// result or appear after the task stopped, settled, or already produced a reply.
    pub fn begin_running_indicator(&self, event: &str, task: &str) -> Result<bool> {
        Ok(self.conn()?.execute(
            "INSERT INTO bot_delivery(event,phase,status)
             SELECT event,'stream_open','sending' FROM bot_inbox
             WHERE event=?1 AND task=?2 AND action='submit' AND state='working' AND stop=0
               AND NOT EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1)
             ON CONFLICT(event,phase) DO NOTHING",
            params![event, task],
        )? == 1)
    }
    /// Serialize each intermediate frame after a confirmed predecessor, and
    /// recheck Stop and settlement even if reading the host raced a control.
    pub fn begin_phase_update(
        &self,
        event: &str,
        task: &str,
        previous: &str,
        step: &str,
    ) -> Result<bool> {
        Ok(self.conn()?.execute(
            "INSERT INTO bot_delivery(event,phase,status)
             SELECT event,?4,'sending' FROM bot_inbox WHERE event=?1 AND task=?2
               AND action='submit' AND state='working' AND stop=0
               AND EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1 AND phase=?3 AND status='confirmed')
               AND NOT EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1 AND phase IN ('final','progress','stop_close'))
             ON CONFLICT(event,phase) DO NOTHING",
            params![event, task, previous, step],
        )? == 1)
    }
    pub fn has_running_indicator(&self, event: &str) -> Result<bool> {
        Ok(self.conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1 AND phase='stream_open')",
            [event],
            |r| r.get(0),
        )?)
    }
    pub fn begin_stopped_close(&self, event: &str) -> Result<bool> {
        Ok(self.conn()?.execute(
            "INSERT INTO bot_delivery(event,phase,status)
             SELECT event,'stop_close','sending' FROM bot_inbox
             WHERE event=?1 AND action='submit' AND state='completed' AND stop!=0
               AND EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1 AND phase='stream_open' AND status='confirmed')
               AND NOT EXISTS(SELECT 1 FROM bot_delivery WHERE event=?1 AND phase='final')
             ON CONFLICT(event,phase) DO NOTHING", [event],
        )? == 1)
    }
    pub fn begin_delivery(&self, event: &str, phase: &str) -> Result<bool> {
        Ok(self.conn()?.execute("INSERT INTO bot_delivery(event,phase,status) SELECT event,?2,'sending' FROM bot_inbox WHERE event=?1 AND NOT(action='submit' AND stop!=0 AND state='completed') ON CONFLICT(event,phase) DO NOTHING",params![event,phase])?==1)
    }
    pub fn begin_notification(&self, k: &Key, id: &str) -> Result<bool> {
        Ok(self.conn()?.execute("INSERT INTO bot_delivery(event,phase,status)
            SELECT e.event,'final','sending' FROM bot_inbox e JOIN bot_scopes s ON e.scope=s.scope AND e.context=s.context AND s.newest=e.event
            WHERE e.event=?1 AND e.scope=?2 AND e.digest=?3 AND e.task=?4 AND e.action='submit' AND e.state='completed' AND e.stop=0
            ON CONFLICT(event,phase) DO NOTHING",params![k.event,k.scope,k.digest,id])?==1)
    }
    pub fn finish_delivery(&self, event: &str, phase: &str, confirmed: bool) -> Result<()> {
        self.set_delivery_status(
            event,
            phase,
            if confirmed { "confirmed" } else { "unknown" },
        )
    }
    pub fn set_delivery_status(
        &self,
        event: &str,
        phase: &str,
        status: &'static str,
    ) -> Result<()> {
        let count = self.conn()?.execute(
            "UPDATE bot_delivery SET status=?3 WHERE event=?1 AND phase=?2 AND status='sending'",
            params![event, phase, status],
        )?;
        if count == 1 {
            Ok(())
        } else {
            Err(BridgeError::Conflict)
        }
    }
    pub fn pin_peer(
        &self,
        slot: &str,
        origin: &str,
        peer: Option<&str>,
        explicit: bool,
    ) -> Result<()> {
        self.tx(|t| {
            let old: Option<(String, Option<String>)> = t
                .query_row(
                    "SELECT origin,peer FROM bot_authorities WHERE slot=?1",
                    [slot],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match old {
                None => {
                    t.execute(
                        "INSERT INTO bot_authorities(slot,origin,peer) VALUES(?1,?2,?3)",
                        params![slot, origin, peer],
                    )?;
                    Ok(())
                }
                Some((o, p))
                    if p.as_deref() == peer && (o == origin || (explicit && peer.is_some())) =>
                {
                    Ok(())
                }
                Some(_) => Err(BridgeError::Host),
            }
        })
    }
}

#[cfg(test)]
mod stage_tests {
    use super::*;

    #[test]
    fn each_phase_requires_a_confirmed_predecessor_and_the_same_live_task() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let db = Ledger::open(&dir.path().join("events.sqlite")).unwrap();
        let k = Key {
            scope: "owner".into(),
            event: "one".into(),
            digest: "body".into(),
            generation: "gen".into(),
        };
        db.admit(&k, Action::Submit, 0, false).unwrap();
        db.save_task(&k.event, "original", State::Working).unwrap();
        let step = |previous, next| {
            db.begin_phase_update(&k.event, "original", previous, next)
                .unwrap()
        };
        assert!(db.begin_running_indicator(&k.event, "original").unwrap());
        assert!(!step("stream_open", "stream_1"));
        db.set_delivery_status(&k.event, "stream_open", "confirmed")
            .unwrap();
        assert!(
            !db.begin_phase_update(&k.event, "other", "stream_open", "stream_1")
                .unwrap()
        );
        assert!(step("stream_open", "stream_1"));
        assert!(!step("stream_open", "stream_1"));
        db.set_delivery_status(&k.event, "stream_1", "unknown")
            .unwrap();
        assert!(!step("stream_1", "stream_2"));
        let stop = Key {
            scope: "owner".into(),
            event: "stop".into(),
            digest: "stop".into(),
            generation: "gen".into(),
        };
        db.admit(&stop, Action::Stop, 0, false).unwrap();
        assert!(!step("stream_open", "stream_2"));
    }
}
