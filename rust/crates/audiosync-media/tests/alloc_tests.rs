use std::alloc::{GlobalAlloc, Layout, System};
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

use audiosync_media::{MediaFanOut, MediaFanOutTarget};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn send_into_success_path_does_not_allocate() {
    let target = MediaFanOutTarget::new(
        SocketAddr::from(([127, 0, 0, 1], 10091)),
        &[7u8; 32],
        0xDDDD_0001,
    )
    .unwrap();
    let fanout = MediaFanOut::new(
        vec![target],
        |_datagram: &[u8], _endpoint: SocketAddr| -> io::Result<()> { Ok(()) },
    )
    .unwrap();
    let template = MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let payload = [3u8; 160];
    let mut buf = [0u8; 2048];
    for _ in 0..32 {
        assert_eq!(
            fanout
                .send_into(&template, &payload, &mut buf)
                .unwrap()
                .succeeded,
            1
        );
    }
    ALLOCS.store(0, Ordering::SeqCst);
    for _ in 0..5000 {
        let result = fanout.send_into(&template, &payload, &mut buf).unwrap();
        assert_eq!((result.succeeded, result.failed), (1, 0));
    }
    let allocations = ALLOCS.load(Ordering::SeqCst);
    assert_eq!(
        allocations, 0,
        "send_into hot path allocated {allocations} times"
    );
}
