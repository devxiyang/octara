use super::*;
use octara_model::capture::PaintSample;
use octara_model::identity::TreeId;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Duration;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

impl CountingAllocator {
    fn record() {
        let _ = ALLOCATIONS.try_with(|counter| {
            if let Some(count) = counter.get() {
                counter.set(Some(count + 1));
            }
        });
    }
}

// SAFETY: The test allocator forwards to the system allocator with the same layouts.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::record();
        // SAFETY: The caller supplies the layout required by GlobalAlloc.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::record();
        // SAFETY: The caller supplies the layout required by GlobalAlloc.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer and layout both came from the system allocator.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        Self::record();
        // SAFETY: The pointer and layout both came from the system allocator.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn stamp(frame: u64) -> FrameStamp {
    FrameStamp {
        tree: TreeId::new([5, 7], 1),
        frame,
        surface_generation: 1,
        device_generation: 1,
        native_rev: frame,
        epoch: Default::default(),
        sample: PaintSample { revision: frame, sampled_at: Duration::ZERO },
    }
}

#[test]
fn warm_draw_reply_and_progress_slots_do_not_allocate() {
    let generation = Arc::new(DeviceGeneration::new(1, None));
    let replies = ReplyPool::default();
    let mut completions = SnapshotPool::default();
    let mut previous = [None, None];
    for frame in 0..1040 {
        if frame == 16 {
            ALLOCATIONS.with(|counter| counter.set(Some(0)));
        }
        let (reply, mut task) = replies.start(generation.clone());
        let token = task.cancelled.clone();
        assert!(task.try_take().is_none());
        assert!(!token.load(Ordering::Acquire));

        let progress = FrameProgress::recycled(stamp(frame), &mut completions);
        let complete = progress.clone();
        assert!(!progress.gpu_complete());
        drop(token);
        reply.finish(Ok(progress));
        let submitted = task.try_take().unwrap().unwrap();
        assert!(task.try_take().is_none());
        assert_eq!(submitted.receipt(None).stamp.frame, frame);
        assert!(!submitted.gpu_complete());
        complete.complete(Some(Duration::from_millis(1)));
        assert_eq!(submitted.completion().unwrap().gpu, Some(Duration::from_millis(1)));
        if let Some(previous) = previous[frame as usize % 2].replace(submitted) {
            let receipt = previous.receipt(None);
            assert_eq!(receipt.stamp.frame, frame - 2);
            assert!(receipt.presented_at_ns.is_some_and(|ns| ns > 0));
            assert!(previous.gpu_complete());
        }
    }
    let allocated = ALLOCATIONS.with(|counter| counter.take());
    assert_eq!(allocated, Some(0));
}

#[test]
fn pooled_replies_preserve_cancelled_jobs_and_stopped_errors() {
    let generation = Arc::new(DeviceGeneration::new(1, None));
    let replies = ReplyPool::<u8>::default();
    let (reply, task) = replies.start(generation.clone());
    let queued_token = task.cancelled.clone();
    drop(task);
    assert!(reply.cancelled());
    drop(reply);

    let (mut reply, mut task) = replies.start(generation.clone());
    assert!(!Arc::ptr_eq(&task.cancelled, &queued_token));
    assert!(queued_token.load(Ordering::Acquire));
    assert!(task.try_take().is_none());
    reply.may_have_submitted = true;
    drop(reply);
    assert!(matches!(task.try_take(), Some(Err(GpuError::Stopped { may_have_submitted: true }))));
    drop(task);
    drop(queued_token);

    let (reply, task) = replies.start(generation.clone());
    reply.finish(Ok(19));
    drop(task);
    let (reply, mut task) = replies.start(generation);
    assert!(task.try_take().is_none());
    reply.finish(Ok(21));
    assert_eq!(task.try_take().unwrap().unwrap(), 21);
}
