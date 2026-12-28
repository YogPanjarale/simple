//! What a simulated station finds around it: an access point, and behind it a router that hands
//! out an address, answers pings, resolves every name to itself and runs a web server (TCP port
//! 80) and echo services (UDP and TCP port 7). Nothing of this leaves the simulator.

/// The access point that the program can reach.
#[derive(Clone, Debug)]
pub struct AccessPoint {
    /// Without one every scan stays empty.
    pub present: bool,
    /// `None`: whatever network the program looks for.
    pub ssid: Option<String>,
    /// `None`: every password is right.
    pub password: Option<String>,
    pub channel: u8,
    /// Strength in dBm with which the station hears it.
    pub rssi: i8,
}

impl Default for AccessPoint {
    fn default() -> AccessPoint {
        AccessPoint {
            present: true,
            ssid: None,
            password: None,
            channel: 6,
            rssi: -48,
        }
    }
}

const ROUTER: [u8; 4] = [192, 168, 1, 1];
const STATION: [u8; 4] = [192, 168, 1, 100];
/// Bit 1 of the first byte marks an address that no manufacturer has given out.
pub const ROUTER_MAC: [u8; 6] = [0x02, 0x00, 0x5e, 0x10, 0x00, 0x01];

const ETHERNET_HEADER: usize = 14;
const ARP: u16 = 0x0806;
const IPV4: u16 = 0x0800;
const ICMP: u8 = 1;
const TCP: u8 = 6;
const UDP: u8 = 17;
const ECHO_PORT: u16 = 7;
const DNS_PORT: u16 = 53;
const DHCP_PORT: u16 = 67;
const WEB_PORT: u16 = 80;

/// The flags of TCP (RFC 9293, section 3.1).
const FIN: u8 = 1;
const SYN: u8 = 2;
const RST: u8 = 4;
const PSH: u8 = 8;
const ACK: u8 = 16;

struct Connection {
    peer: u16,
    port: u16,
    /// Number of the next byte expected from the station, and of the next one to send.
    expected: u32,
    next: u32,
    request: Vec<u8>,
    closed: bool,
}

/// Where an IP packet comes from and where its answer goes.
#[derive(Clone, Copy)]
struct Route {
    mac: [u8; 6],
    station: [u8; 4],
    /// The address that the station has asked.
    asked: [u8; 4],
}

/// The numbers in the head of a TCP segment to send.
struct Segment {
    port: u16,
    peer: u16,
    sequence: u32,
    acknowledged: u32,
    flags: u8,
}

#[derive(Default)]
pub struct Router {
    connections: Vec<Connection>,
    /// Number of the last packet sent.
    packet: u16,
    /// First lines of the web requests answered.
    pub requests: Vec<String>,
}

fn half(bytes: &[u8], at: usize) -> u16 {
    bytes
        .get(at..at + 2)
        .map_or(0, |pair| u16::from_be_bytes([pair[0], pair[1]]))
}

fn word(bytes: &[u8], at: usize) -> u32 {
    (half(bytes, at) as u32) << 16 | half(bytes, at + 2) as u32
}

