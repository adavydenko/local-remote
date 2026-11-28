//! Userspace stand-in for `tc netem` + `tbf` (this VM's kernel has no qdisc
//! modules). A UDP proxy that, per direction, applies: random loss, a rate cap
//! with a bounded drop-tail queue (like a bottleneck router), then fixed delay.
//!
//!   client -> 127.0.0.1:<listen> -> [impair] -> <upstream> (host)
//!
//! Same model and defaults as remote-desktop-poc/tools/netem; the baseline
//! puts it in front of the host's WireGuard port, so the whole tunnel is impaired.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use clap::Parser;
use tokio::{net::UdpSocket, sync::mpsc, time::Instant};

#[derive(Parser, Clone, Copy)]
struct Args {
    #[arg(long, default_value = "127.0.0.1:5433")]
    listen: SocketAddr,
    #[arg(long, default_value = "127.0.0.1:4433")]
    upstream: SocketAddr,
    /// One-way delay per direction (RTT = 2x).
    #[arg(long, default_value_t = 15.0)]
    delay_ms: f64,
    /// Random loss per direction, percent.
    #[arg(long, default_value_t = 1.0)]
    loss_pct: f64,
    /// Bottleneck rate per direction, Mbit/s (0 = unlimited).
    #[arg(long, default_value_t = 10.0)]
    rate_mbit: f64,
    /// Max queueing delay at the bottleneck before tail drop (tbf "latency").
    #[arg(long, default_value_t = 50.0)]
    queue_ms: f64,
}

/// Bottleneck link model for one direction.
struct Link {
    args: Args,
    next_free: Instant,
    rng: rand::rngs::SmallRng,
    pub sent: u64,
    pub dropped_loss: u64,
    pub dropped_queue: u64,
}

impl Link {
    /// Returns the delivery time, or `None` if the packet is dropped.
    fn admit(&mut self, len: usize, now: Instant) -> Option<Instant> {
        if rand::RngExt::random_bool(&mut self.rng, self.args.loss_pct / 100.0) {
            self.dropped_loss += 1;
            return None;
        }
        let start = self.next_free.max(now);
        if self.args.rate_mbit > 0.0 {
            if (start - now).as_secs_f64() * 1000.0 > self.args.queue_ms {
                self.dropped_queue += 1;
                return None;
            }
            self.next_free = start + Duration::from_secs_f64(len as f64 * 8.0 / (self.args.rate_mbit * 1e6));
        } else {
            self.next_free = start;
        }
        self.sent += 1;
        Some(self.next_free + Duration::from_secs_f64(self.args.delay_ms / 1000.0))
    }
}

async fn pump(
    from: Arc<UdpSocket>,
    to: Arc<UdpSocket>,
    dest: Arc<Mutex<Option<SocketAddr>>>,
    learn_peer: bool,
    args: Args,
    name: &'static str,
) -> Result<()> {
    let link = Arc::new(Mutex::new(Link {
        args,
        next_free: Instant::now(),
        rng: rand::SeedableRng::seed_from_u64(name.len() as u64),
        sent: 0,
        dropped_loss: 0,
        dropped_queue: 0,
    }));
    // Delivery times are monotonic per direction, so a FIFO delay line is exact.
    let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    {
        let (to, dest) = (to.clone(), dest.clone());
        tokio::spawn(async move {
            while let Some((at, pkt)) = rx.recv().await {
                tokio::time::sleep_until(at).await;
                let target = if learn_peer { Some(args.upstream) } else { *dest.lock().unwrap() };
                if let Some(t) = target {
                    let _ = to.send_to(&pkt, t).await;
                }
            }
        });
    }
    {
        let link = link.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let l = link.lock().unwrap();
                eprintln!("[{name}] sent {} lost {} queue-dropped {}", l.sent, l.dropped_loss, l.dropped_queue);
            }
        });
    }
    let mut buf = vec![0u8; 65536];
    loop {
        let (n, src) = from.recv_from(&mut buf).await?;
        if learn_peer {
            *dest.lock().unwrap() = Some(src);
        }
        let now = Instant::now();
        let deliver = link.lock().unwrap().admit(n, now);
        if let Some(at) = deliver {
            let _ = tx.send((at, buf[..n].to_vec()));
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let front = Arc::new(UdpSocket::bind(args.listen).await?);
    let back_bind = if args.upstream.ip().is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" };
    let back = Arc::new(UdpSocket::bind(back_bind).await?);
    let client = Arc::new(Mutex::new(None));
    eprintln!(
        "netem: {} -> {} | delay {} ms each way, loss {}%, rate {} Mbit/s, queue {} ms",
        args.listen, args.upstream, args.delay_ms, args.loss_pct, args.rate_mbit, args.queue_ms
    );
    let up = tokio::spawn(pump(front.clone(), back.clone(), client.clone(), true, args, "client->host"));
    let down = tokio::spawn(pump(back, front, client, false, args, "host->client"));
    tokio::select! { r = up => r??, r = down => r?? }
    Ok(())
}
