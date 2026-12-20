//! `devdeck mcp`: a Model Context Protocol server on stdin/stdout, so an agent can see
//! and control every stack without a shell: list stacks and processes, read logs,
//! start, stop and restart, wait until ready, run tasks, check ports.
//!
//! Each tool runs this same binary with the matching command and `--json`, so a tool
//! behaves exactly like the CLI (and the skill text) says. Calls run on their own
//! threads, so a long `wait` doesn't hold up the others.

use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::{Value, json};

/// Protocol versions this server speaks, newest first. A client asking for one of these
/// gets it back; otherwise the newest.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "devdeck sees every devenv stack on this machine. Start with \
list_stacks, then list_processes: a process's phase is its health (ready, starting, \
waiting, stopped, exited, gave_up). Read logs with read_logs before restarting anything. \
After start_stack or a restart, wait_until_ready tells you when everything settled. \
stack is a stack id from list_stacks, its name, folder, or a unique part of its id; \
leave it out to use the folder this server runs in.";

type Argv = fn(&Value) -> Result<Vec<String>, String>;

struct Tool {
    name: &'static str,
    description: &'static str,
    /// JSON Schema properties, and which are required.
    properties: Value,
    required: &'static [&'static str],
    read_only: bool,
    destructive: bool,
    argv: Argv,
}

fn stack_prop() -> Value {
    json!({"type": "string", "description": "Stack id (e.g. shop-login/api), name, folder or unique part of its id. Omit for the stack in the server's folder."})
}

