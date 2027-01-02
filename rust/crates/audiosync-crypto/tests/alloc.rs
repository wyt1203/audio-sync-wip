use audiosync_crypto::{open_raw_into, seal_raw_into, MediaProtector, RawAes256Gcm, TAG_SIZE};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static TRACKING: Cell<bool> = const { Cell::new(false) };
}

fn count_allocation() {
    TRACKING.with(|tracking| {
        if tracking.get() {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count_allocation();
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn measure<T>(f: impl FnOnce() -> T) -> (T, usize) {
    ALLOCATIONS.with(|count| count.set(0));
    TRACKING.with(|tracking| tracking.set(true));
    let result = f();
    TRACKING.with(|tracking| tracking.set(false));
    let allocations = ALLOCATIONS.with(|count| count.get());
    (result, allocations)
}

const SECRET: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
const SESSION: u32 = 0x0102_0304;

#[test]
fn hot_paths_do_not_allocate() {
    let send =
        MediaProtector::create_from_session_secret(SECRET, SESSION, "host", "receiver").unwrap();
    let mut receive =
        MediaProtector::create_from_session_secret(SECRET, SESSION, "receiver", "host").unwrap();
    let payload = b"allocation-free payload";
    let header = MediaHeader::new(
        PacketType::Audio,
        MediaFlags::FEC,
        CodecId::Opus,
        FrameDuration::Ms10,
        payload.len() as u16,
        SESSION,
        1,
        1,
        77,
        48_000,
    );
    let mut datagram = [0u8; 20 + 23 + 16];
    let mut plaintext = [0u8; 23];

    let (written, seal_allocs) =
        measure(|| send.seal_into(&header, payload, &mut datagram).unwrap());
    assert_eq!(written, datagram.len());
    assert_eq!(
        seal_allocs, 0,
        "seal_into must not allocate on the hot path"
    );

    let (parsed, open_allocs) = measure(|| {
        receive
            .open_into(&datagram[..written], &mut plaintext)
            .unwrap()
    });
    assert_eq!(
        open_allocs, 0,
        "open_into must not allocate on the hot path"
    );
    assert_eq!(parsed, header);
    assert_eq!(&plaintext, payload);

    let mut receive_in_place =
        MediaProtector::create_from_session_secret(SECRET, SESSION, "receiver", "host").unwrap();
    let mut mutable = datagram;
    let (_, in_place_allocs) = measure(|| {
        let (_header, payload) = receive_in_place.open_in_place(&mut mutable).unwrap();
        payload.len()
    });
    assert_eq!(
        in_place_allocs, 0,
        "open_in_place must not allocate on the hot path"
    );
}

#[test]
fn raw_aes_gcm_hot_paths_do_not_allocate() {
    let key = [0x42u8; 32];
    let nonce = [0x24u8; 12];
    let raw = RawAes256Gcm::new(&key).expect("raw cipher");
    let plaintext = vec![0x5Au8; 65_536];
    let mut sealed = vec![0u8; plaintext.len() + TAG_SIZE];
    let mut opened = vec![0u8; plaintext.len()];

    let (written, seal_allocs) = measure(|| {
        raw.seal_into(&nonce, b"aad", &plaintext, &mut sealed)
            .unwrap()
    });
    assert_eq!(written, plaintext.len() + TAG_SIZE);
    assert_eq!(
        seal_allocs, 0,
        "seal_into must not allocate on the hot path"
    );

    let (opened_len, open_allocs) = measure(|| {
        raw.open_into(&nonce, b"aad", &sealed[..written], &mut opened)
            .unwrap()
    });
    assert_eq!(opened_len, plaintext.len());
    assert_eq!(
        open_allocs, 0,
        "open_into must not allocate on the hot path"
    );
    assert_eq!(opened, plaintext);

    // Free-function wrappers (including key schedule setup) also allocate nothing.
    let mut free_sealed = vec![0u8; plaintext.len() + TAG_SIZE];
    let mut free_opened = vec![0u8; plaintext.len()];
    let (free_written, free_seal_allocs) =
        measure(|| seal_raw_into(&key, &nonce, b"aad", &plaintext, &mut free_sealed).unwrap());
    assert_eq!(free_written, plaintext.len() + TAG_SIZE);
    assert_eq!(
        free_seal_allocs, 0,
        "seal_raw_into must not allocate on the hot path"
    );
    let (free_opened_len, free_open_allocs) = measure(|| {
        open_raw_into(
            &key,
            &nonce,
            b"aad",
            &free_sealed[..free_written],
            &mut free_opened,
        )
        .unwrap()
    });
    assert_eq!(free_opened_len, plaintext.len());
    assert_eq!(
        free_open_allocs, 0,
        "open_raw_into must not allocate on the hot path"
    );
    assert_eq!(free_opened, plaintext);
}
