//! Development diagnostics: the call stack of another thread of this process, as text. Used by the UI probe
//! when the UI thread stops answering, so a hang names the call it is stuck in instead of only its timing.
//!
//! The thread is suspended only long enough to read its registers and copy its stack (no allocation and no
//! lock is taken while it is suspended, so it can never be left holding a lock the prober needs); the frames
//! are recovered afterwards from the copy by looking for return addresses (a value that points just after a
//! call instruction inside a loaded module) and named with the symbols dbghelp can find. A development
//! build keeps its PDB next to the build output, which is where the debug directory points.

#[cfg(target_arch = "x86_64")]
pub fn thread_stack(thread_id: u32) -> String {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::Debug::{
        CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, ReadProcessMemory, SYMBOL_INFO, SymCleanup,
        SymFromAddr, SymGetModuleBase64, SymInitialize, SymSetOptions,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };
    use windows::core::PCSTR;

    #[repr(C, align(16))]
    struct Aligned(CONTEXT);

    const SYM_UNDNAME: u32 = 0x2;
    const SYM_DEFERRED_LOADS: u32 = 0x4;
    const MAX_NAME: usize = 256;
    const STACK_BYTES: usize = 64 * 1024;

    unsafe {
        let process = GetCurrentProcess();
        let Ok(thread) = OpenThread(
            THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
            false,
            thread_id,
        ) else {
            return format!("thread {thread_id}: cannot be opened");
        };
        SymSetOptions(SYM_UNDNAME | SYM_DEFERRED_LOADS);
        let symbols = SymInitialize(process, PCSTR::null(), true).is_ok();
        let mut stack = vec![0u8; STACK_BYTES];
        let mut copied = 0usize;
        let mut context: Aligned = std::mem::zeroed();
        context.0.ContextFlags = CONTEXT_FULL_AMD64;
        if SuspendThread(thread) == u32::MAX {
            let _ = CloseHandle(thread);
            return format!("thread {thread_id}: cannot be suspended");
        }
        let have_context = GetThreadContext(thread, &mut context.0).is_ok();
        if have_context {
            let mut address = context.0.Rsp as usize;
            while copied < STACK_BYTES {
                let mut read = 0usize;
                let chunk = (4096 - (address % 4096)).min(STACK_BYTES - copied);
                if ReadProcessMemory(
                    process,
                    address as *const core::ffi::c_void,
                    stack.as_mut_ptr().add(copied) as *mut core::ffi::c_void,
                    chunk,
                    Some(&mut read),
                )
                .is_err()
                    || read == 0
                {
                    break;
                }
                copied += read;
                address += read;
            }
        }
        ResumeThread(thread);
        let _ = CloseHandle(thread);
        if !have_context {
            return format!("thread {thread_id}: no context");
        }

        let name_of = |address: u64| -> String {
            let module = if symbols {
                SymGetModuleBase64(process, address)
            } else {
                0
            };
            if module == 0 {
                return String::new();
            }
            let mut buffer = vec![0u64; (std::mem::size_of::<SYMBOL_INFO>() + MAX_NAME) / 8 + 1];
            let info = buffer.as_mut_ptr() as *mut SYMBOL_INFO;
            (*info).SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
            (*info).MaxNameLen = MAX_NAME as u32;
            let mut displacement = 0u64;
            if SymFromAddr(process, address, Some(&mut displacement), info).is_ok() {
                let length = ((*info).NameLen as usize).min(MAX_NAME);
                let bytes = std::slice::from_raw_parts((*info).Name.as_ptr() as *const u8, length);
                format!(
                    "{}+{displacement:#x} (module {module:#x} rva {:#x})",
                    String::from_utf8_lossy(bytes),
                    address - module
                )
            } else {
                format!("module {module:#x} rva {:#x}", address - module)
            }
        };
        // A return address: inside a module and right after a call instruction.
        let after_call = |address: u64| -> bool {
            let at = |back: u64| -> Option<u8> {
                let mut byte = [0u8; 1];
                let mut read = 0usize;
                ReadProcessMemory(
                    process,
                    (address - back) as *const core::ffi::c_void,
                    byte.as_mut_ptr() as *mut core::ffi::c_void,
                    1,
                    Some(&mut read),
                )
                .ok()
                .filter(|_| read == 1)
                .map(|_| byte[0])
            };
            at(5) == Some(0xE8)
                || (at(6) == Some(0xFF) && at(5) == Some(0x15))
                || (at(2) == Some(0xFF) && at(1).is_some_and(|b| (0xD0..=0xD7).contains(&b)))
                || (at(3) == Some(0xFF) && at(2).is_some_and(|b| (0x50..=0x57).contains(&b)))
                || (at(3) == Some(0x41) && at(2) == Some(0xFF))
        };

        let mut lines = vec![format!("  rip {}", {
            let name = name_of(context.0.Rip);
            if name.is_empty() {
                format!("{:#x}", context.0.Rip)
            } else {
                name
            }
        })];
        let mut found = 0;
        for chunk in stack[..copied].chunks_exact(8) {
            let value = u64::from_le_bytes(chunk.try_into().unwrap());
            if value < 0x10000 || !symbols {
                continue;
            }
            if SymGetModuleBase64(process, value) == 0 || !after_call(value) {
                continue;
            }
            lines.push(format!("  ret {}", name_of(value)));
            found += 1;
            if found >= 60 {
                break;
            }
        }
        if symbols {
            let _ = SymCleanup(process);
        }
        format!(
            "thread {thread_id} stack ({copied} bytes scanned):\n{}",
            lines.join("\n")
        )
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub fn thread_stack(thread_id: u32) -> String {
    format!("thread {thread_id}: stack capture is x86_64 only")
}
