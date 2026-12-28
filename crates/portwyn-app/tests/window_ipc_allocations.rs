//! Per-frame heap cost of the Home ↔ helper frame messages.
#![cfg(target_os = "macos")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use portwyn_app::window_ipc::{Incoming, MAX_BODY, Receiver, Sender, ToHelper};

thread_local! {
    static ALLOCATIONS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

struct Counting;

// Counts this thread's allocations; System does the work.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|count| {
            let (calls, bytes) = count.get();
            count.set((calls + 1, bytes + layout.size()));
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn measure(work: impl FnOnce()) -> (usize, usize) {
    let before = ALLOCATIONS.with(Cell::get);
    work();
    let after = ALLOCATIONS.with(Cell::get);
    (after.0 - before.0, after.1 - before.1)
}

#[test]
fn frame_messages_reuse_their_buffers() {
    const FRAMES: usize = 100;
    let name = format!("app.portwyn.window-ipc-allocations.{}", std::process::id());
    let service = Receiver::check_in(&name).unwrap();
    let sender = Sender::look_up(&name).unwrap();
    let show = ToHelper::Show {
        id: 7,
        pool: 3,
        surface: 1,
    };
    let frame = || {
        sender.send_message(&show, Vec::new(), None).unwrap();
        assert!(matches!(
            service.receive().unwrap(),
            Incoming::Message { .. }
        ));
    };
    frame();
    let (calls, bytes) = measure(|| (0..FRAMES).for_each(|_| frame()));
    // What each frame allocated before: the JSON body, a full-size send
    // buffer and a full-size receive buffer.
    let (old_calls, old_bytes) = measure(|| {
        for _ in 0..FRAMES {
            let body = serde_json::to_vec(&show).unwrap();
            let send: Vec<u32> = Vec::with_capacity((MAX_BODY + 128) / 4);
            let receive = vec![0_u64; (MAX_BODY + 1024) / 8];
            drop(std::hint::black_box((body, send, receive)));
        }
    });
    println!(
        "per frame: {} allocations, {} bytes (was {} allocations, {} bytes)",
        calls / FRAMES,
        bytes / FRAMES,
        old_calls / FRAMES,
        old_bytes / FRAMES
    );
    // Only the received body is copied out for the main thread.
    assert!(calls <= FRAMES, "{calls}");
    assert!(bytes <= FRAMES * 64, "{bytes}");
    assert!(old_bytes / FRAMES > 64 * 1024);
}
