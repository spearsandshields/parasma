//! The linear memory of the wasm module. It only grows, up to 4 GiB
//! (`docs/memory-architecture.md`).

/// The allocator takes memory from the browser as it needs it, 64 KiB at a time.
/// V8 takes a time for each step that grows with the memory there is already:
/// 22 s for all of the steps to 1.7 GB, and 0.2 s in steps of 1 MiB (measured on
/// macOS). So each time it takes some, it takes a MiB more, which it keeps free.
#[cfg(target_arch = "wasm32")]
mod steps {
    use core::arch::wasm32::memory_size;
    use std::alloc::{GlobalAlloc, Layout, System};

    struct InSteps;

    #[global_allocator]
    static ALLOCATOR: InSteps = InSteps;

    /// `allocate`, and take a MiB more if the memory grew for it.
    fn in_steps(allocate: impl FnOnce() -> *mut u8) -> *mut u8 {
        const STEP: Layout = Layout::new::<[u64; 1 << 17]>();
        let before = memory_size::<0>();
        let block = allocate();
        if memory_size::<0>() != before {
            // SAFETY: the layout is not empty, and what it gave is given back.
            unsafe {
                let ahead = System.alloc(STEP);
                if !ahead.is_null() {
                    System.dealloc(ahead, STEP);
                }
            }
        }
        block
    }

    // Not inlined at the thousands of places that allocate.
    // SAFETY: `System` does all of the work.
    unsafe impl GlobalAlloc for InSteps {
        #[inline(never)]
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            in_steps(|| unsafe { System.alloc(layout) })
        }
        #[inline(never)]
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            in_steps(|| unsafe { System.alloc_zeroed(layout) })
        }
        #[inline(never)]
        unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            in_steps(|| unsafe { System.realloc(block, layout, size) })
        }
        #[inline(never)]
        unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
            unsafe { System.dealloc(block, layout) }
        }
    }
}
