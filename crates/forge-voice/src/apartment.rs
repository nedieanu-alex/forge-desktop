#![allow(unsafe_code)]

use std::marker::PhantomData;

use windows_sys::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

pub(crate) struct Apartment {
    _this_thread: PhantomData<*const ()>,
}

impl Apartment {
    pub fn enter() -> Option<Self> {
        // SAFETY: the reserved pointer is null as required; the matching CoUninitialize runs in
        // Drop on this same thread, because the type cannot be sent to another one.
        let code = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
        (code >= 0).then_some(Self {
            _this_thread: PhantomData,
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful CoInitializeEx of `enter` on this thread.
        unsafe { CoUninitialize() }
    }
}
