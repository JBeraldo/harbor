use mysql::{Conn, Opts, OptsBuilder};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::Duration;

// A local protocol fixture exercises the actual driver without a database service.
pub struct Server {
    pub options: Opts,
    worker: JoinHandle<()>,
}

impl Server {
    pub fn start(script: impl FnOnce(&mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let options = OptsBuilder::default()
            .ip_or_hostname(Some("127.0.0.1"))
            .tcp_port(listener.local_addr().unwrap().port())
            .prefer_socket(false)
            .max_allowed_packet(Some(16 * 1024 * 1024))
            .read_timeout(Some(Duration::from_secs(2)))
            .write_timeout(Some(Duration::from_secs(2)))
            .into();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let capabilities: u32 = 1 | 4 | 512 | 8192 | 32768 | 65536 | 131072 | 524288;
            let mut hello = b"\x0a8.0.36\0".to_vec();
            hello.extend(42_u32.to_le_bytes());
            hello.extend(b"12345678\0");
            hello.extend((capabilities as u16).to_le_bytes());
            hello.push(45);
            hello.extend(2_u16.to_le_bytes());
            hello.extend(((capabilities >> 16) as u16).to_le_bytes());
            hello.push(21);
            hello.extend([0; 10]);
            hello.extend(b"abcdefghijkl\0mysql_native_password\0");
            send(&mut stream, 0, &hello);
            receive(&mut stream);
            ok(&mut stream, 2, false);
            script(&mut stream);
        });
        Self { options, worker }
    }

    pub fn connect(&self) -> Conn {
        Conn::new(self.options.clone()).unwrap()
    }

    pub fn finish(self) {
        self.worker.join().unwrap();
    }
}

pub fn receive(stream: &mut TcpStream) -> Vec<u8> {
    let mut header = [0; 4];
    stream.read_exact(&mut header).unwrap();
    let mut payload =
        vec![
            0;
            usize::from(header[0]) | usize::from(header[1]) << 8 | usize::from(header[2]) << 16
        ];
    stream.read_exact(&mut payload).unwrap();
    payload
}

pub fn query(stream: &mut TcpStream) -> String {
    let packet = receive(stream);
    assert_eq!(packet[0], 3);
    String::from_utf8(packet[1..].to_vec()).unwrap()
}

pub fn send(stream: &mut TcpStream, sequence: u8, payload: &[u8]) {
    let size = payload.len() as u32;
    stream.write_all(&size.to_le_bytes()[..3]).unwrap();
    stream.write_all(&[sequence]).unwrap();
    stream.write_all(payload).unwrap();
}

pub fn ok(stream: &mut TcpStream, sequence: u8, more: bool) {
    send(
        stream,
        sequence,
        &[0, 0, 0, if more { 10 } else { 2 }, 0, 0, 0],
    );
}

pub fn select(stream: &mut TcpStream, sequence: u8, value: &str, more: bool) -> u8 {
    send(stream, sequence, &[1]);
    let mut column = Vec::new();
    for part in ["def", "", "", "", "value", ""] {
        column.push(part.len() as u8);
        column.extend(part.as_bytes());
    }
    column.push(12);
    column.extend(63_u16.to_le_bytes());
    column.extend(20_u32.to_le_bytes());
    column.push(3);
    column.extend([0; 5]);
    send(stream, sequence + 1, &column);
    send(stream, sequence + 2, &[254, 0, 0, 2, 0]);
    let mut row = vec![value.len() as u8];
    row.extend(value.as_bytes());
    send(stream, sequence + 3, &row);
    send(
        stream,
        sequence + 4,
        &[254, 0, 0, if more { 10 } else { 2 }, 0],
    );
    sequence + 5
}

pub fn error(stream: &mut TcpStream, sequence: u8) {
    let mut packet = vec![255];
    packet.extend(1146_u16.to_le_bytes());
    packet.extend(b"#42S02Table does not exist");
    send(stream, sequence, &packet);
}
