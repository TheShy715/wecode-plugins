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
    pub resume_from: Option<String>,
    pub resume_applied: bool,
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InitialTextReceipt {
    Confirmed,
    Rejected,
    Unknown,
}

const INITIAL_TEXT_FINAL: &str = "initial_ordinary_text_v1";
const FIELDS: &str = "event,context,task,state,target,action,resume_from,resume_applied";
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        event: r.get(0)?,
        context: r.get(1)?,
        task: r.get(2)?,
        state: r.get(3)?,
        target: r.get(4)?,
        action: r.get(5)?,
        resume_from: r.get(6)?,
        resume_applied: r.get(7)?,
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
        ledger.tx(|t| {
            t.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_scopes (
                 scope TEXT PRIMARY KEY, context TEXT NOT NULL, newest TEXT, fence INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS bot_inbox (
                 event TEXT PRIMARY KEY, scope TEXT NOT NULL REFERENCES bot_scopes(scope), digest TEXT NOT NULL,
                 origin_generation TEXT NOT NULL, context TEXT NOT NULL, action TEXT NOT NULL,
                 target TEXT REFERENCES bot_inbox(event), task TEXT, state TEXT NOT NULL,
                 stop INTEGER NOT NULL DEFAULT 0, resume_from TEXT REFERENCES bot_inbox(event),
                 resume_applied INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS bot_inflight ON bot_inbox(state) WHERE state IN ('sending','working','unknown');
             CREATE TABLE IF NOT EXISTS bot_delivery (
                 event TEXT NOT NULL REFERENCES bot_inbox(event),phase TEXT NOT NULL,status TEXT NOT NULL,
                 reply_origin TEXT, PRIMARY KEY(event,phase));
             CREATE TABLE IF NOT EXISTS bot_authorities (slot TEXT PRIMARY KEY, origin TEXT NOT NULL, peer TEXT);")?;
            // Old readers still see an ordinary unknown receipt and cannot resend it. Only
            // the newer reader can resolve its original phase over a read-only host request.
            for (table, name, sql) in [
                ("bot_inbox","resume_from","ALTER TABLE bot_inbox ADD COLUMN resume_from TEXT REFERENCES bot_inbox(event)"),
                ("bot_inbox","resume_applied","ALTER TABLE bot_inbox ADD COLUMN resume_applied INTEGER NOT NULL DEFAULT 0"),
                // Old final rows can be media or proactive notifications. Never infer or backfill.
                ("bot_delivery","reply_origin","ALTER TABLE bot_delivery ADD COLUMN reply_origin TEXT"),
                ("bot_delivery","timing","ALTER TABLE bot_delivery ADD COLUMN timing TEXT"),
            ] {
                let exists:bool=t.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                    params![table, name],|r|r.get(0),
                )?;
                if !exists { t.execute(sql,[])?; }
            }
            Ok(())
        })?;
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
    pub fn admit(
        &self,
        k: &Key,
        act: Action,
        fence: i64,
        no_tools: bool,
        resume: bool,
    ) -> Result<Admission> {
        self.tx(|t|{
            if let Some(r)=Self::checked(t,k)? {return Ok(Admission::Original(r))}
            let initial=hash("ctx",&[&k.scope,"initial"]);
            t.execute("INSERT OR IGNORE INTO bot_scopes(scope,context) VALUES(?1,?2)",params![k.scope,initial])?;
            let (mut context,now):(String,i64)=t.query_row("SELECT context,fence FROM bot_scopes WHERE scope=?1",[&k.scope],|r|Ok((r.get(0)?,r.get(1)?)))?;
            let current=Self::cur(t,&k.scope)?;
            let mut target=None;
            let mut previous=None;
            let state=match act {
                Action::Submit=>{
                    if now!=fence {return Ok(Admission::Refused)}
                    if let Some(c)=current.as_ref()
                        && (matches!(c.state.as_str(), "sending" | "working")
                            || (resume && c.state=="unknown" && c.task.is_some()))
                    {
                        return Ok(Admission::Wait(c.clone()));
                    }
                    let mut fork=false;
                    if resume {
                        // This is a candidate, not permission to resume. The host checks its
                        // own latest input, stop, workspace, dispatch settlement and epoch.
                        previous=current.filter(|c| c.context==context && c.state=="canceled"
                            && c.task.as_deref().and_then(crate::bridge::ordinary_task_reference).is_some()).map(|c|c.event);
                        if previous.is_none() { return Ok(Admission::Refused); }
                    } else if let Some(c)=current.as_ref() {
                        // Ordinary messages never unlock a stopped or uncertain task.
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
            t.execute("INSERT INTO bot_inbox(event,scope,digest,origin_generation,context,action,target,state,resume_from)
                       VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![k.event,k.scope,k.digest,k.generation,context,act.as_str(),target,state,previous])?;
            if act==Action::Submit {t.execute("UPDATE bot_scopes SET newest=?1 WHERE scope=?2",params![k.event,k.scope])?;}
            Ok(Admission::New(Self::lookup(t,&k.event)?.ok_or(BridgeError::Storage)?))
        })
    }
    pub fn refuse(&self, k: &Key, no_tools: bool, reason: Option<&'static str>) -> Result<Row> {
        self.tx(|t| {
            if let Some(r) = Self::checked(t, k)? {
                return Ok(r);
            }
            let initial = hash("ctx", &[&k.scope, "initial"]);
            t.execute(
                "INSERT OR IGNORE INTO bot_scopes(scope,context) VALUES(?1,?2)",
                params![k.scope, initial],
            )?;
            let previous = Self::cur(t, &k.scope)?;
            let repeated = if let Some(row) = previous.as_ref().filter(|r| {
                reason.is_none()
                    && !no_tools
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
            let state = reason.unwrap_or(if repeated {
                "blocked_unconfirmed"
            } else {
                "busy"
            });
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

    pub fn lost_send(&self, key: &str, definite: bool, resume_applied: bool) -> Result<()> {
        self.conn()?.execute(
            "UPDATE bot_inbox SET state=?2,resume_applied=?3 WHERE event=?1 AND state='sending'",
            params![
                key,
                if definite { "failed" } else { "unknown" },
                resume_applied
            ],
        )?;
        Ok(())
    }
    pub fn confirm_resumed(&self, key: &str) -> Result<()> {
        self.conn()?.execute(
            "UPDATE bot_inbox SET resume_applied=1 WHERE event=?1 AND state='unknown' AND resume_from IS NOT NULL AND resume_applied=0",
            [key],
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
                        AND r.action='submit'
                        AND ((entry.resume_from IS NULL AND r.state='completed')
                             OR (r.event=entry.resume_from AND r.state='canceled'))
                        AND r.rowid<entry.rowid ORDER BY r.rowid DESC LIMIT 1)
                     FROM bot_inbox entry WHERE newest=?1 AND entry.event=?1",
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
        self.claim_delivery(event, phase, None)
    }

    pub(crate) fn begin_initial_text_final(&self, event: &str, owner_scope: &str) -> Result<bool> {
        self.claim_delivery(event, "final", Some(owner_scope))
    }

    fn claim_delivery(&self, event: &str, phase: &str, owner_scope: Option<&str>) -> Result<bool> {
        // Same event/phase claim as old clients, including on rollback. Record
        // transport provenance together with the first claim, not on ACK or read.
        Ok(self.conn()?.execute(
            "INSERT INTO bot_delivery(event,phase,status,reply_origin)
             SELECT b.event,?2,'sending',
               CASE WHEN b.scope=?3 AND b.action='submit' AND b.state='completed'
                      AND b.task IS NOT NULL AND NOT EXISTS(
                   SELECT 1 FROM bot_delivery previous WHERE previous.event=b.event
                      AND previous.phase IN ('progress','stop_close')
               ) THEN ?4 END
             FROM bot_inbox b WHERE b.event=?1 AND NOT(b.action='submit' AND b.stop!=0 AND b.state='completed')
             ON CONFLICT(event,phase) DO NOTHING",
            params![event, phase, owner_scope, INITIAL_TEXT_FINAL],
        )? == 1)
    }

    pub(crate) fn initial_text_receipt(
        &self,
        status_event: &str,
        task: &str,
        owner_scope: &str,
    ) -> Result<Option<InitialTextReceipt>> {
        let db = Connection::open_with_flags(
            &self.0,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(30))?;
        let status: Option<String> = db
            .query_row(
                "SELECT d.status FROM bot_inbox q
                 JOIN bot_inbox original ON original.event=q.target AND original.scope=q.scope AND original.context=q.context
                 JOIN bot_delivery d ON d.event=original.event AND d.phase='final' AND d.reply_origin=?4
                 WHERE q.event=?1 AND q.scope=?2 AND q.action='status'
                   AND original.action='submit' AND original.task=?3 AND original.state='completed'",
                params![status_event, owner_scope, task, INITIAL_TEXT_FINAL],
                |r| r.get(0),
            )
            .optional()?;
        Ok(match status.as_deref() {
            Some("confirmed") => Some(InitialTextReceipt::Confirmed),
            Some("rejected") => Some(InitialTextReceipt::Rejected),
            Some("unknown") => Some(InitialTextReceipt::Unknown),
            // Reservation, locally unsent and absent do not prove a terminal wire attempt.
            _ => None,
        })
    }
    pub fn begin_export_notice(&self, event: &str) -> Result<bool> {
        Ok(self.conn()?.execute(
            "INSERT INTO bot_delivery(event,phase,status)
             SELECT e.event,'export_notice','sending' FROM bot_inbox e
             WHERE e.event=?1 AND e.action='file' AND e.state='control' AND e.target IS NOT NULL
               AND EXISTS(SELECT 1 FROM bot_delivery d
                   WHERE d.event=e.event AND d.phase='control' AND d.status='not_sent')
             ON CONFLICT(event,phase) DO NOTHING",
            [event],
        )? == 1)
    }

    pub fn begin_notification(&self, k: &Key, id: &str, require_passive_ack: bool) -> Result<bool> {
        // Newly supported file notifications require the original passive close
        // to have been durably acknowledged, not just attempted on the wire.
        Ok(self.conn()?.execute("INSERT INTO bot_delivery(event,phase,status)
            SELECT e.event,'final','sending' FROM bot_inbox e JOIN bot_scopes s ON e.scope=s.scope AND e.context=s.context AND s.newest=e.event
            WHERE e.event=?1 AND e.scope=?2 AND e.digest=?3 AND e.task=?4 AND e.origin_generation=?5
                AND e.action='submit' AND e.state='completed' AND e.stop=0
                AND (NOT ?6 OR EXISTS(SELECT 1 FROM bot_delivery d
                    WHERE d.event=e.event AND d.phase='progress' AND d.status='confirmed'))
            ON CONFLICT(event,phase) DO NOTHING",params![k.event,k.scope,k.digest,id,k.generation,require_passive_ack])?==1)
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
        self.set_timed_delivery_status(event, phase, status, None)
    }
    pub(crate) fn set_timed_delivery_status(
        &self,
        event: &str,
        phase: &str,
        status: &'static str,
        timing: Option<&str>,
    ) -> Result<()> {
        let count = self.conn()?.execute(
            "UPDATE bot_delivery SET status=?3,timing=?4 WHERE event=?1 AND phase=?2 AND status='sending'",
            params![event, phase, status, timing],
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
    fn explicit_resume_preserves_old_receipt_and_restores_only_a_known_refusal() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = dir.path().join("old-ledger.sqlite");
        let raw = Connection::open(&path).unwrap();
        raw.execute_batch("CREATE TABLE bot_scopes(scope TEXT PRIMARY KEY, context TEXT NOT NULL, newest TEXT,
            fence INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE bot_inbox(event TEXT PRIMARY KEY, scope TEXT NOT NULL REFERENCES bot_scopes(scope),
            digest TEXT NOT NULL,origin_generation TEXT NOT NULL,context TEXT NOT NULL,action TEXT NOT NULL,
            target TEXT REFERENCES bot_inbox(event),task TEXT,state TEXT NOT NULL,stop INTEGER NOT NULL DEFAULT 0);
            INSERT INTO bot_scopes(scope,context,newest,fence) VALUES('owner','original-context','initial',1);
            INSERT INTO bot_inbox(event,scope,digest,origin_generation,context,action,task,state,stop)
            VALUES('initial','owner','body-original','gen','original-context','submit',
                'ordinary-v1:same-thread:stopped-run','canceled',2);").unwrap();
        drop(raw);
        let db = Ledger::open(&path).unwrap();
        let key = |event: &str| Key {
            scope: "owner".into(),
            event: event.into(),
            digest: format!("body-{event}"),
            generation: "new-generation".into(),
        };
        let original = db.get("initial").unwrap();
        assert_eq!(original.state, "canceled");
        assert!(original.resume_from.is_none() && !original.resume_applied);

        let refused = key("new-rejected");
        assert!(matches!(
            db.admit(&refused, Action::Submit, 0, false, true).unwrap(),
            Admission::Refused
        ));
        let Admission::New(entry) = db.admit(&refused, Action::Submit, 1, false, true).unwrap()
        else {
            panic!("original candidate")
        };
        assert_eq!(entry.context, original.context);
        assert_eq!(entry.resume_from.as_deref(), Some(original.event.as_str()));
        db.rejected_before_admission(&entry.event, "resume_input_rejected")
            .unwrap();
        assert_eq!(db.operator_head("owner").unwrap().unwrap().event, "initial");
        assert!(
            matches!(db.admit(&refused, Action::Submit, 1, false, true).unwrap(),Admission::Original(row)
            if row.state=="resume_input_rejected")
        );

        let lost = key("next-unconfirmed");
        assert!(matches!(
            db.admit(&lost, Action::Submit, 1, false, true).unwrap(),
            Admission::New(_)
        ));
        drop(db);
        let db = Ledger::open(&path).unwrap();
        db.recover_interrupted_sends().unwrap();
        let replay = db.original(&lost).unwrap().unwrap();
        assert_eq!(replay.state, "unknown");
        assert_eq!(replay.resume_from.as_deref(), Some("initial"));
        assert!(!replay.resume_applied);
        db.confirm_resumed(&lost.event).unwrap();
        assert!(db.get(&lost.event).unwrap().resume_applied);
        assert!(matches!(
            db.admit(&key("other"), Action::Submit, 1, false, true)
                .unwrap(),
            Admission::Refused
        ));
        // A late definite refusal doesn't replace a newer selection or wipe unknown evidence.
        db.rejected_before_admission(&lost.event, "resume_input_rejected")
            .unwrap();
        assert_eq!(
            Ledger::cur(&db.conn().unwrap(), "owner")
                .unwrap()
                .unwrap()
                .event,
            lost.event
        );
        assert_eq!(db.get("initial").unwrap().task, original.task);
        assert_eq!(db.get("initial").unwrap().state, "canceled");
    }

    #[test]
    fn export_notice_requires_the_same_unpublished_file_and_one_claim() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let db = Ledger::open(&dir.path().join("events.sqlite")).unwrap();
        let event = |name: &str| Key {
            scope: "owner".into(),
            event: name.into(),
            digest: name.into(),
            generation: "one".into(),
        };
        db.admit(&event("original"), Action::Submit, 0, false, false)
            .unwrap();
        db.save_task("original", "verified-original", State::Completed)
            .unwrap();
        for (name, action, media_receipt) in [
            ("unsent", Action::Export, Some("not_sent")),
            ("unknown", Action::Export, Some("unknown")),
            ("rejected", Action::Export, Some("rejected")),
            ("confirmed", Action::Export, Some("confirmed")),
            ("unanswered", Action::Export, None),
            ("different-kind", Action::Status, Some("not_sent")),
        ] {
            db.admit(&event(name), action, 0, false, false).unwrap();
            assert!(db.begin_delivery(name, "control").unwrap());
            if let Some(status) = media_receipt {
                db.set_delivery_status(name, "control", status).unwrap();
            }
            assert_eq!(db.begin_export_notice(name).unwrap(), name == "unsent");
            assert!(!db.begin_export_notice(name).unwrap());
        }
        assert!(!db.begin_export_notice("missing").unwrap());
    }

    #[test]
    fn initial_text_receipt_uses_the_frozen_owner_target_not_the_status_callback_ack() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let db = Ledger::open(&dir.path().join("events.sqlite")).unwrap();
        let key = |scope: &str, event: &str| Key {
            scope: scope.into(),
            event: event.into(),
            digest: event.into(),
            generation: "current".into(),
        };
        let mut observed = Vec::new();
        for (n, (wire, receipt)) in [
            ("confirmed", InitialTextReceipt::Confirmed),
            ("rejected", InitialTextReceipt::Rejected),
            ("unknown", InitialTextReceipt::Unknown),
        ]
        .into_iter()
        .enumerate()
        {
            let event = format!("submit-{n}");
            let query = format!("status-{n}");
            let task = format!("ordinary-v1:thread:run-{n}");
            db.admit(&key("owner", &event), Action::Submit, 0, false, false)
                .unwrap();
            db.save_task(&event, &task, State::Completed).unwrap();
            db.admit(&key("owner", &query), Action::Status, 0, false, false)
                .unwrap();
            assert!(db.begin_delivery(&query, "control").unwrap());
            db.set_delivery_status(&query, "control", "confirmed")
                .unwrap();
            assert_eq!(
                db.initial_text_receipt(&query, &task, "owner").unwrap(),
                None
            );
            assert!(db.begin_initial_text_final(&event, "owner").unwrap());
            assert!(!db.begin_delivery(&event, "final").unwrap());
            assert_eq!(
                db.conn()
                    .unwrap()
                    .execute(
                        "INSERT INTO bot_delivery(event,phase,status)
                         SELECT event,'final','sending' FROM bot_inbox WHERE event=?1
                         ON CONFLICT(event,phase) DO NOTHING",
                        [&event],
                    )
                    .unwrap(),
                0
            );
            assert_eq!(
                db.initial_text_receipt(&query, &task, "owner").unwrap(),
                None
            );
            db.set_delivery_status(&event, "final", wire).unwrap();
            observed.push((query, task, receipt));
        }
        db.admit(
            &key("other", "other-status"),
            Action::Status,
            0,
            false,
            false,
        )
        .unwrap();
        for (query, task, receipt) in observed {
            assert_eq!(
                db.initial_text_receipt(&query, &task, "owner").unwrap(),
                Some(receipt)
            );
            assert_eq!(
                db.initial_text_receipt(&query, "other-task", "owner")
                    .unwrap(),
                None
            );
            assert_eq!(
                db.initial_text_receipt(&query, &task, "other").unwrap(),
                None
            );
            assert_eq!(
                db.initial_text_receipt("other-status", &task, "owner")
                    .unwrap(),
                None
            );
        }
    }

    #[test]
    fn legacy_and_over_window_receipts_never_claim_an_initial_text_reply() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = dir.path().join("events.sqlite");
        let key = |event: &str| Key {
            scope: "owner".into(),
            event: event.into(),
            digest: event.into(),
            generation: "current".into(),
        };
        let task = |event: &str| format!("ordinary-v1:thread:{event}");
        let db = Ledger::open(&path).unwrap();
        db.admit(&key("legacy"), Action::Submit, 0, false, false)
            .unwrap();
        db.save_task("legacy", &task("legacy"), State::Completed)
            .unwrap();
        {
            // Restore the exact old three-column delivery schema in this new
            // fixture, then use the old writer's actual explicit column list.
            let old = db.conn().unwrap();
            old.execute("ALTER TABLE bot_delivery DROP COLUMN reply_origin", [])
                .unwrap();
            assert_eq!(
                old.execute(
                    "INSERT INTO bot_delivery(event,phase,status) VALUES('legacy','final','confirmed')",
                    [],
                )
                .unwrap(),
                1
            );
        }
        drop(db);
        drop(Ledger::open(&path).unwrap());
        let db = Ledger::open(&path).unwrap();
        db.admit(&key("legacy-status"), Action::Status, 0, false, false)
            .unwrap();
        assert_eq!(
            db.initial_text_receipt("legacy-status", &task("legacy"), "owner")
                .unwrap(),
            None
        );
        assert!(!db.begin_initial_text_final("legacy", "owner").unwrap());

        for (event, path) in [
            ("rolled-back", "old-writer"),
            ("progress-only", "no-final"),
            ("long-notice", "notify"),
            ("long-passive", "late-passive"),
            ("stop-closed", "stopped"),
            ("unsent", "unsent"),
        ] {
            assert!(matches!(
                db.admit(
                    &key(event),
                    Action::Submit,
                    db.fence("owner").unwrap(),
                    false,
                    false
                )
                .unwrap(),
                Admission::New(_)
            ));
            db.save_task(event, &task(event), State::Working).unwrap();
            if matches!(path, "no-final" | "notify" | "late-passive") {
                assert!(db.begin_delivery(event, "progress").unwrap());
                db.set_delivery_status(event, "progress", "confirmed")
                    .unwrap();
            }
            if path == "stopped" {
                assert!(db.begin_running_indicator(event, &task(event)).unwrap());
                db.set_delivery_status(event, "stream_open", "confirmed")
                    .unwrap();
                db.admit(&key("stop"), Action::Stop, 0, false, false)
                    .unwrap();
            }
            db.save_task(event, &task(event), State::Completed).unwrap();
            match path {
                "old-writer" => {
                    // Old code can see the task and send normally using the original SQL;
                    // it cannot retroactively claim the proved text final of a newer writer.
                    assert_eq!(
                        db.conn()
                            .unwrap()
                            .execute(
                                "INSERT INTO bot_delivery(event,phase,status)
                                 SELECT event,'final','confirmed' FROM bot_inbox WHERE event=?1
                                 ON CONFLICT(event,phase) DO NOTHING",
                                [event],
                            )
                            .unwrap(),
                        1
                    );
                }
                "notify" => {
                    assert!(
                        db.begin_notification(&key(event), &task(event), true)
                            .unwrap()
                    );
                    db.set_delivery_status(event, "final", "confirmed").unwrap();
                }
                "late-passive" => {
                    assert!(db.begin_initial_text_final(event, "owner").unwrap());
                    db.set_delivery_status(event, "final", "confirmed").unwrap();
                }
                "stopped" => {
                    assert!(!db.begin_initial_text_final(event, "owner").unwrap());
                    assert!(db.begin_stopped_close(event).unwrap());
                    db.set_delivery_status(event, "stop_close", "confirmed")
                        .unwrap();
                }
                "unsent" => {
                    assert!(db.begin_initial_text_final(event, "owner").unwrap());
                    db.set_delivery_status(event, "final", "not_sent").unwrap();
                }
                _ => {}
            }
            let query = format!("{event}-status");
            db.admit(&key(&query), Action::Status, 0, false, false)
                .unwrap();
            assert_eq!(
                db.initial_text_receipt(&query, &task(event), "owner")
                    .unwrap(),
                None
            );
        }
    }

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
        db.admit(&k, Action::Submit, 0, false, false).unwrap();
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
        db.admit(&stop, Action::Stop, 0, false, false).unwrap();
        assert!(!step("stream_open", "stream_2"));
    }
}
