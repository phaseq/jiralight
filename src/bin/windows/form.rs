use std::mem::{size_of, zeroed};
use std::ptr::null;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, DEFAULT_GUI_FONT};
use windows_sys::Win32::UI::Controls::EM_LIMITTEXT;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{instance, text, wide};

pub(super) enum Input {
    Text(String),
    /// Several lines of text, such as a comment. Enter starts a new line.
    Multiline(String),
    Secret(String),
    Choice(Vec<String>),
}

impl Input {
    /// Row height in dialog units.
    fn height(&self) -> i32 {
        if matches!(self, Input::Multiline(_)) {
            72
        } else {
            17
        }
    }
}
pub(super) enum Answer {
    Text(String),
    Choice(usize),
}
pub(super) struct Field(pub String, pub Input);

struct Form<'a> {
    fields: &'a [Field],
    button: &'a str,
    answers: Option<Vec<Answer>>,
}

pub(super) fn show(
    owner: HWND,
    title: &str,
    button: &str,
    fields: &[Field],
) -> Option<Vec<Answer>> {
    let mut form = Form {
        fields,
        button,
        answers: None,
    };
    let rows: i32 = fields.iter().map(|Field(_, input)| input.height()).sum();
    let template = template(title, rows);
    unsafe {
        DialogBoxIndirectParamW(
            instance(),
            template.as_ptr().cast(),
            owner,
            Some(proc),
            (&mut form as *mut Form).cast::<()>() as LPARAM,
        );
    }
    form.answers
}

fn template(title: &str, rows: i32) -> Vec<u32> {
    let mut words = Vec::new();
    for value in [
        WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32 | DS_CENTER as u32,
        WS_EX_DLGMODALFRAME,
    ] {
        words.extend([value as u16, (value >> 16) as u16]);
    }
    words.extend([0, 0, 0, 304, (31 + rows) as u16, 0, 0]);
    words.extend(wide(title));
    if words.len() % 2 != 0 {
        words.push(0);
    }
    words
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[low, high]| u32::from(*low) | (u32::from(*high) << 16))
        .collect()
}

unsafe extern "system" fn proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
        let form = &*(lparam as *const Form);
        let mut y = 8;
        for (index, Field(label, input)) in form.fields.iter().enumerate() {
            control(window, "STATIC", label, 0, -1, [9, y + 2, 94, 12]);
            let id = (index + 100) as i32;
            match input {
                Input::Text(value) | Input::Secret(value) => {
                    let password = if matches!(input, Input::Secret(_)) {
                        ES_PASSWORD as u32
                    } else {
                        0
                    };
                    let edit = control(
                        window,
                        "EDIT",
                        value,
                        WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32 | password,
                        id,
                        [106, y, 188, 14],
                    );
                    SendMessageW(edit, EM_LIMITTEXT, 8192, 0);
                }
                Input::Multiline(value) => {
                    let multiline = ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN;
                    let style = WS_TABSTOP | WS_BORDER | WS_VSCROLL | multiline as u32;
                    let edit = control(window, "EDIT", value, style, id, [106, y, 188, 66]);
                    // Jira accepts up to 32,767 characters in a comment.
                    SendMessageW(edit, EM_LIMITTEXT, 32767, 0);
                }
                Input::Choice(values) => {
                    let combo = control(
                        window,
                        "COMBOBOX",
                        "",
                        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
                        id,
                        [106, y, 188, 130],
                    );
                    for item in values {
                        SendMessageW(combo, CB_ADDSTRING, 0, wide(item).as_ptr() as LPARAM);
                    }
                    SendMessageW(combo, CB_SETCURSEL, 0, 0);
                }
            }
            y += input.height();
        }
        let y = y + 2;
        control(
            window,
            "BUTTON",
            form.button,
            WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            IDOK,
            [174, y, 61, 14],
        );
        control(
            window,
            "BUTTON",
            "Cancel",
            WS_TABSTOP,
            IDCANCEL,
            [239, y, 55, 14],
        );
        return TRUE as isize;
    }
    if message == WM_COMMAND {
        match (wparam & 0xffff) as i32 {
            IDOK => {
                let ptr = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Form;
                let form = &mut *ptr;
                form.answers = Some(
                    form.fields
                        .iter()
                        .enumerate()
                        .map(|(index, Field(_, input))| {
                            let control = GetDlgItem(window, (100 + index) as i32);
                            match input {
                                Input::Choice(_) => Answer::Choice(
                                    SendMessageW(control, CB_GETCURSEL, 0, 0).max(0) as usize,
                                ),
                                _ => Answer::Text(text(control)),
                            }
                        })
                        .collect(),
                );
                EndDialog(window, IDOK as isize);
                return TRUE as isize;
            }
            IDCANCEL => {
                EndDialog(window, IDCANCEL as isize);
                return TRUE as isize;
            }
            _ => {}
        }
    }
    if message == WM_CLOSE {
        EndDialog(window, IDCANCEL as isize);
        return TRUE as isize;
    }
    FALSE as isize
}

unsafe fn control(
    window: HWND,
    class: &str,
    value: &str,
    style: u32,
    id: i32,
    rect: [i32; 4],
) -> HWND {
    let mut bounds = RECT {
        left: rect[0],
        top: rect[1],
        right: rect[0] + rect[2],
        bottom: rect[1] + rect[3],
    };
    MapDialogRect(window, &mut bounds);
    let handle = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(value).as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        bounds.left,
        bounds.top,
        bounds.right - bounds.left,
        bounds.bottom - bounds.top,
        window,
        id as usize as HMENU,
        instance(),
        null(),
    );
    SendMessageW(
        handle,
        WM_SETFONT,
        GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
        1,
    );
    handle
}

pub(super) unsafe fn save_file(owner: HWND, filename: &str) -> Option<String> {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let name = filename.rsplit(['/', '\\']).next().unwrap_or("attachment");
    let mut buffer = vec![0u16; 32768];
    let encoded = wide(name);
    if encoded.len() >= buffer.len() {
        return None;
    }
    buffer[..encoded.len()].copy_from_slice(&encoded);
    let filter = wide("All files\0*.*\0");
    let mut request: OPENFILENAMEW = zeroed();
    request.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    request.hwndOwner = owner;
    request.lpstrFilter = filter.as_ptr();
    request.lpstrFile = buffer.as_mut_ptr();
    request.nMaxFile = buffer.len() as u32;
    request.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
    if GetSaveFileNameW(&mut request) == 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|word| *word == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}
