mod display;
mod logger;

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, LineWriter, Write};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant, SystemTime};

use console::Term;
use indexmap::IndexMap;
use vrchat_osc::{
    VRChatOsc,
    models::{AccessMode, OscNode, OscRootNode},
    rosc::{OscMessage, OscPacket, decoder},
};

type AppResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Pending = BTreeMap<SystemTime, Vec<OscMessage>>;
const REFRESH: Duration = Duration::from_millis(100);
const VRCHAT_OUTPUT_PORT: u16 = 9001;

enum Event {
    Packet(SystemTime, OscPacket),
    DirectError(io::Error),
    Stop,
}

fn submit(events: &SyncSender<Event>, event: Event) -> bool {
    match events.try_send(event) {
        Ok(()) => true,
        Err(TrySendError::Full(event)) => {
            tokio::task::block_in_place(|| events.send(event)).is_ok()
        }
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn address_space() -> OscRootNode {
    // VRChat looks for these nodes to decide which outgoing streams to send.
    // Other senders can use any OSC address on the same UDP port.
    OscRootNode::new()
        .with_avatar()
        .with_tracking()
        .with_dolly()
        .with_usercamera()
        .add_node(OscNode {
            full_path: "/tracking/vrsystem".into(),
            ..Default::default()
        })
        .add_node(OscNode {
            full_path: "/avatar/parameters/*".into(),
            access: AccessMode::ReadWrite,
            ..Default::default()
        })
}

fn receive(
    packet: OscPacket,
    due: SystemTime,
    received: SystemTime,
    log: &mut impl Write,
    pending: &mut Pending,
) -> io::Result<()> {
    match packet {
        OscPacket::Message(message) => {
            logger::record(&message, received, due, log)?;
            pending.entry(due).or_default().push(message);
        }
        OscPacket::Bundle(bundle) => {
            // An immediate nested bundle inherits its enclosing bundle's deadline.
            let due = SystemTime::from(logger::timestamp(bundle.timetag)).max(due);
            for packet in bundle.content {
                receive(packet, due, received, log, pending)?;
            }
        }
    }
    Ok(())
}

fn preferred_interface() -> Option<IpAddr> {
    // Look up the default IPv4 route without sending a packet. Windows may
    // route the mDNS group itself to loopback, where VRChat isn't browsing.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback())
}

async fn read_direct(socket: tokio::net::UdpSocket, events: SyncSender<Event>) {
    let mut bytes = vec![0; 65_535];
    loop {
        match socket.recv(&mut bytes).await {
            Ok(length) => {
                if let Ok((_, packet)) = decoder::decode_udp(&bytes[..length])
                    && !submit(&events, Event::Packet(SystemTime::now(), packet))
                {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                submit(&events, Event::DirectError(err));
                break;
            }
        }
    }
}

async fn register_service(events: SyncSender<Event>) -> AppResult<VRChatOsc> {
    let service = match VRChatOsc::new(preferred_interface()).await {
        Err(vrchat_osc::Error::NoValidInterface) => {
            VRChatOsc::new(Some(Ipv4Addr::LOCALHOST.into())).await
        }
        result => result,
    }?;
    service
        .register("OSC LOGGER", address_space(), move |packet| {
            submit(&events, Event::Packet(SystemTime::now(), packet));
        })
        .await?;
    println!(
        "OSCQuery discovery: osc-logger ({})",
        service.get_osc_ip().await
    );
    Ok(service)
}

fn run() -> AppResult<()> {
    let log = LineWriter::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open("osc_logger.log")?,
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let (sender, events) = mpsc::sync_channel(256);
    let stop = sender.clone();
    ctrlc::set_handler(move || {
        let _ = stop.send(Event::Stop);
    })?;
    // The crate reports the assigned UDP and HTTP ports in its registration messages.
    env_logger::Builder::new()
        .parse_filters("vrchat_osc=warn,vrchat_osc::mdns=info")
        .format(|buf, record| writeln!(buf, "{}", record.args()))
        .init();
    display::banner()?;
    let direct = match runtime.block_on(tokio::net::UdpSocket::bind((
        Ipv4Addr::LOCALHOST,
        VRCHAT_OUTPUT_PORT,
    ))) {
        Ok(socket) => {
            println!("Listening for VRChat OSC on 127.0.0.1:{VRCHAT_OUTPUT_PORT}");
            Some(runtime.spawn(read_direct(socket, sender.clone())))
        }
        Err(err) => {
            eprintln!("Cannot listen on 127.0.0.1:{VRCHAT_OUTPUT_PORT}: {err}. Trying OSCQuery.");
            None
        }
    };
    let service = match runtime.block_on(register_service(sender)) {
        Ok(service) => Some(service),
        Err(err) if direct.is_some() => {
            eprintln!("OSCQuery unavailable: {err}. Receiving on UDP {VRCHAT_OUTPUT_PORT}.");
            None
        }
        Err(err) => return Err(err),
    };
    let result = listen(events, log, service.is_some());
    if let Some(task) = direct {
        task.abort();
    }
    if let Some(service) = service {
        runtime.block_on(service.shutdown());
    }
    Ok(result?)
}

fn listen(events: Receiver<Event>, mut log: impl Write, has_oscquery: bool) -> io::Result<()> {
    let term = Term::buffered_stdout();
    let mut table = display::Table::default();
    let mut latest = IndexMap::new();
    let mut pending = Pending::new();
    let mut last_frame = Instant::now();
    let mut last_size = term.size();
    let mut dirty = false;
    loop {
        let event = events.recv_timeout(REFRESH);
        let stopping = match event {
            Ok(Event::Packet(now, packet)) => {
                receive(packet, now, now, &mut log, &mut pending)?;
                false
            }
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => true,
            Ok(Event::DirectError(err)) => {
                if !has_oscquery {
                    return Err(err);
                }
                eprintln!("OSC UDP {VRCHAT_OUTPUT_PORT}: {err}. Continuing with OSCQuery.");
                false
            }
            Err(RecvTimeoutError::Timeout) => false,
        };
        let now = SystemTime::now();
        while pending
            .first_key_value()
            .is_some_and(|(due, _)| *due <= now)
        {
            let (_, messages) = pending.pop_first().unwrap();
            for message in messages {
                logger::update_latest(message, &mut latest);
                dirty = true;
            }
        }
        if stopping {
            break;
        }
        if last_frame.elapsed() >= REFRESH {
            let size = term.size();
            if term.is_term() && (dirty || last_size != size) {
                table.draw(&term, &latest, false)?;
                dirty = false;
            }
            last_size = size;
            last_frame = Instant::now();
        }
    }
    table.draw(&term, &latest, true)?;
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("OSC Logger: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrchat_osc::rosc::{OscBundle, OscTime};

    #[test]
    fn receives_udp_without_an_oscquery_client() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let socket = runtime
            .block_on(tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)))
            .unwrap();
        let addr = socket.local_addr().unwrap();
        let (sender, events) = mpsc::sync_channel(1);
        let reader = runtime.spawn(read_direct(socket, sender));
        let packet = OscPacket::Message(OscMessage {
            addr: "/avatar/change".into(),
            args: vec![],
        });
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .send_to(&vrchat_osc::rosc::encoder::encode(&packet).unwrap(), addr)
            .unwrap();
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(3)), Ok(Event::Packet(_, received)) if received == packet)
        );
        reader.abort();
    }

    #[test]
    fn logs_nested_messages_at_receipt_even_if_their_display_is_scheduled() {
        let received = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let due = received + Duration::from_secs(60);
        let message = OscMessage {
            addr: "/custom/trigger".into(),
            args: vec![],
        };
        let immediate = OscBundle {
            timetag: (0, 1).into(),
            content: vec![OscPacket::Message(message.clone())],
        };
        let future = OscBundle {
            timetag: OscTime::try_from(due).unwrap(),
            content: vec![OscPacket::Bundle(immediate)],
        };
        let mut pending = Pending::new();
        let mut log = Vec::new();
        receive(
            OscPacket::Bundle(future),
            received,
            received,
            &mut log,
            &mut pending,
        )
        .unwrap();
        assert!(
            String::from_utf8(log)
                .unwrap()
                .contains("/custom/trigger () [scheduled ")
        );
        assert_eq!(pending.pop_first(), Some((due, vec![message])));
    }
}
