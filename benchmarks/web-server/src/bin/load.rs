use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

struct Args {
    addr: String,
    path: String,
    connections: usize,
    seconds: u64,
}

fn parse_args() -> Args {
    let mut args = std::env::args().skip(1);
    Args {
        addr: args.next().unwrap_or_else(|| "127.0.0.1:18080".to_string()),
        path: args.next().unwrap_or_else(|| "/".to_string()),
        connections: args
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(100),
        seconds: args
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(5),
    }
}

fn main() {
    let args = parse_args();
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: benchmark\r\nConnection: keep-alive\r\n\r\n",
        args.path
    );
    let barrier = Arc::new(Barrier::new(args.connections));
    let duration = Duration::from_secs(args.seconds);

    let mut threads = Vec::with_capacity(args.connections);
    for _ in 0..args.connections {
        let barrier = barrier.clone();
        let addr = args.addr.clone();
        let request = request.clone();
        threads.push(thread::spawn(move || {
            barrier.wait();
            let deadline = Instant::now() + duration;
            let mut stream = connect(&addr);
            let mut buffer = Vec::with_capacity(8192);
            let mut requests = 0u64;
            let mut errors = 0u64;
            let mut samples = Vec::new();

            while Instant::now() < deadline {
                let stream_ref = match stream.as_mut() {
                    Some(stream) => stream,
                    None => {
                        errors += 1;
                        thread::sleep(Duration::from_millis(1));
                        stream = connect(&addr);
                        continue;
                    }
                };

                let started = Instant::now();
                if stream_ref.write_all(request.as_bytes()).is_err() {
                    errors += 1;
                    stream = None;
                    continue;
                }
                if read_response(stream_ref, &mut buffer).is_err() {
                    errors += 1;
                    buffer.clear();
                    stream = None;
                    continue;
                }

                requests += 1;
                if requests % 16 == 0 {
                    samples.push(started.elapsed().as_micros().min(u32::MAX as u128) as u32);
                }
            }

            (requests, errors, samples)
        }));
    }

    let mut requests = 0u64;
    let mut errors = 0u64;
    let mut samples = Vec::new();
    for thread in threads {
        let (thread_requests, thread_errors, mut thread_samples) =
            thread.join().expect("load thread");
        requests += thread_requests;
        errors += thread_errors;
        samples.append(&mut thread_samples);
    }

    samples.sort_unstable();
    let percentile = |p: f64| -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let index = (((samples.len() - 1) as f64) * p).round() as usize;
        samples[index] as f64 / 1000.0
    };

    let rps = requests as f64 / args.seconds as f64;
    println!(
        "requests={requests} errors={errors} rps={rps:.0} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        percentile(0.50),
        percentile(0.95),
        percentile(0.99)
    );
}

fn connect(addr: &str) -> Option<TcpStream> {
    let stream = TcpStream::connect(addr).ok()?;
    stream.set_nodelay(true).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok()?;
    Some(stream)
}

fn read_response(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(head_end) = find(buffer, b"\r\n\r\n") {
            let content_length = parse_content_length(&buffer[..head_end])?;
            let total = head_end + 4 + content_length;
            if buffer.len() >= total {
                buffer.drain(..total);
                return Ok(());
            }
        }

        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed the connection",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 16 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response too large",
            ));
        }
    }
}

fn parse_content_length(head: &[u8]) -> io::Result<usize> {
    let text = std::str::from_utf8(head)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 headers"))?;
    for line in text.split("\r\n") {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                return value.trim().parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
                });
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "missing Content-Length",
    ))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
