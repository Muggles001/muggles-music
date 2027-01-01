//! 统计当前线程的内存分配次数，用来确认音频回调不分配内存。
#![allow(unsafe_code)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// SAFETY: 全部操作原样交给系统分配器，计数本身不分配内存。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|count| count.set(count.get() + 1));
        // SAFETY: 条件与本函数相同，由调用者保证。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: 条件与本函数相同，由调用者保证。
        unsafe { System.dealloc(pointer, layout) }
    }
}

pub(crate) fn count() -> usize {
    COUNT.with(Cell::get)
}
