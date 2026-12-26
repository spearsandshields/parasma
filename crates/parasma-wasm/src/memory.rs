//! The linear memory of the wasm module. It only grows, up to 4 GiB
//! (`docs/memory-architecture.md`), and a layout ends before that: it opens a
//! [`Room`], and what can be long asks [`is_full`] as it goes.

use std::cell::Cell;

thread_local! {
    /// The room that is open: where it ends, and whether something was left out.
    static OPEN: Cell<Option<(u64, bool)>> = const { Cell::new(None) };
    /// Off wasm, the [`size`] that a test gives and what each question adds to it.
    #[cfg(not(target_arch = "wasm32"))]
    static STAND_IN: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// How large the memory is, bytes.
pub(crate) fn size() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        core::arch::wasm32::memory_size::<0>() as u64 * 65536
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (now, growth) = STAND_IN.get();
        STAND_IN.set((now + growth, growth));
        now
    }
}

#[cfg(test)]
pub(crate) fn set_stand_in(bytes: u64, growth: u64) {
    STAND_IN.set((bytes, growth));
}

/// The memory that what is laid out has while this lives. It opens and closes with
/// no wait between them, for the documents of a page share the memory.
pub(crate) struct Room {
    around: Option<(u64, bool)>,
}

impl Room {
    /// Room for a memory of `bytes`.
    pub(crate) fn up_to(bytes: u64) -> Self {
        Self { around: OPEN.replace(Some((bytes, false))) }
    }

    /// Whether something was left out, so that nothing after it is to be shown.
    pub(crate) fn was_cut(&self) -> bool {
        OPEN.get().is_some_and(|(_, cut)| cut)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        OPEN.set(self.around);
    }
}

/// Whether the room that is open has an end here. What asks leaves out the rest.
pub(crate) fn is_full() -> bool {
    let full = OPEN.get().is_some_and(|(end, cut)| cut || size() > end);
    if full {
        leave_out();
    }
    full
}

/// Say that something is left out.
pub(crate) fn leave_out() {
    OPEN.set(OPEN.get().map(|(end, _)| (end, true)));
}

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
