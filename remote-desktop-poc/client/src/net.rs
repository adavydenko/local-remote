//! QUIC session: control stream (input out; cursor/stats in) and video
//! datagrams -> reassembly -> decode thread.

use std::{
    net::SocketAddr,
    sync::{Arc, atomic::Ordering, mpsc as std_mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use proto::{
    frag::{self, Reassembler},
    msg::{self, ClientMsg, HostMsg},
    now_us, tls,
};
use tokio::sync::mpsc;
use winit::event_loop::EventLoopProxy;

use crate::{Shared, UserEvent};

pub struct NetArgs {
    pub addr: SocketAddr,
    pub pin: Option<String>,
    pub state_dir: std::path::PathBuf,
    pub cc: tls::Congestion,
}

pub async fn run(
    a: NetArgs,
    shared: Arc<Shared>,
    proxy: EventLoopProxy<UserEvent>,
    out_tx: mpsc::UnboundedSender<ClientMsg>,
    mut out_rx: mpsc::UnboundedReceiver<ClientMsg>,
    frames_tx: std_mpsc::Sender<frag::Frame>,
) -> Result<()> {
    let id = tls::Identity::load_or_create(&a.state_dir, "rdpoc-client")?;
    let hosts = tls::PinStore::open(a.state_dir.join("known_hosts"))?;
    let cfg = tls::client_config(&id, hosts, a.pin.is_some(), a.cc)?;
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    endpoint.set_default_client_config(cfg);
    eprintln!("client fingerprint: {}", id.fingerprint());
    let conn = endpoint.connect(a.addr, "rdpoc-host")?.await.context("QUIC/TLS handshake")?;
    *shared.conn.lock().unwrap() = Some(conn.clone());
    let (mut send, mut recv) = conn.open_bi().await?;
    msg::write(&mut send, &ClientMsg::Hello { name: "rdpoc-client".into(), pin: a.pin.clone() }).await?;
    match msg::read::<HostMsg>(&mut recv).await? {
        Some(HostMsg::Welcome { width, height, host_name }) => {
            eprintln!("connected to {host_name}: {width}x{height}");
            let _ = proxy.send_event(UserEvent::Welcome { width, height });
        }
        Some(HostMsg::Rejected { reason }) => bail!("host rejected us: {reason}"),
        other => bail!("unexpected first message: {other:?}"),
    }

    tokio::spawn(async move {
        while let Some(m) = out_rx.recv().await {
            if msg::write(&mut send, &m).await.is_err() {
                break;
            }
        }
    });
    {
        let (shared, proxy) = (shared.clone(), proxy.clone());
        tokio::spawn(async move {
            while let Ok(Some(m)) = msg::read::<HostMsg>(&mut recv).await {
                match m {
                    HostMsg::CursorShape { width, height, hot_x, hot_y, argb, .. } => {
                        *shared.cursor_shape.lock().unwrap() = Some(crate::CursorShape { width, height, hot_x, hot_y, argb });
                    }
                    HostMsg::CursorPos { x, y } => *shared.host_cursor.lock().unwrap() = (x, y),
                    HostMsg::Stats(s) => shared.host_stats.lock().unwrap().push(s),
                    HostMsg::Welcome { .. } | HostMsg::Rejected { .. } => {}
                }
                let _ = proxy.send_event(UserEvent::Redraw);
            }
        });
    }

    let mut reasm = Reassembler::new(100_000);
    let mut events = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut last_kf_request: Option<Instant> = None;
    loop {
        tokio::select! {
            d = conn.read_datagram() => {
                let d = match d {
                    Ok(d) => d,
                    Err(e) => { eprintln!("connection closed: {e}"); break; }
                };
                reasm.push(&d, now_us(), &mut events);
            }
            _ = tick.tick() => reasm.tick(now_us(), &mut events),
        }
        for ev in events.drain(..) {
            match ev {
                frag::Event::Frame(f) => {
                    let _ = frames_tx.send(f);
                }
                frag::Event::NeedKeyframe => {
                    // One request per ~RTT is enough; more just burns bandwidth on IDRs.
                    let min_gap = conn.rtt().max(Duration::from_millis(50));
                    if last_kf_request.is_none_or(|t| t.elapsed() > min_gap) {
                        last_kf_request = Some(Instant::now());
                        shared.keyframe_requests.fetch_add(1, Ordering::Relaxed);
                        let _ = out_tx.send(ClientMsg::RequestKeyframe);
                    }
                }
            }
        }
        *shared.reasm_stats.lock().unwrap() = reasm.stats;
        shared.rtt_us.store(conn.rtt().as_micros() as u64, Ordering::Relaxed);
    }
    let _ = proxy.send_event(UserEvent::Quit);
    Ok(())
}
