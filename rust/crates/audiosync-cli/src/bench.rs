//! Allocation-aware micro benchmarks: seal/open (into buffer vs allocating) and jitter offer/pop.

use std::hint::black_box;
use std::time::{Duration, Instant};

use audiosync_crypto::{MediaProtector, RawAes256Gcm, TAG_SIZE};
use audiosync_jitter::{JitterBuffer, JitterBufferOptions};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

use crate::alloc_counter;
use crate::demo::SESSION_BASE;

pub const DEFAULT_BENCH_ITERS: usize = 20_000;
pub const DEFAULT_BENCH_PAYLOAD: usize = 160;
pub const DEFAULT_BENCH_LARGE_ITERS: usize = 2_000;
pub const RAW_AES_GCM_LARGE_PAYLOAD: usize = 65_536;
const BENCH_SECRET: [u8; 32] = [0x5Au8; 32];
const JITTER_CAPACITY: usize = 256;
const JITTER_PREFILL: usize = 3;
const JITTER_OFFER_BATCH: usize = JITTER_CAPACITY - JITTER_PREFILL;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BenchConfig {
    pub iters: usize,
    pub payload_bytes: usize,
    pub large_iters: usize,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            iters: DEFAULT_BENCH_ITERS,
            payload_bytes: DEFAULT_BENCH_PAYLOAD,
            large_iters: DEFAULT_BENCH_LARGE_ITERS,
        }
    }
}