fn tools() -> Vec<Tool> {
    vec![
        Tool {
            name: "list_stacks",
            description: "List devenv stacks: running ones, and with all=true every stopped one that could be started. Each has its id, folder, branch, state, group and process counts.",
            properties: json!({
                "all": {"type": "boolean", "description": "Also list stopped stacks that could be started."},
                "group": {"type": "string", "description": "Only stacks in this group (config `groups`)."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["ls", "--json"]);
                flag(&mut v, a, "all", "--all");
                opt(&mut v, a, "group", "--group")?;
                Ok(v)
            },
        },
        Tool {
            name: "list_processes",
            description: "List processes with phase, restarts and ports, in one stack or every running one. usage=true adds CPU and memory per process and per stack.",
            properties: json!({
                "stack": stack_prop(),
                "usage": {"type": "boolean", "description": "Add CPU percent and memory bytes (takes half a second)."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["ps", "--json"]);
                opt(&mut v, a, "stack", "--stack")?;
                flag(&mut v, a, "usage", "--usage");
                Ok(v)
            },
        },
        Tool {
            name: "read_logs",
            description: "Read recent output of processes (all in the stack when none are named), optionally filtered by a regular expression. One JSON object per line: stack, process, stream, line.",
            properties: json!({
                "stack": stack_prop(),
                "processes": {"type": "array", "items": {"type": "string"}, "description": "Process names; omit for every process in the stack."},
                "tail": {"type": "integer", "minimum": 1, "description": "Lines per process, from the end. Default 100."},
                "grep": {"type": "string", "description": "Only lines matching this regular expression."},
                "ignore_case": {"type": "boolean"},
                "context": {"type": "integer", "minimum": 0, "description": "Lines of context around each match."},
                "stream": {"type": "string", "enum": ["stdout", "stderr"], "description": "Only this stream."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["logs", "--json"]);
                opt(&mut v, a, "stack", "--stack")?;
                num(&mut v, a, "tail", "--tail")?;
                opt(&mut v, a, "grep", "--grep")?;
                flag(&mut v, a, "ignore_case", "--ignore-case");
                num(&mut v, a, "context", "--context")?;
                match a.get("stream").and_then(Value::as_str) {
                    Some("stdout") => v.push("--stdout".into()),
                    Some("stderr") => v.push("--stderr".into()),
                    Some(other) => {
                        return Err(format!("stream must be stdout or stderr, not {other:?}"));
                    }
                    None => {}
                }
                v.extend(list(a, "processes")?);
                Ok(v)
            },
        },
        control_tool(
            "restart_processes",
            "restart",
            "Restart processes in a running stack (all=true for every one).",
        ),
        control_tool(
            "stop_processes",
            "stop",
            "Stop processes; the stack's manager keeps running.",
        ),
        control_tool(
            "start_processes",
            "start",
            "Start processes that are stopped (dependencies start first).",
        ),
        Tool {
            name: "wait_until_ready",
            description: "Block until every process in a stack settles (ready, exited or gave up). Fails if any gave up or the timeout passed; the result lists each process's phase.",
            properties: json!({
                "stack": stack_prop(),
                "timeout_secs": {"type": "integer", "minimum": 1, "description": "Give up after this many seconds. Default 120."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["wait", "--json"]);
                opt(&mut v, a, "stack", "--stack")?;
                num(&mut v, a, "timeout_secs", "--timeout")?;
                Ok(v)
            },
        },
        Tool {
            name: "start_stack",
            description: "Start a stopped stack in the background (`devenv up -d` in its folder, behind its group's launch prefix). wait=true then waits until it settles.",
            properties: json!({
                "stack": stack_prop(),
                "wait": {"type": "boolean", "description": "Then wait until every process settles."}
            }),
            required: &[],
            read_only: false,
            destructive: false,
            argv: |a| {
                let mut v = args(&["up"]);
                opt(&mut v, a, "stack", "--stack")?;
                flag(&mut v, a, "wait", "--wait");
                Ok(v)
            },
        },
        Tool {
            name: "stop_stack",
            description: "Shut a stack down completely (`devenv processes down`): its processes and its manager.",
            properties: json!({"stack": stack_prop()}),
            required: &[],
            read_only: false,
            destructive: true,
            argv: |a| {
                let mut v = args(&["down"]);
                opt(&mut v, a, "stack", "--stack")?;
                Ok(v)
            },
        },
        Tool {
            name: "list_tasks",
            description: "List the tasks a stack's devenv.nix declares (builds, installers, seeds); works on stopped stacks. The first call for a stack evaluates its config, which takes seconds.",
            properties: json!({
                "stack": stack_prop(),
                "all": {"type": "boolean", "description": "Include devenv's own tasks and process tasks."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["tasks", "--json"]);
                opt(&mut v, a, "stack", "--stack")?;
                flag(&mut v, a, "all", "--all");
                Ok(v)
            },
        },
        Tool {
            name: "run_task",
            description: "Run a task (`devenv tasks run TASK` in the stack's folder) and return its output; fails with the task.",
            properties: json!({
                "task": {"type": "string", "description": "Task name from list_tasks, e.g. app:build."},
                "stack": stack_prop()
            }),
            required: &["task"],
            read_only: false,
            destructive: false,
            argv: |a| {
                let task = a
                    .get("task")
                    .and_then(Value::as_str)
                    .ok_or("task is required")?;
                let mut v = args(&["run", task]);
                opt(&mut v, a, "stack", "--stack")?;
                Ok(v)
            },
        },
        Tool {
            name: "list_ports",
            description: "Every running stack's ports, sorted, with clashes: two processes on one port, or a stopped process whose port is taken.",
            properties: json!({
                "all": {"type": "boolean", "description": "Include stopped processes' ports even when free."}
            }),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |a| {
                let mut v = args(&["ports", "--json"]);
                flag(&mut v, a, "all", "--all");
                Ok(v)
            },
        },
        Tool {
            name: "list_worktrees",
            description: "Every worktree of each repo that has a stack: branch against main, last commit, flags (merged, idle, uncommitted changes) and its stacks.",
            properties: json!({}),
            required: &[],
            read_only: true,
            destructive: false,
            argv: |_| Ok(args(&["worktrees", "--json"])),
        },
    ]
}

fn control_tool(name: &'static str, verb: &'static str, description: &'static str) -> Tool {
    let argv: Argv = match verb {
        "restart" => |a| control_argv("restart", a),
        "stop" => |a| control_argv("stop", a),
        _ => |a| control_argv("start", a),
    };
    Tool {
        name,
        description,
        properties: json!({
            "processes": {"type": "array", "items": {"type": "string"}, "description": "Process names from list_processes."},
            "all": {"type": "boolean", "description": "Every process in the stack."},
            "stack": stack_prop()
        }),
        required: &[],
        read_only: false,
        destructive: verb == "stop",
        argv,
    }
}

fn control_argv(verb: &str, a: &Value) -> Result<Vec<String>, String> {
    let mut v = args(&[verb]);
    opt(&mut v, a, "stack", "--stack")?;
    flag(&mut v, a, "all", "--all");
    let procs = list(a, "processes")?;
    if procs.is_empty() && !v.iter().any(|x| x == "--all") {
        return Err("name processes, or set all".into());
    }
    v.extend(procs);
    Ok(v)
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn flag(v: &mut Vec<String>, a: &Value, key: &str, f: &str) {
    if a.get(key).and_then(Value::as_bool) == Some(true) {
        v.push(f.into());
    }
}

fn opt(v: &mut Vec<String>, a: &Value, key: &str, f: &str) -> Result<(), String> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if !s.is_empty() => {
            v.push(f.into());
            v.push(s.clone());
            Ok(())
        }
        Some(Value::String(_)) => Ok(()),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn num(v: &mut Vec<String>, a: &Value, key: &str, f: &str) -> Result<(), String> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(n) => {
            let n = n.as_u64().ok_or(format!("{key} must be a whole number"))?;
            v.push(f.into());
            v.push(n.to_string());
            Ok(())
        }
    }
}

fn list(a: &Value, key: &str) -> Result<Vec<String>, String> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|x| {
                x.as_str()
                    .map(String::from)
                    .ok_or(format!("{key} must be strings"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be a list of strings")),
    }
}

fn tool_list() -> Value {
    let tools: Vec<Value> = tools()
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": {
                    "type": "object",
                    "properties": t.properties,
                    "required": t.required,
                    "additionalProperties": false
                },
                "annotations": {
                    "readOnlyHint": t.read_only,
                    "destructiveHint": t.destructive,
                    "openWorldHint": false
                }
            })
        })
        .collect();
    json!({ "tools": tools })
}

