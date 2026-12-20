//! Made-up stacks and logs for `devdeck snapshot --demo`, so screenshots for docs never
//! show anyone's real projects.

use std::path::PathBuf;

use crate::discovery::Stack;
use crate::protocol::{LogStream, Phase, PortBinding, ProcessInfo};

fn proc(name: &str, phase: Phase, restarts: usize, ports: &[(&str, u16)]) -> ProcessInfo {
    ProcessInfo {
        name: name.into(),
        phase,
        restart_count: restarts,
        ports: ports
            .iter()
            .map(|(n, p)| PortBinding {
                name: (*n).into(),
                port: *p,
            })
            .collect(),
    }
}

fn stack(worktree: &str, sub: &str, branch: &str, processes: Vec<ProcessInfo>) -> Stack {
    let wt = PathBuf::from(format!("/home/dev/src/{worktree}"));
    let root = if sub.is_empty() {
        wt.clone()
    } else {
        wt.join(sub)
    };
    Stack {
        runtime: Some(PathBuf::from(format!("/tmp/devenv-demo-{worktree}"))),
        root,
        pid: Some(1),
        worktree: Some(wt),
        branch: Some(branch.into()),
        pinned: false,
        live: true,
        unresponsive: false,
        orphan: false,
        dormant: false,
        profile: None,
        tag: None,
        processes,
        error: None,
        binding: None,
        owner: None,
    }
}

pub fn stacks() -> Vec<Stack> {
    use Phase::*;
    let mut common = stack(
        "shared",
        "services",
        "main",
        vec![
            proc("postgres", Ready, 0, &[("main", 5432)]),
            proc("redis", Ready, 0, &[("main", 6379)]),
            proc(
                "otel-collector",
                Ready,
                0,
                &[("http", 4318), ("grpc", 4317)],
            ),
        ],
    );
    common.pinned = true;
    let mut docs = stack("docs", "", "main", vec![proc("site", Stopped, 0, &[])]);
    docs.live = false;
    vec![
        common,
        stack(
            "shop",
            "api",
            "main",
            vec![
                proc("api", Ready, 0, &[("http", 8000)]),
                proc("worker", Ready, 0, &[]),
                proc("web", Ready, 0, &[("http", 3000)]),
            ],
        ),
        stack(
            "shop-checkout",
            "api",
            "feat/one-page-checkout",
            vec![
                proc("api", Ready, 1, &[("http", 8010)]),
                proc("worker", GaveUp, 5, &[]),
                proc("web", Ready, 0, &[("http", 3010)]),
            ],
        ),
        stack(
            "shop-search",
            "api",
            "fix/search-ranking",
            vec![
                proc("api", Ready, 0, &[("http", 8020)]),
                proc("worker", Ready, 0, &[]),
                proc("web", Ready, 0, &[("http", 3020)]),
            ],
        ),
        stack(
            "billing",
            "",
            "main",
            vec![
                proc("server", Ready, 0, &[("http", 9000)]),
                proc("stripe-mock", Ready, 0, &[("http", 12111)]),
            ],
        ),
        docs,
    ]
}

/// Log lines per (worktree name, process): what a busy morning looks like.
pub fn logs() -> Vec<(&'static str, &'static str, LogStream, &'static str)> {
    use LogStream::*;
    vec![
        (
            "shop",
            "api",
            Stdout,
            "INFO  starting server on 0.0.0.0:8000",
        ),
        (
            "shop",
            "worker",
            Stdout,
            "INFO  connected to redis://localhost:6379",
        ),
        (
            "shop",
            "web",
            Stdout,
            "  ▲ Next.js 15.2  -  Local: http://localhost:3000",
        ),
        (
            "shop",
            "api",
            Stdout,
            "INFO  migrations up to date (42 applied)",
        ),
        ("shop", "web", Stdout, " ✓ Ready in 1.8s"),
        (
            "shop",
            "worker",
            Stdout,
            "INFO  listening on queues: emails, exports",
        ),
        ("shop", "api", Stdout, "INFO  GET /health 200 2ms"),
        ("shop", "web", Stdout, " GET / 200 in 64ms"),
        (
            "shop",
            "api",
            Stdout,
            "INFO  GET /api/products?page=1 200 18ms",
        ),
        ("shop", "api", Stdout, "INFO  GET /api/cart 200 7ms"),
        (
            "shop",
            "worker",
            Stdout,
            "INFO  job emails.send_receipt#8812 done in 310ms",
        ),
        (
            "shop",
            "web",
            Stdout,
            " GET /products/espresso-grinder 200 in 41ms",
        ),
        ("shop", "api", Stdout, "INFO  POST /api/cart/items 201 12ms"),
        (
            "shop",
            "api",
            Stderr,
            "WARN  slow query 842ms: SELECT * FROM inventory WHERE sku = $1",
        ),
        ("shop", "web", Stdout, " GET /cart 200 in 37ms"),
        (
            "shop",
            "api",
            Stdout,
            "INFO  POST /api/checkout/session 200 96ms",
        ),
        (
            "shop",
            "worker",
            Stdout,
            "INFO  job exports.daily_orders#311 done in 2.4s",
        ),
        ("shop", "api", Stdout, "INFO  GET /api/orders/1042 200 9ms"),
        ("shop", "web", Stdout, " GET /orders/1042 200 in 52ms"),
        ("shop", "api", Stdout, "INFO  GET /health 200 1ms"),
        (
            "shop-checkout",
            "worker",
            Stdout,
            "INFO  connected to redis://localhost:6379",
        ),
        (
            "shop-checkout",
            "worker",
            Stdout,
            "INFO  listening on queues: emails, exports, payments",
        ),
        (
            "shop-checkout",
            "worker",
            Stdout,
            "INFO  job payments.confirm#77 started",
        ),
        (
            "shop-checkout",
            "worker",
            Stderr,
            "Traceback (most recent call last):",
        ),
        (
            "shop-checkout",
            "worker",
            Stderr,
            "  File \"worker/handlers/checkout.py\", line 88, in confirm",
        ),
        (
            "shop-checkout",
            "worker",
            Stderr,
            "    intent = event[\"payment_intent\"]",
        ),
        (
            "shop-checkout",
            "worker",
            Stderr,
            "KeyError: 'payment_intent'",
        ),
        (
            "shop-checkout",
            "worker",
            Stderr,
            "ERROR worker exited with status 1; giving up after 5 restarts",
        ),
        (
            "shop-checkout",
            "api",
            Stdout,
            "INFO  starting server on 0.0.0.0:8010",
        ),
        (
            "shop-checkout",
            "web",
            Stdout,
            "  ▲ Next.js 15.2  -  compiling /checkout ...",
        ),
    ]
}