impl BenchConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.iters == 0 || self.iters > 200_000 {
            return Err("iters must be 1..=200000".to_string());
        }
        if self.payload_bytes == 0 || self.payload_bytes > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(format!(
                "payload must be 1..={} bytes",
                MediaHeader::MAX_PAYLOAD_LENGTH
            ));
        }
        if self.large_iters == 0 || self.large_iters > 200_000 {
            return Err("large_iters must be 1..=200000".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct BenchLine {
    pub name: &'static str,
    pub iters: u64,
    pub bytes: u64,
    pub elapsed: Duration,
    pub allocations: u64,
}

impl BenchLine {
    pub fn ns_per_op(&self) -> f64 {
        self.elapsed.as_nanos() as f64 / self.iters.max(1) as f64
    }
    pub fn mb_per_sec(&self) -> f64 {
        self.bytes as f64 / self.elapsed.as_secs_f64().max(1e-12) / 1_000_000.0
    }
    pub fn allocs_per_op(&self) -> f64 {
        self.allocations as f64 / self.iters.max(1) as f64
    }
}

#[derive(Debug, Clone)]
pub struct BenchReport {
    pub config: BenchConfig,
    pub lines: Vec<BenchLine>,
}

fn header(sequence: u32, payload_len: usize) -> MediaHeader {
    MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        payload_len as u16,
        SESSION_BASE,
        1,
        1,
        sequence,
        sequence.wrapping_mul(480),
    )
}

pub fn run_bench(config: BenchConfig) -> Result<BenchReport, String> {
    config.validate()?;
    let iters = config.iters;
    let payload_len = config.payload_bytes;
    let payload: Vec<u8> = (0..payload_len).map(|i| (i * 7 + 1) as u8).collect();
    let mut lines = Vec::new();

    // --- seal_into (caller buffer, zero allocation) ---
    {
        let protector = MediaProtector::create_from_session_secret(
            &BENCH_SECRET,
            SESSION_BASE,
            "host",
            "receiver",
        )
        .map_err(|err| err.to_string())?;
        let mut buf = vec![0u8; 20 + payload_len + 16 + 64];
        for i in 0..64u32 {
            let h = header(i, payload_len);
            protector
                .seal_into(&h, &payload, &mut buf)
                .map_err(|err| err.to_string())?;
        }
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for i in 0..iters {
            let h = header(i as u32, payload_len);
            let written = protector
                .seal_into(&h, &payload, &mut buf)
                .map_err(|err| err.to_string())?;
            black_box(written);
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        lines.push(BenchLine {
            name: "seal_into",
            iters: iters as u64,
            bytes: iters as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // --- seal_vec (allocating convenience API) ---
    {
        let protector = MediaProtector::create_from_session_secret(
            &BENCH_SECRET,
            SESSION_BASE,
            "host",
            "receiver",
        )
        .map_err(|err| err.to_string())?;
        for i in 0..64u32 {
            let h = header(i, payload_len);
            black_box(
                protector
                    .seal(&h, &payload)
                    .map_err(|err| err.to_string())?,
            );
        }
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for i in 0..iters {
            let h = header(i as u32, payload_len);
            let datagram = protector
                .seal(&h, &payload)
                .map_err(|err| err.to_string())?;
            black_box(datagram.len());
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        lines.push(BenchLine {
            name: "seal_vec",
            iters: iters as u64,
            bytes: iters as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // Pre-seal unique-sequence datagrams for the open benchmarks (allocation outside the timed region).
    let sealer =
        MediaProtector::create_from_session_secret(&BENCH_SECRET, SESSION_BASE, "host", "receiver")
            .map_err(|err| err.to_string())?;
    let mut datagrams: Vec<Vec<u8>> = Vec::with_capacity(iters);
    for i in 0..iters {
        let h = header(i as u32, payload_len);
        datagrams.push(sealer.seal(&h, &payload).map_err(|err| err.to_string())?);
    }

    // --- open_into (caller payload buffer, zero allocation) ---
    {
        let mut receiver = MediaProtector::create_from_session_secret(
            &BENCH_SECRET,
            SESSION_BASE,
            "receiver",
            "host",
        )
        .map_err(|err| err.to_string())?;
        let mut plain = vec![0u8; payload_len];
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for datagram in &datagrams {
            let opened = receiver
                .open_into(datagram, &mut plain)
                .map_err(|err| err.to_string())?;
            black_box(opened.sequence);
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        lines.push(BenchLine {
            name: "open_into",
            iters: iters as u64,
            bytes: iters as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // --- open_vec (allocating convenience API) ---
    {
        let mut receiver = MediaProtector::create_from_session_secret(
            &BENCH_SECRET,
            SESSION_BASE,
            "receiver",
            "host",
        )
        .map_err(|err| err.to_string())?;
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for datagram in &datagrams {
            let (opened, plain) = receiver.open(datagram).map_err(|err| err.to_string())?;
            black_box((opened.sequence, plain.len()));
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        lines.push(BenchLine {
            name: "open_vec",
            iters: iters as u64,
            bytes: iters as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // --- jitter offer (steady-state, zero allocation) ---
    {
        let rounds = iters.div_ceil(JITTER_OFFER_BATCH);
        let actual_offers = rounds * JITTER_OFFER_BATCH;
        let mut elapsed = Duration::ZERO;
        let mut allocations = 0u64;
        for _ in 0..rounds {
            let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
            for seq in 0..JITTER_PREFILL as u32 {
                let ok = buffer.offer(seq, seq.wrapping_mul(480), 0, &payload, seq as f64 * 10.0);
                assert!(ok, "prefill offer failed");
            }
            alloc_counter::reset_allocations();
            let start = Instant::now();
            for offset in 0..JITTER_OFFER_BATCH {
                let seq = (JITTER_PREFILL + offset) as u32;
                let ok = buffer.offer(seq, seq.wrapping_mul(480), 0, &payload, seq as f64 * 10.0);
                black_box(ok);
                assert!(ok, "timed offer failed");
            }
            elapsed += start.elapsed();
            allocations += alloc_counter::allocations();
        }
        lines.push(BenchLine {
            name: "jitter_offer",
            iters: actual_offers as u64,
            bytes: actual_offers as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // --- jitter pop (zero allocation; pop borrows the payload from the internal fixed buffer) ---
    {
        let rounds = iters.div_ceil(JITTER_CAPACITY);
        let actual_pops = rounds * JITTER_CAPACITY;
        let mut elapsed = Duration::ZERO;
        let mut allocations = 0u64;
        for _ in 0..rounds {
            let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
            for seq in 0..JITTER_CAPACITY as u32 {
                let ok = buffer.offer(seq, seq.wrapping_mul(480), 0, &payload, seq as f64 * 10.0);
                assert!(ok, "prefill offer failed");
            }
            alloc_counter::reset_allocations();
            let start = Instant::now();
            for seq in 0..JITTER_CAPACITY {
                let now_ms = 30.0 + seq as f64 * 10.0;
                let popped = buffer.try_pop(now_ms);
                let frame = popped.as_ref();
                black_box(frame.map(|f| f.payload.map(|p| p.len())));
                assert!(frame.is_some(), "pop at {now_ms} ms returned None");
            }
            elapsed += start.elapsed();
            allocations += alloc_counter::allocations();
        }
        lines.push(BenchLine {
            name: "jitter_pop",
            iters: actual_pops as u64,
            bytes: actual_pops as u64 * payload_len as u64,
            elapsed,
            allocations,
        });
    }

    // --- raw AES-256-GCM, 64 KiB payload, caller-provided buffers (zero allocation) ---
    {
        const AAD: &[u8] = &[];
        const RAW_KEY: [u8; 32] = [0x5Au8; 32];
        const RAW_NONCE: [u8; 12] = [0x24u8; 12];
        let large_iters = config.large_iters;
        let plaintext: Vec<u8> = (0..RAW_AES_GCM_LARGE_PAYLOAD)
            .map(|i| (i.wrapping_mul(31).wrapping_add(17)) as u8)
            .collect();
        let cipher = RawAes256Gcm::new(&RAW_KEY).map_err(|err| err.to_string())?;
        let mut sealed = vec![0u8; RAW_AES_GCM_LARGE_PAYLOAD + TAG_SIZE];
        for _ in 0..8 {
            cipher
                .seal_into(&RAW_NONCE, AAD, &plaintext, &mut sealed)
                .map_err(|err| err.to_string())?;
        }
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for _ in 0..large_iters {
            let written = cipher
                .seal_into(&RAW_NONCE, AAD, &plaintext, &mut sealed)
                .map_err(|err| err.to_string())?;
            black_box(written);
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        black_box(&sealed);
        lines.push(BenchLine {
            name: "aes_gcm_64k_seal_into",
            iters: large_iters as u64,
            bytes: large_iters as u64 * RAW_AES_GCM_LARGE_PAYLOAD as u64,
            elapsed,
            allocations,
        });

        let sealed_len = cipher
            .seal_into(&RAW_NONCE, AAD, &plaintext, &mut sealed)
            .map_err(|err| err.to_string())?;
        let mut opened = vec![0u8; RAW_AES_GCM_LARGE_PAYLOAD];
        for _ in 0..8 {
            let opened_len = cipher
                .open_into(&RAW_NONCE, AAD, &sealed[..sealed_len], &mut opened)
                .map_err(|err| err.to_string())?;
            black_box(opened_len);
        }
        assert_eq!(opened, plaintext, "raw AES-256-GCM open self-check failed");
        alloc_counter::reset_allocations();
        let start = Instant::now();
        for _ in 0..large_iters {
            let opened_len = cipher
                .open_into(&RAW_NONCE, AAD, &sealed[..sealed_len], &mut opened)
                .map_err(|err| err.to_string())?;
            black_box(opened_len);
        }
        let elapsed = start.elapsed();
        let allocations = alloc_counter::allocations();
        black_box(&opened);
        lines.push(BenchLine {
            name: "aes_gcm_64k_open_into",
            iters: large_iters as u64,
            bytes: large_iters as u64 * RAW_AES_GCM_LARGE_PAYLOAD as u64,
            elapsed,
            allocations,
        });
    }

    Ok(BenchReport { config, lines })
}
