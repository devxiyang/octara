//! Apple scheduling hints for the shell and its owned worker threads.

use octara::runtime::task::WorkerQos;

pub(super) fn interactive() {
    WorkerQos::UserInteractive.apply_current_thread();
}

pub(super) fn background() {
    WorkerQos::Background.apply_current_thread();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_worker_uses_background_qos() {
        unsafe extern "C" {
            fn qos_class_self() -> u32;
        }

        let actual = std::thread::spawn(move || {
            background();
            // SAFETY: The function reads the calling thread's QoS and takes no arguments.
            unsafe { qos_class_self() }
        })
        .join()
        .unwrap();
        assert_eq!(actual, 0x09);
    }
}