/// The checksum of the internet protocols (RFC 1071) over several pieces, of which all but the
/// last have an even length.
fn checksum(pieces: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    for pair in pieces.iter().flat_map(|piece| piece.chunks(2)) {
        sum += (pair[0] as u32) << 8 | *pair.get(1).unwrap_or(&0) as u32;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn ethernet(to: [u8; 6], kind: u16, body: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(ETHERNET_HEADER + body.len());
    frame.extend(to);
    frame.extend(ROUTER_MAC);
    frame.extend(kind.to_be_bytes());
    frame.extend(body);
    frame
}

impl Router {
    /// Takes an Ethernet frame from the station and returns the answers.
    pub fn handle(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let Some(body) = frame.get(ETHERNET_HEADER..) else {
            return Vec::new();
        };
        let mac = std::array::from_fn(|index| frame[6 + index]);
        match half(frame, 12) {
            ARP => address_answer(mac, body).into_iter().collect(),
            IPV4 => self.packet(mac, body),
            _ => Vec::new(),
        }
    }

    fn packet(&mut self, mac: [u8; 6], packet: &[u8]) -> Vec<Vec<u8>> {
        if packet.len() < 20 {
            return Vec::new();
        }
        let head = (packet[0] & 15) as usize * 4;
        let length = half(packet, 2) as usize;
        let Some(body) = packet.get(head..length) else {
            return Vec::new();
        };
        let route = Route {
            mac,
            station: std::array::from_fn(|index| packet[12 + index]),
            asked: std::array::from_fn(|index| packet[16 + index]),
        };
        match packet[9] {
            ICMP if body.first() == Some(&8) && body.len() >= 8 => {
                let mut answer = body.to_vec();
                answer[..4].fill(0);
                let sum = checksum(&[&answer]);
                answer[2..4].copy_from_slice(&sum.to_be_bytes());
                vec![self.ip(route, ICMP, &answer)]
            }
            UDP if body.len() >= 8 => self.udp(route, body).into_iter().collect(),
            TCP if body.len() >= 20 => self.tcp(route, body).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn ip(&mut self, route: Route, protocol: u8, body: &[u8]) -> Vec<u8> {
        self.packet = self.packet.wrapping_add(1);
        let mut packet = vec![0x45, 0];
        packet.extend((20 + body.len() as u16).to_be_bytes());
        packet.extend(self.packet.to_be_bytes());
        packet.extend([0x40, 0, 64, protocol, 0, 0]);
        packet.extend(route.asked);
        packet.extend(route.station);
        let sum = checksum(&[&packet]);
        packet[10..12].copy_from_slice(&sum.to_be_bytes());
        packet.extend(body);
        ethernet(route.mac, IPV4, &packet)
    }

    fn udp(&mut self, mut route: Route, datagram: &[u8]) -> Option<Vec<u8>> {
        let (from, to, data) = (half(datagram, 0), half(datagram, 2), &datagram[8..]);
        let answer = match to {
            DHCP_PORT => {
                let answer = dhcp(data)?;
                route.asked = ROUTER;
                if route.station == [0; 4] {
                    route.station = [255; 4];
                }
                answer
            }
            DNS_PORT => dns(data)?,
            ECHO_PORT => data.to_vec(),
            _ => return None,
        };
        let mut datagram = Vec::with_capacity(8 + answer.len());
        datagram.extend(to.to_be_bytes());
        datagram.extend(from.to_be_bytes());
        datagram.extend((8 + answer.len() as u16).to_be_bytes());
        datagram.extend([0, 0]);
        datagram.extend(answer);
        // 0 would mean that there is no checksum.
        let sum = match transport_checksum(route, UDP, &datagram) {
            0 => 0xffff,
            sum => sum,
        };
        datagram[6..8].copy_from_slice(&sum.to_be_bytes());
        Some(self.ip(route, UDP, &datagram))
    }

    fn segment(&mut self, route: Route, head: Segment, data: &[u8]) -> Vec<u8> {
        let opens = head.flags & SYN != 0;
        let mut segment = Vec::with_capacity(24 + data.len());
        segment.extend(head.port.to_be_bytes());
        segment.extend(head.peer.to_be_bytes());
        segment.extend(head.sequence.to_be_bytes());
        segment.extend(head.acknowledged.to_be_bytes());
        segment.extend([if opens { 0x60 } else { 0x50 }, head.flags, 0x40, 0, 0, 0, 0, 0]);
        if opens {
            // The largest segment: 1460 bytes.
            segment.extend([2, 4, 5, 0xb4]);
        }
        segment.extend(data);
        let sum = transport_checksum(route, TCP, &segment);
        segment[16..18].copy_from_slice(&sum.to_be_bytes());
        self.ip(route, TCP, &segment)
    }

    fn tcp(&mut self, route: Route, segment: &[u8]) -> Option<Vec<u8>> {
        let (peer, port, flags) = (half(segment, 0), half(segment, 2), segment[13]);
        let (sequence, acknowledged) = (word(segment, 4), word(segment, 8));
        let data = segment.get((segment[12] >> 4) as usize * 4..).unwrap_or(&[]);
        let head = |sequence, acknowledged, flags| Segment {
            port,
            peer,
            sequence,
            acknowledged,
            flags,
        };
        let known = self
            .connections
            .iter()
            .position(|connection| connection.peer == peer && connection.port == port);
        if flags & (RST | SYN) != 0 {
            if let Some(index) = known {
                self.connections.remove(index);
            }
            if flags & RST != 0 {
                return None;
            }
            let expected = sequence.wrapping_add(1);
            if !matches!(port, ECHO_PORT | WEB_PORT) {
                return Some(self.segment(route, head(0, expected, RST | ACK), &[]));
            }
            // The first number only has to be different from the station's.
            let first = sequence.rotate_left(13) ^ 0x5bd1_e995;
            self.connections.push(Connection {
                peer,
                port,
                expected,
                next: first.wrapping_add(1),
                request: Vec::new(),
                closed: false,
            });
            return Some(self.segment(route, head(first, expected, SYN | ACK), &[]));
        }
        let Some(index) = known else {
            return Some(self.segment(route, head(acknowledged, 0, RST), &[]));
        };
        let connection = &mut self.connections[index];
        let (mut answer, mut finish) = (Vec::new(), false);
        if sequence == connection.expected {
            connection.expected = connection.expected.wrapping_add(data.len() as u32);
            if port == ECHO_PORT {
                answer = data.to_vec();
            } else if !connection.closed {
                connection.request.extend(data);
                if let Some(line) = whole_request(&connection.request) {
                    answer = page(&line);
                    finish = true;
                    self.requests.push(line);
                }
            }
        }
        let ends = flags & FIN != 0 && sequence.wrapping_add(data.len() as u32) == connection.expected;
        if ends {
            connection.expected = connection.expected.wrapping_add(1);
            finish |= !connection.closed;
        }
        let (expected, next) = (connection.expected, connection.next);
        connection.next = next.wrapping_add(answer.len() as u32 + finish as u32);
        connection.closed |= finish;
        if connection.closed && ends {
            // The last acknowledgement needs no answer.
            self.connections.remove(index);
        }
        if answer.is_empty() && !finish && data.is_empty() && !ends {
            return None;
        }
        let push = if answer.is_empty() { 0 } else { PSH };
        let flags = ACK | push | if finish { FIN } else { 0 };
        Some(self.segment(route, head(next, expected, flags), &answer))
    }
}

/// The checksum of UDP and TCP covers the addresses, too.
fn transport_checksum(route: Route, protocol: u8, body: &[u8]) -> u16 {
    let length = (body.len() as u16).to_be_bytes();
    checksum(&[&route.asked, &route.station, &[0, protocol], &length, body])
}

/// Only the router answers: the address on offer has to look free.
fn address_answer(mac: [u8; 6], request: &[u8]) -> Option<Vec<u8>> {
    if half(request, 6) != 1 || request.get(24..28)? != ROUTER {
        return None;
    }
    let mut answer = vec![0, 1, 8, 0, 6, 4, 0, 2];
    answer.extend(ROUTER_MAC);
    answer.extend(ROUTER);
    answer.extend(&request[8..18]);
    Some(ethernet(mac, ARP, &answer))
}

/// The first line of a web request that has arrived with all of its body.
fn whole_request(request: &[u8]) -> Option<String> {
    let end = request.windows(4).position(|four| four == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&request[..end]);
    let length = |line: &str| {
        let line = line.to_ascii_lowercase();
        line.strip_prefix("content-length:")?.trim().parse::<usize>().ok()
    };
    let body = head.lines().find_map(length).unwrap_or(0);
    (request.len() - end - 4 >= body).then(|| head.lines().next().unwrap_or("").to_string())
}

fn page(line: &str) -> Vec<u8> {
    let body = format!("<html><body>Hello from the simulated network. You asked: {line}</body></html>\r\n");
    let head = "HTTP/1.1 200 OK\r\nServer: simulated\r\nContent-Type: text/html\r\nConnection: close";
    format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// RFC 2131: a client that looks for a server is offered an address, and gets it on request.
fn dhcp(message: &[u8]) -> Option<Vec<u8>> {
    const OPTIONS: usize = 240;
    const MESSAGE_KIND: u8 = 53;
    if message.len() < OPTIONS || message[0] != 1 {
        return None;
    }
    let (mut kind, mut at) = (0, OPTIONS);
    while at + 1 < message.len() && message[at] != 255 {
        if message[at] == 0 {
            at += 1;
            continue;
        }
        if message[at] == MESSAGE_KIND {
            kind = *message.get(at + 2)?;
        }
        at += 2 + message[at + 1] as usize;
    }
    let answer = match kind {
        1 => 2,
        3 => 5,
        _ => return None,
    };
    let mut reply = vec![2, 1, 6, 0];
    reply.extend(&message[4..8]);
    reply.extend([0; 8]);
    reply.extend(STATION);
    reply.extend(ROUTER);
    reply.extend([0; 4]);
    reply.extend(&message[28..44]);
    reply.extend([0; 192]);
    reply.extend([0x63, 0x82, 0x53, 0x63, MESSAGE_KIND, 1, answer]);
    // Server, a day of lease, the mask, the way out and the name server (RFC 2132).
    reply.extend([54, 4]);
    reply.extend(ROUTER);
    reply.extend([51, 4, 0, 1, 0x51, 0x80, 1, 4, 255, 255, 255, 0, 3, 4]);
    reply.extend(ROUTER);
    reply.extend([6, 4]);
    reply.extend(ROUTER);
    reply.push(255);
    Some(reply)
}

/// RFC 1035: every name has the address of the router.
fn dns(message: &[u8]) -> Option<Vec<u8>> {
    if message.len() < 17 || half(message, 4) != 1 {
        return None;
    }
    let mut at = 12;
    while *message.get(at)? != 0 {
        at += 1 + message[at] as usize;
    }
    let question = message.get(12..at + 5)?;
    // Type A, an address of version 4.
    let has_answer = half(message, at + 1) == 1;
    let mut reply = message[..2].to_vec();
    reply.extend([0x81, 0x80, 0, 1, 0, has_answer as u8, 0, 0, 0, 0]);
    reply.extend(question);
    if has_answer {
        reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 1, 0, 0, 4]);
        reply.extend(ROUTER);
    }
    Some(reply)
}