/// What answering a request takes: a reply now, or a tool to run first.
enum Step {
    Reply(Value),
    Run(Vec<String>),
    Nothing,
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn err(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn tool_error(id: &Value, text: impl Into<String>) -> Value {
    ok(
        id,
        json!({"content": [{"type": "text", "text": text.into()}], "isError": true}),
    )
}

fn step(msg: &Value) -> Step {
    let Some(id) = msg.get("id").filter(|i| !i.is_null()) else {
        return Step::Nothing; // a notification
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    match msg.get("method").and_then(Value::as_str) {
        Some("initialize") => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| VERSIONS.contains(v))
                .unwrap_or(VERSIONS[0]);
            Step::Reply(ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "devdeck", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS
                }),
            ))
        }
        Some("ping") => Step::Reply(ok(id, json!({}))),
        Some("tools/list") => Step::Reply(ok(id, tool_list())),
        Some("tools/call") => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let empty = json!({});
            let a = params.get("arguments").unwrap_or(&empty);
            match tools().into_iter().find(|t| t.name == name) {
                None => Step::Reply(err(id, -32602, format!("unknown tool {name:?}"))),
                Some(t) => match (t.argv)(a) {
                    Ok(argv) => Step::Run(argv),
                    Err(e) => Step::Reply(tool_error(id, e)),
                },
            }
        }
        Some(m) => Step::Reply(err(id, -32601, format!("method not found: {m}"))),
        None => Step::Reply(err(id, -32600, "no method")),
    }
}

/// Run devdeck with `argv` and turn its output into a tool result.
fn call(id: &Value, argv: &[String]) -> Value {
    let exe = std::env::current_exe().unwrap_or_else(|_| "devdeck".into());
    let out = Command::new(exe)
        .args(argv)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output();
    let out = match out {
        Ok(o) => o,
        Err(e) => return tool_error(id, format!("couldn't run devdeck: {e}")),
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = crate::launcher::strip_ansi(&String::from_utf8_lossy(&out.stderr));
    let mut text = stdout.trim_end().to_string();
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(stderr.trim_end());
    }
    if text.is_empty() {
        text = if out.status.success() {
            "(no output)".into()
        } else {
            format!("failed ({})", out.status)
        };
    }
    ok(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": !out.status.success()}),
    )
}

