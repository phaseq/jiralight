use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{
    GetStockObject, RedrawWindow, DEFAULT_GUI_FONT, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE,
};
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_LIMITTEXT, EM_REPLACESEL, EM_SETSEL};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{instance, text, wide};

pub(super) enum Input {
    Text(String),
    /// A comment of several lines. Enter starts a new line. With people to choose
    /// from, an "@ Mention…" button inserts "@Name" at the insertion point.
    Comment {
        text: String,
        people: Vec<String>,
    },
    Secret(String),
    Choice(Vec<String>),
}

impl Input {
    /// Row height in dialog units.
    fn height(&self) -> i32 {
        if matches!(self, Input::Comment { .. }) {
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
        let mut comment = null_mut();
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
                Input::Comment { text, people } => {
                    let multiline = ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN;
                    let style = WS_TABSTOP | WS_BORDER | WS_VSCROLL | multiline as u32;
                    comment = control(window, "EDIT", text, style, id, [106, y, 188, 66]);
                    // Jira accepts up to 32,767 characters in a comment.
                    SendMessageW(comment, EM_LIMITTEXT, 32767, 0);
                    if !people.is_empty() {
                        let mention = id + MENTION - 100;
                        control(
                            window,
                            "BUTTON",
                            "@ Mention…",
                            WS_TABSTOP,
                            mention,
                            [9, y + 18, 66, 14],
                        );
                    }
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
        if comment.is_null() {
            return TRUE as isize;
        }
        // Continue after any text already entered, such as "@Name " in a reply.
        SetFocus(comment);
        SendMessageW(
            comment,
            EM_SETSEL,
            usize::MAX >> 1,
            (isize::MAX >> 1) as LPARAM,
        );
        return FALSE as isize;
    }
    if message == WM_COMMAND {
        let fields = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Form)
            .as_ref()
            .map_or(&[][..], |form| form.fields);
        match (wparam & 0xffff) as i32 {
            id if id >= MENTION => {
                let index = (id - MENTION) as usize;
                if let Some(Field(_, Input::Comment { people, .. })) = fields.get(index) {
                    if let Some(name) = pick(window, people) {
                        insert_mention(GetDlgItem(window, 100 + index as i32), &name);
                    }
                }
                return TRUE as isize;
            }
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

/// Control IDs from this value up are "@ Mention…" buttons. The offset is the field index.
const MENTION: i32 = 300;
const FILTER: i32 = 200;
const PEOPLE: i32 = 201;

unsafe fn insert_mention(edit: HWND, name: &str) {
    let (mut start, mut end) = (0u32, 0u32);
    SendMessageW(
        edit,
        EM_GETSEL,
        &mut start as *mut u32 as WPARAM,
        &mut end as *mut u32 as LPARAM,
    );
    let before = text(edit)
        .encode_utf16()
        .nth((start as usize).wrapping_sub(1));
    let separated =
        before.is_none_or(|unit| char::from_u32(unit.into()).is_some_and(char::is_whitespace));
    let mention = format!("{}@{name} ", if separated { "" } else { " " });
    SetFocus(edit);
    SendMessageW(edit, EM_REPLACESEL, 1, wide(&mention).as_ptr() as LPARAM);
}

struct Picker<'a> {
    people: &'a [String],
    shown: Vec<usize>,
    chosen: Option<String>,
}

/// Lets someone choose a person to mention. Typing in the filter narrows the list,
/// and Enter mentions the selected person.
unsafe fn pick(owner: HWND, people: &[String]) -> Option<String> {
    let mut picker = Picker {
        people,
        shown: Vec::new(),
        chosen: None,
    };
    let template = template("Mention Someone", 116);
    DialogBoxIndirectParamW(
        instance(),
        template.as_ptr().cast(),
        owner,
        Some(pick_proc),
        (&mut picker as *mut Picker).cast::<()>() as LPARAM,
    );
    picker.chosen
}

unsafe extern "system" fn pick_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
        let edit = WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32;
        let filter = control(window, "EDIT", "", edit, FILTER, [9, 8, 286, 14]);
        let list = WS_TABSTOP | WS_BORDER | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32;
        control(window, "LISTBOX", "", list, PEOPLE, [9, 26, 286, 94]);
        let default = WS_TABSTOP | BS_DEFPUSHBUTTON as u32;
        control(
            window,
            "BUTTON",
            "Mention",
            default,
            IDOK,
            [174, 126, 61, 14],
        );
        control(
            window,
            "BUTTON",
            "Cancel",
            WS_TABSTOP,
            IDCANCEL,
            [239, 126, 55, 14],
        );
        show_matches(window, &mut *(lparam as *mut Picker));
        SetFocus(filter);
        return FALSE as isize;
    }
    let Some(picker) = (GetWindowLongPtrW(window, GWLP_USERDATA) as *mut Picker).as_mut() else {
        return FALSE as isize;
    };
    if message == WM_COMMAND {
        match ((wparam & 0xffff) as i32, (wparam >> 16) as u32) {
            (FILTER, EN_CHANGE) => show_matches(window, picker),
            (PEOPLE, LBN_DBLCLK) | (IDOK, _) => {
                let selected = SendMessageW(GetDlgItem(window, PEOPLE), LB_GETCURSEL, 0, 0);
                let chosen = usize::try_from(selected)
                    .ok()
                    .and_then(|row| picker.shown.get(row));
                if let Some(&index) = chosen {
                    picker.chosen = Some(picker.people[index].clone());
                    EndDialog(window, IDOK as isize);
                }
            }
            (IDCANCEL, _) => {
                EndDialog(window, IDCANCEL as isize);
            }
            _ => return FALSE as isize,
        }
        return TRUE as isize;
    }
    if message == WM_CLOSE {
        EndDialog(window, IDCANCEL as isize);
        return TRUE as isize;
    }
    FALSE as isize
}

unsafe fn show_matches(window: HWND, picker: &mut Picker) {
    let query = text(GetDlgItem(window, FILTER)).to_lowercase();
    picker.shown = (0..picker.people.len())
        .filter(|&index| picker.people[index].to_lowercase().contains(&query))
        .collect();
    let list = GetDlgItem(window, PEOPLE);
    SendMessageW(list, WM_SETREDRAW, 0, 0);
    SendMessageW(list, LB_RESETCONTENT, 0, 0);
    for &index in &picker.shown {
        let name = wide(&picker.people[index]);
        SendMessageW(list, LB_ADDSTRING, 0, name.as_ptr() as LPARAM);
    }
    SendMessageW(list, LB_SETCURSEL, 0, 0);
    SendMessageW(list, WM_SETREDRAW, 1, 0);
    RedrawWindow(
        list,
        null(),
        null_mut(),
        RDW_ERASE | RDW_FRAME | RDW_INVALIDATE,
    );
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
