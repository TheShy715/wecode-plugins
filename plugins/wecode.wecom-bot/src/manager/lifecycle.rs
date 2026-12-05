use super::{Bot, Manager};
use crate::{config::StateDir, runner, wire::Endpoint};
use std::{collections::HashMap, io, time::Duration};
use tokio::{
    sync::{oneshot, watch},
    task::JoinSet,
};

struct Running {
    revision: String,
    stop: watch::Sender<bool>,
}

pub(crate) fn serve(
    state: StateDir,
    port: u16,
    mut eof: oneshot::Receiver<()>,
) -> Result<(), &'static str> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "channel runtime unavailable")?;
    runtime.block_on(async move {
        let manager=Manager::new(state);
        let mut running=HashMap::<String,Running>::new();
        let mut workers=JoinSet::new();
        let mut terminal=HashMap::<String,String>::new();
        let mut tick=tokio::time::interval(Duration::from_millis(125));
        let outcome: io::Result<()> = loop {
            tokio::select! {
                biased;
                _ = &mut eof => break Ok(()),
                Some(result)=workers.join_next(), if !workers.is_empty() => {
                    let Ok((bot,revision,stopped)): Result<(Bot,String,bool),_> = result else {
                        break Err(io::Error::other("channel worker failed"));
                    };
                    running.remove(&bot.key);
                    if !stopped {
                        terminal.insert(bot.key, revision);
                    }
                }
                _ = tick.tick() => {
                    let Ok(_lease) = manager.lock() else { continue; };
                    if manager.migrate().is_err() {continue;}
                    let bots=match manager.slots_for(|_,_| Ok(())){Ok(bots)=>bots,Err(error)=>break Err(error)};
                    // Revoke workers that disappeared or lost verifiable identity. Do not
                    // disconnect independent healthy slots, or mutate the unreadable record.
                    for (key,slot) in &running {
                        if !bots.iter().any(|b| &b.key == key) {slot.stop.send_replace(true);}
                    }
                    // Retire a failed connection's own start revision only.
                    // Temporary storage contention never blocks healthy workers.
                    terminal.retain(|key,revision| {
                        let Some(bot) = bots.iter().find(|b| &b.key == key) else {return false};
                        match bot.desired() {
                        Ok(Some(wanted)) if &wanted == revision => bot.stop().is_err(),
                        Ok(_) => false,
                        Err(_) => true,
                    }});
                    if let Err(error)=manager.reconcile_lease(&bots) {break Err(error); }
                    for bot in bots {
                        let wanted=bot.desired().ok().flatten();
                        if let Some(slot)=running.get(&bot.key) {
                            if wanted.as_ref()!=Some(&slot.revision) {slot.stop.send_replace(true);}
                            continue
                        }
                        let Some(revision)=wanted else {continue};
                        if terminal.contains_key(&bot.key) {continue;}
                        // Another supervisor may already own this exact start revision.
                        // Only an elected worker may retire it; retry a busy lease next tick.
                        let lease = match bot.state.acquire_runner() {
                            Ok(lease) => lease,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                            Err(_) => {terminal.insert(bot.key,revision); continue;}
                        };
                        let (stop,mut stopped)=watch::channel(false);
                        running.insert(bot.key.clone(),Running{revision:revision.clone(),stop});
                        workers.spawn(async move {
                            let _ = runner::run_locked(bot.state.clone(),lease,Endpoint::official(),Some(port),async {
                                let _ = stopped.changed().await;
                            }).await;
                            (bot,revision,*stopped.borrow())
                        });
                    }
                }
            }
        };
        for slot in running.values(){slot.stop.send_replace(true);}
        while workers.join_next().await.is_some() {}
        outcome
    }).map_err(|_| "managed channel catalogue unavailable")
}
