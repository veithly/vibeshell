//! The separate companion only accepts an explicit pairing ID. It never
//! initializes desktop storage, probes the Tauri daemon or starts a session.
use super::{transport, MAX_READ};
use crate::{mcp::server::MCP_PROTOCOL_VERSION, Backend};
use anyhow::{bail, ensure, Result};
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    path::Path,
};

const LIMIT: u64 = 16 * 1024;
const UNSHARED: &str = "Not shared. Check the active link and review the request in VibeShell.";

pub fn run(args: &[String]) -> Result<()> {
    let [mode, link] = args else {
        bail!("usage: vibeshell-session <read|mcp> <link-id>")
    };
    let root = Backend::data_dir().map_err(|_| anyhow::anyhow!("Preview profile unavailable"))?;
    let rt = crate::backend::runtime().map_err(|_| anyhow::anyhow!("Runtime unavailable"))?;
    match mode.as_str() {
        "read" => {
            let result = rt
                .block_on(transport::read(&root, link, false, MAX_READ))
                .map_err(|_| anyhow::anyhow!(UNSHARED))?;
            writeln!(std::io::stdout().lock(), "{result}")?;
        }
        "mcp" => {
            let mut input = std::io::stdin().lock();
            let mut output = std::io::stdout().lock();
            loop {
                let mut line = Vec::new();
                if input
                    .by_ref()
                    .take(LIMIT + 1)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    break;
                }
                ensure!(line.len() as u64 <= LIMIT, "Message too large");
                if let Some(result) = rt.block_on(rpc(&root, link, &line)) {
                    serde_json::to_writer(&mut output, &result)?;
                    output.write_all(b"\n")?;
                    output.flush()?;
                }
            }
        }
        _ => bail!("Use read or mcp with a preview link."),
    }
    Ok(())
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

async fn rpc(root: &Path, link: &str, line: &[u8]) -> Option<Value> {
    let Ok(call) = serde_json::from_slice::<Value>(line) else {
        return Some(error(Value::Null, -32700, "Parse error"));
    };
    if call["jsonrpc"] != "2.0" || !call["method"].is_string() {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    let id = call.get("id")?.clone();
    if !id.is_string() && !id.is_number() {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    let result = match call["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion":MCP_PROTOCOL_VERSION,
            "capabilities":{"tools":{}},
            "serverInfo":{"name":"vibeshell-gpui-session","version":env!("CARGO_PKG_VERSION")}
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools":[{
            "name":"session_read",
            "description":"Request a one-time, user-reviewed escaped excerpt of the paired SSH terminal. Never starts a session or sends input.",
            "inputSchema":{"type":"object","properties":{
                "max_bytes":{"type":"integer","minimum":1,"maximum":MAX_READ,"default":MAX_READ}
            },"additionalProperties":false}
        }]}),
        "tools/call" => {
            let params = &call["params"];
            if params["name"] != "session_read" {
                return Some(error(id, -32602, "Unsupported tool"));
            }
            let limit = match params.get("arguments") {
                None => MAX_READ,
                Some(Value::Object(args)) if args.is_empty() => MAX_READ,
                Some(Value::Object(args)) if args.len() == 1 => {
                    let Some(n) = args
                        .get("max_bytes")
                        .and_then(Value::as_u64)
                        .filter(|n| (1..=MAX_READ as u64).contains(n))
                    else {
                        return Some(error(id, -32602, "Invalid arguments"));
                    };
                    n as usize
                }
                _ => return Some(error(id, -32602, "Invalid arguments")),
            };
            match transport::read(root, link, true, limit).await {
                Ok(text) => json!({"content":[{"type":"text","text":text}],"isError":false}),
                Err(_) => json!({"content":[{"type":"text","text":UNSHARED}],"isError":true}),
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
