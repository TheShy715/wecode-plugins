mod catalog;

use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use tokio::{sync::mpsc, task::JoinHandle};

const WIRE_BYTES: usize = 1024 * 1024;
const PACKAGE: &str = "wecode.magpie";
const SERVICE: &str = "model.provider.wecode.magpie";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn provider_matches(value: &Value) -> bool {
    value["package"] == PACKAGE
        && value["service"] == SERVICE
        && value["api_major"] == 1
        && ["artifact", "process_generation"]
            .iter()
            .all(|k| value[*k].as_str().is_some_and(|s| !s.is_empty()))
}
fn valid_call(value: &Value) -> bool {
    provider_matches(&value["provider"])
        && value["call"]["epoch"].as_u64().is_some()
        && [
            &value["call"]["invocation"],
            &value["call"]["task"]["instance"],
            &value["call"]["task"]["task"],
        ]
        .iter()
        .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
}

fn send(message: Value) -> Result<(), ()> {
    let bytes = serde_json::to_vec(&json!({"version":1,"message":message})).map_err(|_| ())?;
    if bytes.len() > WIRE_BYTES {
        return Err(());
    }
    let mut out = io::stdout().lock();
    out.write_all(&bytes)
        .and_then(|_| out.write_all(b"\n"))
        .and_then(|_| out.flush())
        .map_err(|_| ())
}
fn result(address: &Value, outcome: Value) -> Result<(), ()> {
    send(json!({"kind":"result","address":address,"outcome":outcome}))
}
fn error(code: &str, message: &str) -> Value {
    json!({"status":"failed","code":code,"message":message})
}

// A bounded independent reader allows cancellation while a GET is waiting for its server.
fn frames(input: impl BufRead, out: mpsc::Sender<Result<Value, ()>>) {
    let mut input = input;
    let mut line = Vec::new();
    loop {
        let part = match input.fill_buf() {
            Ok([]) if line.is_empty() => return,
            Ok([]) | Err(_) => {
                let _ = out.blocking_send(Err(()));
                return;
            }
            Ok(part) => part,
        };
        let newline = part.iter().position(|&b| b == b'\n');
        let len = newline.unwrap_or(part.len());
        if len > WIRE_BYTES - line.len() {
            let _ = out.blocking_send(Err(()));
            return;
        }
        line.extend_from_slice(&part[..len]);
        input.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            let frame = serde_json::from_slice(&line).map_err(|_| ());
            let invalid = frame.is_err();
            if out.blocking_send(frame).is_err() || invalid {
                return;
            }
            line.clear();
        }
    }
}

struct Pending {
    address: Value,
    job: JoinHandle<Value>,
}

async fn run() -> Result<(), ()> {
    let client = catalog::client().map_err(|_| ())?;
    let (tx, mut input) = mpsc::channel(1);
    std::thread::spawn(move || frames(io::stdin().lock(), tx));
    let mut initialized: Option<Value> = None;
    let mut pending: Option<Pending> = None;
    let mut eof = false;
    loop {
        if eof && pending.is_none() {
            return Ok(());
        }
        tokio::select! {
            biased;
            completed=async { match pending.as_mut() {
                Some(p) => (&mut p.job).await, None=> std::future::pending().await,
            } } => {
                let p=pending.take().ok_or(())?;
                result(&p.address,completed.map_err(|_| ())?)?;
            }
            frame=input.recv(), if !eof => {
                let Some(frame)=frame else {eof=true;continue};
                let frame=frame?;
                if frame["version"]!=1 { return Err(()); }
                let msg=&frame["message"];
                match msg["kind"].as_str() {
                    Some("initialize") if initialized.is_none() && pending.is_none() && provider_matches(&msg["provider"]) && msg["package_version"]==VERSION =>{
                        initialized=Some(msg["provider"].clone());
                        send(json!({"kind":"ready","provider":msg["provider"],"package_version":VERSION}))?;
                    }
                    Some("call")=>{
                        let request=&msg["request"];
                        let address=&request["address"];
                        if !valid_call(address) || initialized.as_ref().is_some_and(|provider| provider!=&address["provider"]){return Err(());}
                        if let Some(p)=pending.as_ref() {
                            // A repeated address cannot acquire a second, conflicting terminal result.
                            if &p.address==address{return Err(());}
                            result(address,error("busy","another catalog request is still active"))?;
                            continue;
                        }
                        if request["method"]!="catalog" {result(address,error("unsupported_method","only catalog is supported"))?;continue;}
                        let Ok(args)=serde_json::from_value(request["arguments"].clone()) else {
                            result(address,error("invalid_argument","expected public provider_id, connection, and optional discovered_models"))?;continue;
                        };
                        let client=client.clone();
                        let job=tokio::spawn(async move {match catalog::discover(args,&client).await {
                            Ok(value)=>json!({"status":"succeeded","value":value}),
                            Err(message)=>error("invalid_argument",message),
                        }});
                        pending=Some(Pending{address:address.clone(),job});
                    }
                    Some("cancel")=>{
                        if pending.as_ref().is_some_and(|p| p.address==msg["address"]){
                            let p=pending.take().ok_or(())?;
                            p.job.abort();
                            // A concurrent completion wins over cancellation: return its actual result.
                            let outcome=match p.job.await {
                                Ok(value)=>value,Err(e) if e.is_cancelled()=>json!({"status":"cancelled","message":"catalog request cancelled"}),Err(_)=>return Err(()),
                            };
                            result(&p.address,outcome)?;
                        }
                    }
                    _=>return Err(()),
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if run().await.is_err() {
        // Never echo vendor bodies, transport error strings, addresses or user settings.
        eprintln!("wecode.magpie: rejected process frame or failed transport");
        std::process::exit(1);
    }
}