/// Serve requests from stdin until it closes.
pub fn serve() -> Result<()> {
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let send = |out: &Mutex<std::io::Stdout>, v: &Value| {
        let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    };
    let mut workers = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                send(
                    &out,
                    &err(&Value::Null, -32700, format!("parse error: {e}")),
                );
                continue;
            }
        };
        match step(&msg) {
            Step::Nothing => {}
            Step::Reply(r) => send(&out, &r),
            Step::Run(argv) => {
                let (out, id) = (out.clone(), msg["id"].clone());
                workers.push(std::thread::spawn(move || send(&out, &call(&id, &argv))));
            }
        }
    }
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params})
    }

    fn reply(msg: Value) -> Value {
        match step(&msg) {
            Step::Reply(r) => r,
            _ => panic!("expected a reply"),
        }
    }

    fn argv_for(tool: &str, a: Value) -> Vec<String> {
        match step(&request(
            "tools/call",
            json!({"name": tool, "arguments": a}),
        )) {
            Step::Run(v) => v,
            Step::Reply(r) => panic!("no run: {r}"),
            Step::Nothing => panic!("nothing"),
        }
    }

    #[test]
    fn initialize_agrees_on_a_version_it_knows() {
        let r = reply(request(
            "initialize",
            json!({"protocolVersion": "2025-06-18"}),
        ));
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r["result"]["serverInfo"]["name"], "devdeck");
        let r = reply(request(
            "initialize",
            json!({"protocolVersion": "1999-01-01"}),
        ));
        assert_eq!(r["result"]["protocolVersion"], VERSIONS[0]);
    }

    #[test]
    fn notifications_get_no_reply() {
        let n = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        assert!(matches!(step(&n), Step::Nothing));
    }

    #[test]
    fn unknown_methods_and_tools_are_errors() {
        assert_eq!(reply(request("nope", json!({})))["error"]["code"], -32601);
        let r = reply(request("tools/call", json!({"name": "nope"})));
        assert_eq!(r["error"]["code"], -32602);
    }

    #[test]
    fn every_tool_has_a_schema_and_only_stopping_is_destructive() {
        let list = reply(request("tools/list", json!({})));
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.len() >= 12);
        for t in tools {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
            let destructive = t["annotations"]["destructiveHint"] == true;
            let name = t["name"].as_str().unwrap();
            assert_eq!(destructive, name.starts_with("stop_"), "{name}");
        }
    }

    #[test]
    fn tools_become_the_matching_cli_commands() {
        assert_eq!(
            argv_for("list_stacks", json!({"all": true})),
            ["ls", "--json", "--all"]
        );
        assert_eq!(
            argv_for(
                "read_logs",
                json!({"stack": "shop", "processes": ["api"], "grep": "panic", "tail": 50, "stream": "stderr"})
            ),
            [
                "logs", "--json", "--stack", "shop", "--tail", "50", "--grep", "panic", "--stderr",
                "api"
            ]
        );
        assert_eq!(
            argv_for("restart_processes", json!({"processes": ["api", "worker"]})),
            ["restart", "api", "worker"]
        );
        assert_eq!(
            argv_for("stop_processes", json!({"all": true, "stack": "shop"})),
            ["stop", "--stack", "shop", "--all"]
        );
        assert_eq!(
            argv_for("wait_until_ready", json!({"timeout_secs": 30})),
            ["wait", "--json", "--timeout", "30"]
        );
        assert_eq!(
            argv_for("run_task", json!({"task": "app:build"})),
            ["run", "app:build"]
        );
        assert_eq!(
            argv_for("start_stack", json!({"stack": "shop", "wait": true})),
            ["up", "--stack", "shop", "--wait"]
        );
    }

    #[test]
    fn bad_arguments_come_back_as_tool_errors() {
        for (tool, a) in [
            ("restart_processes", json!({})),
            ("run_task", json!({})),
            ("read_logs", json!({"tail": "lots"})),
            ("read_logs", json!({"stream": "both"})),
        ] {
            let r = reply(request("tools/call", json!({"name": tool, "arguments": a})));
            assert_eq!(r["result"]["isError"], true, "{tool} {a}: {r}");
        }
    }
}
