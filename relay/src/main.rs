//! fanoos-relay — command line entry.
//!
//! fanoos-relay [--listen 0.0.0.0:8443] [--data /var/lib/fanoos-relay] [--plain] [--trust-proxy]
//! fanoos-relay --fingerprint [--data DIR]   (prints the TLS certificate fingerprint)

use std::path::PathBuf;
use std::time::Duration;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let has = |name: &str| args.iter().any(|a| a == name);

    if has("--help") || has("-h") {
        println!("fanoos-relay [--listen ADDR] [--data DIR] [--plain] [--trust-proxy] [--max-per-ip N]\nfanoos-relay --fingerprint [--data DIR]");
        return;
    }
    let listen = get("--listen").unwrap_or_else(|| "0.0.0.0:8443".into());
    let data = PathBuf::from(get("--data").unwrap_or_else(|| "/var/lib/fanoos-relay".into()));

    let tls = if has("--plain") {
        None
    } else {
        match fanoos_relay::load_or_create_tls(&data) {
            Ok((cfg, fp)) => {
                if has("--fingerprint") {
                    println!("{fp}");
                    return;
                }
                log::info!("certificate fingerprint: {fp}");
                Some(cfg)
            }
            Err(e) => {
                eprintln!("cannot load TLS certificate in {}: {e}", data.display());
                std::process::exit(1);
            }
        }
    };

    let mut limits = fanoos_relay::Limits::default();
    if let Some(n) = get("--max-per-ip").and_then(|v| v.parse().ok()) {
        limits.max_per_ip = n;
    }
    let cfg = fanoos_relay::Config {
        listen: listen.parse().unwrap_or_else(|_| {
            eprintln!("bad --listen address: {listen}");
            std::process::exit(2);
        }),
        tls,
        trust_proxy_headers: has("--trust-proxy"),
        limits,
    };

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    rt.block_on(async move {
        let relay = match fanoos_relay::start(cfg).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("cannot listen on {listen}: {e}");
                std::process::exit(1);
            }
        };
        log::info!("fanoos-relay listening on {}", relay.addr);
        let mut stats = tokio::time::interval(Duration::from_secs(600));
        loop {
            tokio::select! {
                _ = stats.tick() => log::info!("waiting rooms: {}, active tunnels: {}", relay.waiting_rooms(), relay.active_tunnels()),
                _ = tokio::signal::ctrl_c() => break,
            }
        }
    });
}
