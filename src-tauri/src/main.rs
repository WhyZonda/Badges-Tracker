#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
fn acquire_single_instance() -> bool {
    extern "system" {
        fn CreateMutexW(lp_mutex_attributes: *mut core::ffi::c_void, b_initial_owner: i32, lp_name: *const u16) -> *mut core::ffi::c_void;
        fn GetLastError() -> u32;
        fn MessageBoxW(hwnd: *mut core::ffi::c_void, lp_text: *const u16, lp_caption: *const u16, u_type: u32) -> i32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const MB_OK: u32 = 0x0;
    const MB_ICONINFORMATION: u32 = 0x40;

    let name: Vec<u16> = "Local\\BadgesTrackerSingleInstance\0".encode_utf16().collect();
    let _handle = unsafe { CreateMutexW(core::ptr::null_mut(), 0, name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let msg: Vec<u16> = "Badges Tracker уже запущен!\nПроверь иконку в системном трее (возле часов).\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Badges Tracker\0".encode_utf16().collect();
        unsafe { MessageBoxW(core::ptr::null_mut(), msg.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION) };
        return false;
    }
    true
}

fn main() {
    #[cfg(target_os = "windows")]
    if !acquire_single_instance() {
        return;
    }
    badges_tracker_lib::run();
}
