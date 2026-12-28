use super::UpdateError;

#[cfg(target_os = "macos")]
pub fn prompt() -> Result<Option<String>, UpdateError> {
    use objc::{class, msg_send, runtime::Object, sel, sel_impl};
    use std::ffi::{CStr, c_char};
    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}
    unsafe {
        let alert: *mut Object = msg_send![class!(NSAlert), new];
        let title: *mut Object =
            msg_send![class!(NSString), stringWithUTF8String: c"GitHub update access".as_ptr()];
        let message: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"Enter a fine-grained token with read-only Contents access to Minhmice/netnut-rotator-rust. It is stored in Keychain.".as_ptr()];
        let save: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"Save".as_ptr()];
        let cancel: *mut Object =
            msg_send![class!(NSString), stringWithUTF8String: c"Cancel".as_ptr()];
        let field: *mut Object = msg_send![class!(NSSecureTextField), new];
        if field.is_null() || alert.is_null() {
            return Err(UpdateError::NativeInput);
        }
        let placeholder: *mut Object = msg_send![class!(NSString), stringWithUTF8String: c"Fine-grained GitHub personal access token".as_ptr()];
        let _: () = msg_send![field, setPlaceholderString: placeholder];
        let _: () = msg_send![alert, setMessageText: title];
        let _: () = msg_send![alert, setInformativeText: message];
        let _: *mut Object = msg_send![alert, addButtonWithTitle: save];
        let _: *mut Object = msg_send![alert, addButtonWithTitle: cancel];
        let _: () = msg_send![field, sizeToFit];
        let _: () = msg_send![alert, setAccessoryView: field];
        let result: isize = msg_send![alert, runModal];
        let token = if result == 1000 {
            let value: *mut Object = msg_send![field, stringValue];
            let bytes: *const c_char = msg_send![value, UTF8String];
            if bytes.is_null() {
                None
            } else {
                Some(CStr::from_ptr(bytes).to_string_lossy().into_owned())
            }
        } else {
            None
        };
        let _: () = msg_send![field, release];
        let _: () = msg_send![alert, release];
        Ok(token)
    }
}

#[cfg(target_os = "windows")]
pub fn prompt() -> Result<Option<String>, UpdateError> {
    use std::ffi::c_void;
    #[repr(C)]
    struct CredUiInfo {
        size: u32,
        parent: *mut c_void,
        message: *const u16,
        caption: *const u16,
        banner: *mut c_void,
    }
    #[link(name = "credui")]
    unsafe extern "system" {
        fn CredUIPromptForCredentialsW(
            info: *const CredUiInfo,
            target: *const u16,
            reserved: *mut c_void,
            error: u32,
            user: *mut u16,
            user_len: u32,
            password: *mut u16,
            password_len: u32,
            save: *mut i32,
            flags: u32,
        ) -> u32;
    }
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }
    let caption = wide("GitHub update access");
    let message = wide(
        "Enter a fine-grained token with read-only Contents access to Minhmice/netnut-rotator-rust. It is stored in Windows Credential Manager.",
    );
    let target = wide("netnut-rotator-rust.github-updates");
    let info = CredUiInfo {
        size: std::mem::size_of::<CredUiInfo>() as u32,
        parent: std::ptr::null_mut(),
        message: message.as_ptr(),
        caption: caption.as_ptr(),
        banner: std::ptr::null_mut(),
    };
    let mut user = [0u16; 513];
    let mut password = [0u16; 513];
    let mut save = 0;
    // Generic credentials, always show UI, do not persist through the dialog itself.
    let result = unsafe {
        CredUIPromptForCredentialsW(
            &info,
            target.as_ptr(),
            std::ptr::null_mut(),
            0,
            user.as_mut_ptr(),
            user.len() as u32,
            password.as_mut_ptr(),
            password.len() as u32,
            &mut save,
            0x40000 | 0x80 | 0x2,
        )
    };
    let token = if result == 0 {
        let len = password
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(password.len());
        Some(String::from_utf16(&password[..len]).map_err(|_| UpdateError::NativeInput)?)
    } else {
        None
    };
    password.fill(0);
    match result {
        0 => Ok(token),
        1223 => Ok(None),
        _ => Err(UpdateError::NativeInput),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn prompt() -> Result<Option<String>, UpdateError> {
    Err(UpdateError::NativeInput)
}
