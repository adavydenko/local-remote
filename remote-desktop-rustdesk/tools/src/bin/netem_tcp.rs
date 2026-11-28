//! Userspace TCP stand-in for `tc netem` + `tbf`. This kernel has neither
//! `sch_netem` nor `NFQUEUE`, so UDP-only netem cannot cover RustDesk's TCP
//! media path (direct peer TCP and hbbr relay on 21117).
//!
//!   client -> <listen> -> [delay + rate + optional chunk-drop] -> <upstream>
//!
//! With `--use-original-dst`, upstream comes from SO_ORIGINAL_DST (iptables
//! REDIRECT). That is required for wan-direct: RustDesk only opens its listen
//! port during a session, so the port is not known before connect.
//!
//! Loss is applied to proxy write chunks (not IP packets). TCP recovers via
//! retransmit; documented as harsher than UDP+FEC in the README.

use std::{
    net::{SocketAddr, SocketAddrV4},
    os::fd::AsRawFd,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use clap::Parser;
use rand::SeedableRng;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, Mutex},
    time::Instant,
};

#[derive(Parser, Clone, Copy)]
struct Args {
    #[arg(long, default_value = "0.0.0.0:21117")]
    listen: SocketAddr,
    /// Fixed upstream (ignored when --use-original-dst is set).
    #[arg(long, default_value = "127.0.0.1:21117")]
    upstream: SocketAddr,
    /// Take upstream from SO_ORIGINAL_DST (iptables REDIRECT / TPROXY).
    #[arg(long, default_value_t = false)]
    use_original_dst: bool,
    /// SO_MARK on the upstream socket so iptables can exempt the proxy's dial
    /// from REDIRECT (avoids a redirect loop when the proxy runs in the client ns).
    #[arg(long, default_value_t = 0)]
    so_mark: u32,
    #[arg(long, default_value_t = 15.0)]
    delay_ms: f64,
    #[arg(long, default_value_t = 1.0)]
    loss_pct: f64,
    #[arg(long, default_value_t = 10.0)]
    rate_mbit: f64,
    #[arg(long, default_value_t = 50.0)]
    queue_ms: f64,
}

struct Link {
    args: Args,
    next_free: Instant,
    rng: rand::rngs::SmallRng,
    sent: u64,
    dropped_loss: u64,
    dropped_queue: u64,
}

impl Link {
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
            self.next_free =
                start + Duration::from_secs_f64(len as f64 * 8.0 / (self.args.rate_mbit * 1e6));
        } else {
            self.next_free = start;
        }
        self.sent += 1;
        Some(self.next_free + Duration::from_secs_f64(self.args.delay_ms / 1000.0))
    }
}

async fn pump_half(
    mut reader: tokio::net::tcp::OwnedReadHalf,
    mut writer: tokio::net::tcp::OwnedWriteHalf,
    args: Args,
    name: &'static str,
) -> Result<()> {
    let link = Arc::new(Mutex::new(Link {
        args,
        next_free: Instant::now(),
        rng: SeedableRng::seed_from_u64(name.len() as u64),
        sent: 0,
        dropped_loss: 0,
        dropped_queue: 0,
    }));
    let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    let writer_task = tokio::spawn(async move {
        while let Some((at, chunk)) = rx.recv().await {
            tokio::time::sleep_until(at).await;
            if writer.write_all(&chunk).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });
    {
        let link = link.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let l = link.lock().await;
                eprintln!(
                    "[{name}] sent {} lost {} queue-dropped {}",
                    l.sent, l.dropped_loss, l.dropped_queue
                );
            }
        });
    }
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let now = Instant::now();
        let deliver = link.lock().await.admit(n, now);
        if let Some(at) = deliver {
            if tx.send((at, buf[..n].to_vec())).is_err() {
                break;
            }
        }
    }
    drop(tx);
    let _ = writer_task.await;
    Ok(())
}

fn original_dst(stream: &TcpStream) -> Result<SocketAddr> {
    // SO_ORIGINAL_DST = 80 on Linux (include/uapi/linux/netfilter_ipv4.h).
    const SO_ORIGINAL_DST: i32 = 80;
    let fd = stream.as_raw_fd();
    let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of_val(&addr) as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_IP,
            SO_ORIGINAL_DST,
            (&raw mut addr).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        bail!("SO_ORIGINAL_DST: {}", std::io::Error::last_os_error());
    }
    let ip = std::net::Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
    let port = u16::from_be(addr.sin_port);
    Ok(SocketAddr::V4(SocketAddrV4::new(ip, port)))
}

async fn handle(client: TcpStream, args: Args) -> Result<()> {
    client.set_nodelay(true)?;
    let upstream_addr = if args.use_original_dst {
        original_dst(&client).context("original dst")?
    } else {
        args.upstream
    };
    let upstream = if args.so_mark != 0 {
        // Mark MUST be set before connect so the SYN itself is exempt from REDIRECT.
        let std = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        let fd = std.as_raw_fd();
        let mark = args.so_mark as libc::c_int;
        let rc = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_MARK,
                (&raw const mark).cast(),
                std::mem::size_of_val(&mark) as libc::socklen_t,
            )
        };
        if rc != 0 {
            bail!("SO_MARK: {}", std::io::Error::last_os_error());
        }
        let sock_addr = socket2::SockAddr::from(upstream_addr);
        std.connect(&sock_addr)?;
        std.set_nonblocking(true)?;
        TcpStream::from_std(std::net::TcpStream::from(std))?
    } else {
        TcpStream::connect(upstream_addr).await?
    };
    upstream.set_nodelay(true)?;
    let (cr, cw) = client.into_split();
    let (ur, uw) = upstream.into_split();
    let up = tokio::spawn(pump_half(cr, uw, args, "c->u"));
    let down = tokio::spawn(pump_half(ur, cw, args, "u->c"));
    let _ = tokio::join!(up, down);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let listener = TcpListener::bind(args.listen).await?;
    eprintln!(
        "netem_tcp: {} -> {} | original_dst={} | delay {} ms each way, chunk-loss {}%, rate {} Mbit/s, queue {} ms",
        args.listen,
        if args.use_original_dst {
            "SO_ORIGINAL_DST".into()
        } else {
            args.upstream.to_string()
        },
        args.use_original_dst,
        args.delay_ms,
        args.loss_pct,
        args.rate_mbit,
        args.queue_ms
    );
    loop {
        let (sock, peer) = listener.accept().await?;
        eprintln!("netem_tcp: accept {peer}");
        tokio::spawn(async move {
            if let Err(e) = handle(sock, args).await {
                eprintln!("netem_tcp session: {e:#}");
            }
        });
    }
}
