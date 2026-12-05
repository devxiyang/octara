use libc::{c_int, kern_return_t, mach_port_t, pid_t};
use std::{mem::size_of_val, ptr, time::Instant};

const TASK_AUDIT_TOKEN: libc::task_flavor_t = 15;

unsafe extern "C" {
    static mach_task_self_: mach_port_t;
    fn task_name_for_pid(task: mach_port_t, pid: pid_t, name: *mut mach_port_t) -> kern_return_t;
    fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
    fn proc_signal_with_audittoken(token: *mut [u32; 8], signal: c_int) -> c_int;
}

pub(super) fn signal_members(sid: pid_t, signal: c_int, deadline: Instant) -> bool {
    let mut capacity = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) }.max(0) as usize + 64;
    let pids = loop {
        let mut pids = vec![0; capacity];
        let bytes = size_of_val(pids.as_slice()).try_into().unwrap_or(c_int::MAX);
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) }.max(0) as usize;
        if count < capacity || Instant::now() >= deadline {
            pids.truncate(count);
            break pids;
        }
        capacity *= 2;
    };
    let mut sent = false;
    for pid in pids {
        if Instant::now() >= deadline {
            break;
        }
        if pid > 1 && unsafe { libc::getsid(pid) } == sid {
            sent |= signal_member(pid, sid, signal);
        }
    }
    sent
}

fn signal_member(pid: pid_t, sid: pid_t, signal: c_int) -> bool {
    // The audit token includes the kernel's PID generation. Signal delivery
    // fails if the PID was recycled after we obtained the task name.
    let task = unsafe { mach_task_self_ };
    let mut name = 0;
    if unsafe { task_name_for_pid(task, pid, &mut name) } != 0 {
        return false;
    }
    let mut token = [0_u32; 8];
    let mut count = token.len() as u32;
    let result = unsafe { libc::task_info(name, TASK_AUDIT_TOKEN, token.as_mut_ptr().cast(), &mut count) };
    unsafe { mach_port_deallocate(task, name) };
    result == 0 && unsafe { libc::getsid(pid) } == sid && unsafe { proc_signal_with_audittoken(&mut token, signal) } == 0
}
