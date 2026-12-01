//! One RPC call to a running engine, as the window would make it: for
//! scripts that need a method the CLI and the MCP server don't offer
//! (scripts/check/hidden-fork-prefix.sh calls `HiddenForkProbe` with it).
//!
//!   rpc_call <ipc-port> <data-dir> <method> [<params json>]
//!
//! Dials with the owner's IPC token from <data-dir>/ipc-token. Prints the
//! reply as one JSON line and exits 0; an error prints `error: <it>` on
//! stderr and exits 1.
use std::path::Path;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("usage: rpc_call <ipc-port> <data-dir> <method> [<params json>]");
        std::process::exit(2);
    }
    let port: u16 = args[0].parse().expect("ipc port");
    let params: serde_json::Value = match args.get(3) {
        Some(raw) => serde_json::from_str(raw).expect("params are JSON"),
        None => serde_json::json!({}),
    };
    let client = match zend_rpc::connect_ipc(port, Some(Path::new(&args[1]))).await {
        Ok(client) => client,
        Err(e) => {
            eprintln!("error: no engine on 127.0.0.1:{port}: {e}");
            std::process::exit(1);
        }
    };
    match client.call(&args[2], params).await {
        Ok(reply) => println!("{reply}"),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
