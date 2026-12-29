//! Audited allocator boundary (ADR 0015): the worker's global allocator overwrites every
//! heap block with zeros before the block is released, so that no released block still
//! holds a secret value, whichever copy of it the block was.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout};

/// Wraps an allocator. Every block is zeroed as a whole before the inner allocator frees it.
pub struct Wiping<A>(pub A);

/// Zeroes `len` bytes with volatile writes, which the compiler may not remove even though
/// the block is freed right after.
///
/// # Safety
/// `ptr` must be valid for writes of `len` bytes.
unsafe fn wipe(ptr: *mut u8, len: usize) {
    const WORD: usize = size_of::<u64>();
    let head = ptr.align_offset(align_of::<u64>()).min(len);
    let words = (len - head) / WORD;
    // SAFETY: every write lies within the `len` bytes the caller vouches for, and the word
    // writes start at the first address that is aligned for them.
    unsafe {
        for at in 0..head {
            ptr.add(at).write_volatile(0);
        }
        for word in 0..words {
            ptr.add(head + word * WORD).cast::<u64>().write_volatile(0);
        }
        for at in head + words * WORD..len {
            ptr.add(at).write_volatile(0);
        }
    }
}

// SAFETY: blocks come from and return to the inner allocator with the layout they were made
// with. The only memory written is a block that is about to be freed, and the new block of a
// reallocation. Nothing here allocates on its own account, unwinds, locks or logs.
unsafe impl<A: GlobalAlloc> GlobalAlloc for Wiping<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's layout contract is passed through unchanged.
        unsafe { self.0.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's layout contract is passed through unchanged.
        unsafe { self.0.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr is a live block of `layout.size()` bytes made by the inner allocator.
        unsafe {
            wipe(ptr, layout.size());
            self.0.dealloc(ptr, layout);
        }
    }

    /// Never the inner `realloc`, which may move a block and free the old one unwiped.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller guarantees that `new_size` with the old alignment is a valid
        // non-zero layout. The two blocks are distinct and both at least as long as the
        // copy. A failed allocation leaves the old block as it was.
        unsafe {
            let grown = Layout::from_size_align_unchecked(new_size, layout.align());
            let new = self.0.alloc(grown);
            if !new.is_null() {
                std::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Wiping;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Looks at each block before it is freed.
    #[derive(Default)]
    struct Inspecting {
        freed: AtomicUsize,
        dirty: AtomicUsize,
        refuse: AtomicBool,
    }

    // SAFETY: forwards to `System`; a block is only read, and only before it is freed.
    unsafe impl GlobalAlloc for &Inspecting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            if self.refuse.load(Ordering::Relaxed) {
                return std::ptr::null_mut();
            }
            // Zeroed, so that every byte a test reads is initialized.
            // SAFETY: the caller's layout contract is passed through unchanged.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the block is live, `layout.size()` bytes long and initialized.
            let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            self.freed.fetch_add(1, Ordering::Relaxed);
            if block.iter().any(|byte| *byte != 0) {
                self.dirty.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: ptr came from System for this layout.
            unsafe { System.dealloc(ptr, layout) };
        }
    }

    fn counts(inner: &Inspecting) -> (usize, usize) {
        (
            inner.freed.load(Ordering::Relaxed),
            inner.dirty.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn every_block_is_zero_when_it_is_freed() {
        let inner = Inspecting::default();
        let wiping = Wiping(&inner);
        let mut blocks = 0;
        for align in [1, 8, 64] {
            for size in [1, 7, 8, 9, 63, 4097] {
                let layout = Layout::from_size_align(size, align).unwrap();
                // SAFETY: a non-zero layout, filled and freed within its size.
                unsafe {
                    let block = wiping.alloc(layout);
                    assert!(!block.is_null());
                    block.write_bytes(0xa5, size);
                    wiping.dealloc(block, layout);
                }
                blocks += 1;
            }
        }
        assert_eq!(counts(&inner), (blocks, 0));
    }

    #[test]
    fn a_reallocation_keeps_the_content_and_frees_the_old_block_wiped() {
        let inner = Inspecting::default();
        let wiping = Wiping(&inner);
        let layout = |size| Layout::from_size_align(size, 1).unwrap();
        // SAFETY: each pointer is used with the size it was last given.
        unsafe {
            let block = wiping.alloc(layout(13));
            block.write_bytes(0xa5, 13);
            let grown = wiping.realloc(block, layout(13), 4096);
            assert_eq!(std::slice::from_raw_parts(grown, 13), [0xa5; 13]);
            assert_eq!(counts(&inner), (1, 0));
            grown.write_bytes(0x5a, 4096);
            let shrunk = wiping.realloc(grown, layout(4096), 5);
            assert_eq!(std::slice::from_raw_parts(shrunk, 5), [0x5a; 5]);
            assert_eq!(counts(&inner), (2, 0));
            // Without a new block the old one stays, untouched.
            inner.refuse.store(true, Ordering::Relaxed);
            assert!(wiping.realloc(shrunk, layout(5), 64).is_null());
            assert_eq!(std::slice::from_raw_parts(shrunk, 5), [0x5a; 5]);
            wiping.dealloc(shrunk, layout(5));
        }
        assert_eq!(counts(&inner), (3, 0));
    }

    #[test]
    fn the_inspection_sees_a_block_that_was_not_wiped() {
        let inner = Inspecting::default();
        let layout = Layout::new::<[u8; 16]>();
        // SAFETY: allocated, filled and freed with one layout.
        unsafe {
            let block = (&inner).alloc(layout);
            block.write_bytes(0xa5, 16);
            (&inner).dealloc(block, layout);
        }
        assert_eq!(counts(&inner), (1, 1));
    }
}
