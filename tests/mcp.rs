//! `devdeck mcp` over real stdin/stdout. No stacks are touched: devdeck looks in an
//! empty temp folder for runtimes and has no pins or trusted folders.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn an_agent_can_initialize_list_tools_and_call_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_devdeck"))
        .arg("mcp")
        .current_dir(dir.path())
        .env("DEVDECK_CONFIG", dir.path().join("none.toml"))
        .env("DEVDECK_RUNTIME_DIRS", dir.path())
        .env("DEVDECK_PIN", "")
        .env("DEVDECK_AVAILABLE", "0")
        .env("DEVDECK_WORKTREES", "0")
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ask = |msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        if msg.get("id").is_none() {
            return Value::Null;
        }
        serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap()
    };

    let init = ask(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "0"}}}));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
    ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let list = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"read_logs") && names.contains(&"wait_until_ready"),
        "{names:?}"
    );

    let call = ask(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "list_stacks", "arguments": {}}}));
    assert_eq!(call["id"], 3);
    assert_eq!(call["result"]["isError"], false, "{call}");
    let text = call["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        json!([]),
        "{text}"
    );

    // A command that fails comes back as a tool error with devdeck's message.
    let call = ask(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": {"name": "list_processes", "arguments": {"stack": "nope"}}}));
    assert_eq!(call["result"]["isError"], true, "{call}");

    drop(stdin);
    assert!(child.wait().unwrap().success());
}
