//! `Proof::decode` must not size its bucket from a count the bytes cannot hold. Every other
//! decoder in the tree checks a count against the bytes left (`Reader::count_of`, the
//! registry's `Reader::count`); this one checked only `count <= data.len()`, so a proof of N
//! bytes whose count says N entries made `Vec::with_capacity` ask for ~56N bytes before the
//! first entry was read — a ~56x amplification a lying gateway controls (the proof field of a
//! `read` answer or a `watched` block message is its bytes; HANDOFF.md section 7, item 29).
//!
//! The meter is this test binary's own allocator: it only counts while the flag is set, so
//! nothing else the harness does is measured.
use mine_node::tree::Proof;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static MEASURE: AtomicBool = AtomicBool::new(false);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

struct Meter;

unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if MEASURE.load(Ordering::Relaxed) {
            LARGEST.fetch_max(layout.size(), Ordering::Relaxed);
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Meter = Meter;

/// A proof-shaped input: a count of `count` entries, then zeros. Each real entry needs at
/// least 34 bytes (a two-byte key length, the key, 32 bytes of value hash) and the sixteen
/// siblings need 512 more, so a count the bytes cannot hold must be refused before anything
/// is allocated for it.
fn counted(count: u32, len: usize) -> Vec<u8> {
    let mut bytes = count.to_be_bytes().to_vec();
    bytes.resize(len, 0);
    bytes
}

#[test]
fn a_count_the_bytes_cannot_hold_allocates_nothing_for_it() {
    // 1,000,000 claimed entries over ~1 MB of bytes: before the fix this reserved
    // 1,000,000 x 56 = 56 MB for a proof that cannot exist.
    let bytes = counted(1_000_000, 1_000_100);
    MEASURE.store(true, Ordering::Relaxed);
    LARGEST.store(0, Ordering::Relaxed);
    let decoded = Proof::decode(&bytes);
    MEASURE.store(false, Ordering::Relaxed);
    assert!(decoded.is_none());
    assert!(
        LARGEST.load(Ordering::Relaxed) < 4 * 1024 * 1024,
        "decode reserved {} bytes for a count the input cannot hold",
        LARGEST.load(Ordering::Relaxed)
    );
}

#[test]
fn a_count_the_bytes_can_hold_still_decodes() {
    // The bound must not refuse a real proof: one bucket entry and the sixteen siblings.
    let mut tree = mine_node::tree::Tree::new();
    tree.set(b"k", Some(b"v"));
    let root = tree.root();
    let proof = tree.prove(b"k");
    assert!(proof.verify(&root, b"k", Some(b"v")).is_ok());
    let encoded = proof.encode();
    assert_eq!(Proof::decode(&encoded), Some(proof));
}
